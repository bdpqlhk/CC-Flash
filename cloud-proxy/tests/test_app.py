"""CC Flash 云端 Key 代理（cloud-proxy/app.py）单元测试。

覆盖：讯飞握手签名向量、Bearer 鉴权与凭证读取、百度 token 缓存/失效/脱敏、
OCR 原始字节与原始 JSON 透传、WebSocket 双向透传/心跳/关闭/异常分类。
不访问外网：百度请求与讯飞上游均使用 mock；真实 Gunicorn+Flask-Sock 链路见 test_ws_integration.py。
"""

from __future__ import annotations

import base64
import json
import logging
import threading
import time
from collections import deque
from datetime import datetime, timedelta, timezone
from types import SimpleNamespace

import pytest
import requests
import websocket

import app as cloud_app
from app import (
    BAIDU_OCR_URL,
    BAIDU_TOKEN_URL,
    XF_WS_ENDPOINT,
    BaiduTokenCache,
    ProxyError,
    SessionLimiter,
    build_xfyun_url,
    create_app,
    percent_encode,
    proxy_xfyun_session,
)

AUTH_TOKEN = "unit-test-token-" + "a" * 40
AUTH_HEADERS = {"Authorization": f"Bearer {AUTH_TOKEN}"}


def make_config(**overrides):
    cfg = {
        "CLOUD_AUTH_TOKEN": AUTH_TOKEN,
        "XFYUN_APP_ID": "test-app-id",
        "XFYUN_API_KEY": "test-xf-api-key",
        "XFYUN_API_SECRET": "test-xf-api-secret",
        "BAIDU_API_KEY": "baidu-api-key",
        "BAIDU_SECRET_KEY": "baidu-secret-key",
        "MAX_OCR_BYTES": 1024,
        "XFYUN_CONNECT_TIMEOUT": 2.0,
        "VOICE_IDLE_TIMEOUT": 5.0,
        "MAX_VOICE_SESSIONS": 2,
        "HTTP_TIMEOUT": (1.0, 2.0),
    }
    cfg.update(overrides)
    return cfg


@pytest.fixture
def app():
    application = create_app(make_config())
    application.config["TESTING"] = True
    return application


@pytest.fixture
def client(app):
    return app.test_client()


class FakeResponse:
    def __init__(self, json_data=None, *, raw=None, status_code=200, json_error=False):
        self._json = json_data
        self._json_error = json_error
        self.status_code = status_code
        if raw is not None:
            self.content = raw
        elif json_error:
            self.content = b"<html>not json</html>"
        else:
            self.content = json.dumps(json_data, ensure_ascii=False).encode("utf-8")

    def json(self):
        if self._json_error:
            raise ValueError("not json")
        return self._json


class FakeRouter:
    """按 URL 依次返回预先排队的响应/抛出异常，并记录每次调用。"""

    def __init__(self):
        self.token_responses = deque()
        self.ocr_responses = deque()
        self.calls = []

    def post(self, url, **kwargs):
        self.calls.append({"url": url, "kwargs": kwargs})
        if url == BAIDU_TOKEN_URL:
            queue = self.token_responses
        elif url == BAIDU_OCR_URL:
            queue = self.ocr_responses
        else:  # pragma: no cover - 防止被测代码请求到意外地址
            raise AssertionError(f"unexpected upstream url: {url}")
        item = queue.popleft() if queue else RuntimeError(f"no queued response for {url}")
        if isinstance(item, BaseException):
            raise item
        return item

    @property
    def token_calls(self):
        return [c for c in self.calls if c["url"] == BAIDU_TOKEN_URL]

    @property
    def ocr_calls(self):
        return [c for c in self.calls if c["url"] == BAIDU_OCR_URL]


@pytest.fixture
def router(monkeypatch):
    r = FakeRouter()
    monkeypatch.setattr(cloud_app.requests, "post", r.post)
    return r


def token_ok(token="tok-1", expires_in=2592000):
    return FakeResponse({"access_token": token, "expires_in": expires_in})


def ocr_raw(payload, *, spacing=True):
    raw = json.dumps(payload, ensure_ascii=False, indent=2 if spacing else None).encode("utf-8")
    return FakeResponse(payload, raw=raw)


# ---------------------------------------------------------------------------
# 讯飞签名：必须与 src-tauri/src/server/voice.rs 完全一致
# ---------------------------------------------------------------------------

def test_xfyun_signature_matches_rust_vector():
    now = datetime(2026, 1, 2, 3, 4, 5, tzinfo=timezone.utc)
    url = build_xfyun_url("demoapp1", "demo-key_123", "demo-secret-456", now=now)
    assert url == (
        "wss://office-api-ast-dx.iflyaisol.com/ast/communicate/v1"
        "?accessKeyId=demo-key_123"
        "&appId=demoapp1"
        "&audio_encode=pcm_s16le"
        "&lang=autodialect"
        "&samplerate=16000"
        "&utc=2026-01-02T03%3A04%3A05%2B0000"
        "&signature=tN456iR91iqUKvXcrQS8%2BJdzSOA%3D"
    )


def test_xfyun_signature_percent_encodes_keys_values_and_signature():
    now = datetime(2026, 12, 31, 23, 59, 59, tzinfo=timezone.utc)
    url = build_xfyun_url("app 1+测试", "key/a?b&c=~._-", "s3cr3t+/=", now=now)
    assert url == (
        XF_WS_ENDPOINT
        + "?accessKeyId=key%2Fa%3Fb%26c%3D~._-"
        + "&appId=app%201%2B%E6%B5%8B%E8%AF%95"
        + "&audio_encode=pcm_s16le"
        + "&lang=autodialect"
        + "&samplerate=16000"
        + "&utc=2026-12-31T23%3A59%3A59%2B0000"
        + "&signature=V%2FzijYTvlRf8d1%2BUU7cxHYho8Eo%3D"
    )


def test_xfyun_signature_converts_local_timezone_to_utc_plus_0000():
    utc_now = datetime(2026, 1, 2, 3, 4, 5, tzinfo=timezone.utc)
    cst_now = datetime(2026, 1, 2, 11, 4, 5, tzinfo=timezone(timedelta(hours=8)))
    assert build_xfyun_url("demoapp1", "demo-key_123", "demo-secret-456", now=cst_now) == (
        build_xfyun_url("demoapp1", "demo-key_123", "demo-secret-456", now=utc_now)
    )


def test_percent_encode_keeps_only_rfc3986_unreserved():
    assert percent_encode("AZaz09-_.~") == "AZaz09-_.~"
    assert percent_encode(" +/=&?%") == "%20%2B%2F%3D%26%3F%25"
    assert percent_encode("测试") == "%E6%B5%8B%E8%AF%95"


# ---------------------------------------------------------------------------
# 鉴权 / 健康检查 / 环境变量
# ---------------------------------------------------------------------------

def test_healthz_is_public_and_exposes_only_booleans(client):
    resp = client.get("/healthz")
    assert resp.status_code == 200
    data = resp.get_json()
    assert data == {
        "status": "ok",
        "service": "ccflash-cloud-proxy",
        "auth_configured": True,
        "ocr_configured": True,
        "iflytek_configured": True,
    }
    text = resp.get_data(as_text=True)
    for secret in (AUTH_TOKEN, "test-xf-api-key", "test-xf-api-secret", "baidu-secret-key"):
        assert secret not in text


def test_healthz_reports_missing_configuration_without_failing():
    app = create_app(
        make_config(
            CLOUD_AUTH_TOKEN="",
            XFYUN_APP_ID="",
            BAIDU_API_KEY="",
            BAIDU_SECRET_KEY="",
        )
    )
    data = app.test_client().get("/healthz").get_json()
    assert data["status"] == "ok"
    assert data["auth_configured"] is False
    assert data["ocr_configured"] is False
    assert data["iflytek_configured"] is False


@pytest.mark.parametrize(
    "authorization",
    [None, "", "Basic abc", "Bearer", "Bearer ", "Bearer wrong-token", "Bearer " + AUTH_TOKEN + "x"],
)
def test_protected_endpoints_reject_missing_or_wrong_bearer(client, router, authorization):
    headers = {"Authorization": authorization} if authorization is not None else {}
    for method, path, kwargs in (
        ("post", "/cloud/ocr", {"data": b"img"}),
        ("get", "/cloud/iflytek", {}),
    ):
        resp = getattr(client, method)(path, headers=headers, **kwargs)
        assert resp.status_code == 401
        assert resp.headers.get("WWW-Authenticate") == "Bearer"
        assert resp.get_json() == {"error": "未授权"}
    assert router.calls == []


def test_bearer_scheme_is_case_insensitive_and_whitespace_tolerated(client, router):
    router.token_responses.append(token_ok())
    router.ocr_responses.append(ocr_raw({"words_result": []}))
    resp = client.post(
        "/cloud/ocr",
        data=b"img",
        headers={"Authorization": f"bEaReR   {AUTH_TOKEN}  "},
    )
    assert resp.status_code == 200


@pytest.mark.parametrize("bad_token", ["", "short-token", "x" * 31])
def test_server_rejects_unusable_auth_token_with_503(router, bad_token):
    app = create_app(make_config(CLOUD_AUTH_TOKEN=bad_token))
    client = app.test_client()
    for method, path, kwargs in (
        ("post", "/cloud/ocr", {"data": b"img"}),
        ("get", "/cloud/iflytek", {}),
    ):
        resp = getattr(client, method)(path, headers=AUTH_HEADERS, **kwargs)
        assert resp.status_code == 503
        assert "访问令牌" in resp.get_json()["error"]
    assert router.calls == []


def test_token_env_uses_new_name_first_then_legacy_name(monkeypatch):
    for name in (
        "CCFLASH_CLOUD_TOKEN",
        "CCFLASH_RELAY_HOST_TOKEN",
        "CCFLASH_XFYUN_APP_ID",
        "CCFLASH_XFYUN_API_KEY",
        "CCFLASH_XFYUN_API_SECRET",
        "CCFLASH_BAIDU_API_KEY",
        "CCFLASH_BAIDU_SECRET_KEY",
    ):
        monkeypatch.delenv(name, raising=False)

    legacy = "legacy-relay-token-" + "l" * 40
    monkeypatch.setenv("CCFLASH_RELAY_HOST_TOKEN", legacy)
    assert create_app().config["CLOUD_AUTH_TOKEN"] == legacy

    preferred = "new-cloud-token-" + "n" * 40
    monkeypatch.setenv("CCFLASH_CLOUD_TOKEN", preferred)
    assert create_app().config["CLOUD_AUTH_TOKEN"] == preferred


def test_create_app_reads_legacy_credential_env_names(monkeypatch):
    env = {
        "CCFLASH_CLOUD_TOKEN": "",
        "CCFLASH_RELAY_HOST_TOKEN": AUTH_TOKEN,
        "CCFLASH_XFYUN_APP_ID": "env-app-id",
        "CCFLASH_XFYUN_API_KEY": "env-xf-key",
        "CCFLASH_XFYUN_API_SECRET": "env-xf-secret",
        "CCFLASH_BAIDU_API_KEY": "env-baidu-key",
        "CCFLASH_BAIDU_SECRET_KEY": "env-baidu-secret",
    }
    for key, value in env.items():
        monkeypatch.setenv(key, value)
    cfg = create_app().config
    assert cfg["CLOUD_AUTH_TOKEN"] == AUTH_TOKEN
    assert (cfg["XFYUN_APP_ID"], cfg["XFYUN_API_KEY"], cfg["XFYUN_API_SECRET"]) == (
        "env-app-id",
        "env-xf-key",
        "env-xf-secret",
    )
    assert (cfg["BAIDU_API_KEY"], cfg["BAIDU_SECRET_KEY"]) == ("env-baidu-key", "env-baidu-secret")


def test_ws_endpoint_requires_xfyun_config_before_upgrade(router):
    app = create_app(make_config(XFYUN_API_SECRET=""))
    client = app.test_client()
    resp = client.get("/cloud/iflytek", headers=AUTH_HEADERS)
    assert resp.status_code == 503
    assert resp.get_json() == {"error": "讯飞语音识别未配置"}


def test_ws_endpoint_requires_upgrade_header_before_flask_sock(client):
    resp = client.get("/cloud/iflytek", headers=AUTH_HEADERS)
    assert resp.status_code == 426
    assert resp.get_json() == {"error": "需要 WebSocket 升级"}


# ---------------------------------------------------------------------------
# 百度 OCR
# ---------------------------------------------------------------------------

def test_ocr_happy_path_returns_raw_baidu_json_and_caches_token(client, router):
    raw_json = (
        b'{\n  "log_id": 123456789,\n  "words_result": [{"words": "\xe4\xbd\xa0\xe5\xa5\xbd"}],\n'
        b'  "words_result_num": 1,\n  "direction": 0\n}'
    )
    router.token_responses.extend([token_ok("tok-1"), token_ok("should-not-be-used")])
    router.ocr_responses.extend(
        [
            FakeResponse({"ignored": True}, raw=raw_json),
            ocr_raw({"words_result": [{"words": "second"}]}),
        ]
    )
    image = b"\xff\xd8\xff\xe0fake-jpeg-bytes"
    resp = client.post(
        "/cloud/ocr",
        data=image,
        headers={**AUTH_HEADERS, "Content-Type": "image/jpeg"},
    )
    assert resp.status_code == 200
    assert resp.mimetype == "application/json"
    assert resp.data == raw_json  # 逐字节保留百度原始 JSON

    resp2 = client.post("/cloud/ocr", data=b"second-image", headers=AUTH_HEADERS)
    assert resp2.status_code == 200
    assert resp2.get_json() == {"words_result": [{"words": "second"}]}

    # token 只换一次，两次识别复用
    assert len(router.token_calls) == 1
    assert len(router.ocr_calls) == 2
    token_call = router.token_calls[0]["kwargs"]
    assert token_call["params"] == {
        "grant_type": "client_credentials",
        "client_id": "baidu-api-key",
        "client_secret": "baidu-secret-key",
    }
    assert token_call["timeout"] == (1.0, 2.0)
    assert "headers" not in token_call

    first_ocr = router.ocr_calls[0]["kwargs"]
    assert first_ocr["params"] == {"access_token": "tok-1"}
    assert first_ocr["data"] == {"image": base64.b64encode(image).decode("ascii")}
    assert first_ocr["timeout"] == (1.0, 2.0)
    assert "headers" not in first_ocr
    assert router.ocr_calls[1]["kwargs"]["params"] == {"access_token": "tok-1"}


@pytest.mark.parametrize("error_code", [17, 19])
def test_ocr_quota_errors_are_passed_through_raw_without_invalidating_token(client, router, error_code):
    payload = {"error_code": error_code, "error_msg": "Open api daily request limit reached"}
    error_raw = json.dumps(payload).encode("utf-8")
    router.token_responses.append(token_ok("tok-keep"))
    router.ocr_responses.extend(
        [
            FakeResponse(payload, raw=error_raw),
            ocr_raw({"words_result": [{"words": "ok"}]}),
        ]
    )
    resp = client.post("/cloud/ocr", data=b"img", headers=AUTH_HEADERS)
    assert resp.status_code == 200
    assert resp.data == error_raw
    assert resp.get_json()["error_code"] == error_code

    # 额度错误不清理 token 缓存：第二次仍用同一 token，不再请求 token 端点
    resp2 = client.post("/cloud/ocr", data=b"img2", headers=AUTH_HEADERS)
    assert resp2.status_code == 200
    assert len(router.token_calls) == 1
    assert router.ocr_calls[1]["kwargs"]["params"] == {"access_token": "tok-keep"}


@pytest.mark.parametrize("error_code", [110, 111])
def test_ocr_invalid_token_errors_invalidate_cache_and_next_call_refreshes(client, router, error_code):
    error_payload = {"error_code": error_code, "error_msg": "Invalid Access Token"}
    router.token_responses.extend([token_ok("tok-old"), token_ok("tok-new")])
    router.ocr_responses.extend(
        [
            ocr_raw(error_payload),
            ocr_raw({"words_result": [{"words": "recovered"}]}),
        ]
    )
    first = client.post("/cloud/ocr", data=b"img", headers=AUTH_HEADERS)
    assert first.status_code == 200
    assert first.get_json()["error_code"] == error_code

    second = client.post("/cloud/ocr", data=b"img", headers=AUTH_HEADERS)
    assert second.status_code == 200
    assert second.get_json() == {"words_result": [{"words": "recovered"}]}
    assert len(router.token_calls) == 2
    assert router.ocr_calls[0]["kwargs"]["params"] == {"access_token": "tok-old"}
    assert router.ocr_calls[1]["kwargs"]["params"] == {"access_token": "tok-new"}


def test_ocr_missing_baidu_credentials_returns_503(router):
    app = create_app(make_config(BAIDU_SECRET_KEY=""))
    resp = app.test_client().post("/cloud/ocr", data=b"img", headers=AUTH_HEADERS)
    assert resp.status_code == 503
    assert resp.get_json() == {"error": "百度 OCR 未配置"}
    assert router.calls == []


def test_ocr_empty_body_returns_400_without_upstream_call(client, router):
    resp = client.post("/cloud/ocr", data=b"", headers=AUTH_HEADERS)
    assert resp.status_code == 400
    assert resp.get_json() == {"error": "图片为空"}
    assert router.calls == []


def test_ocr_body_limit_is_inclusive_and_over_limit_returns_413(router):
    app = create_app(make_config(MAX_OCR_BYTES=16))
    client = app.test_client()
    router.token_responses.append(token_ok())
    router.ocr_responses.append(ocr_raw({"words_result": []}))

    assert client.post("/cloud/ocr", data=b"x" * 16, headers=AUTH_HEADERS).status_code == 200
    assert len(router.calls) == 2

    too_large = client.post("/cloud/ocr", data=b"x" * 17, headers=AUTH_HEADERS)
    assert too_large.status_code == 413
    assert "图片过大" in too_large.get_json()["error"]
    assert len(router.calls) == 2  # 超限请求未触发任何上游调用


def test_ocr_body_limit_applies_without_content_length(router):
    """分块传输（无 Content-Length）也必须按上限截断，不能把超大请求整体读入内存。"""
    import io

    class ChunkedInput:
        def __init__(self, chunks):
            self.chunks = list(chunks)
            self.buf = b""

        def read(self, size=-1):
            while len(self.buf) < size and self.chunks:
                self.buf += self.chunks.pop(0)
            out, self.buf = self.buf[:size], self.buf[size:]
            return out

    app = create_app(make_config(MAX_OCR_BYTES=16))
    environ = {
        "REQUEST_METHOD": "POST",
        "SCRIPT_NAME": "",
        "PATH_INFO": "/cloud/ocr",
        "QUERY_STRING": "",
        "SERVER_NAME": "localhost",
        "SERVER_PORT": "80",
        "SERVER_PROTOCOL": "HTTP/1.1",
        "wsgi.version": (1, 0),
        "wsgi.url_scheme": "http",
        # 无 CONTENT_LENGTH，模拟 chunked 传输（已由前置服务器解码为流）
        "wsgi.input": ChunkedInput([b"x" * 10, b"y" * 10]),
        "wsgi.input_terminated": True,
        "wsgi.errors": io.StringIO(),
        "wsgi.multithread": True,
        "wsgi.multiprocess": False,
        "wsgi.run_once": False,
        "HTTP_HOST": "localhost",
        "HTTP_AUTHORIZATION": f"Bearer {AUTH_TOKEN}",
        "HTTP_TRANSFER_ENCODING": "chunked",
        "CONTENT_TYPE": "image/jpeg",
    }
    captured = {}

    def start_response(status, headers, exc_info=None):
        captured["status"] = status
        captured["headers"] = headers
        return lambda data: None

    body = b"".join(app.wsgi_app(environ, start_response))
    assert captured["status"].startswith("413 ")
    assert json.loads(body)["error"].startswith("图片过大")
    assert router.calls == []


def test_ocr_token_auth_failure_returns_502_without_secrets(client, router, caplog):
    caplog.set_level(logging.DEBUG)
    router.token_responses.append(
        FakeResponse(
            {"error": "invalid_client", "error_description": "unknown client id"},
            status_code=401,
        )
    )
    resp = client.post("/cloud/ocr", data=b"img", headers=AUTH_HEADERS)
    assert resp.status_code == 502
    assert resp.get_json() == {"error": "百度认证失败: unknown client id"}
    assert len(router.ocr_calls) == 0
    assert "baidu-secret-key" not in resp.get_data(as_text=True)


def test_ocr_token_description_is_redacted(client, router):
    router.token_responses.append(
        FakeResponse(
            {
                "error": "invalid_client",
                "error_description": "secret=baidu-secret-key key=baidu-api-key",
            },
            status_code=401,
        )
    )
    resp = client.post("/cloud/ocr", data=b"img", headers=AUTH_HEADERS)
    assert resp.status_code == 502
    body = resp.get_data(as_text=True)
    assert "baidu-secret-key" not in body
    assert "baidu-api-key" not in body
    assert "***" in body


def test_ocr_token_network_error_is_sanitized(client, router, caplog):
    caplog.set_level(logging.DEBUG)
    leaky = requests.ConnectionError(
        "HTTPSConnectionPool(host='aip.baidubce.com', port=443): Max retries exceeded with url: "
        "/oauth/2.0/token?grant_type=client_credentials&client_id=baidu-api-key"
        "&client_secret=baidu-secret-key"
    )
    router.token_responses.append(leaky)
    resp = client.post("/cloud/ocr", data=b"img", headers=AUTH_HEADERS)
    assert resp.status_code == 502
    assert resp.get_json() == {"error": "百度认证请求失败，请稍后重试"}
    assert "baidu-secret-key" not in caplog.text
    assert "baidu-secret-key" not in resp.get_data(as_text=True)
    assert len(router.ocr_calls) == 0


@pytest.mark.parametrize(
    "bad_response",
    [
        FakeResponse(json_error=True, status_code=500),
        FakeResponse(["unexpected", "list"]),
        FakeResponse({"error": "invalid_client"}),
    ],
)
def test_ocr_token_malformed_responses_return_502(client, router, bad_response):
    router.token_responses.append(bad_response)
    resp = client.post("/cloud/ocr", data=b"img", headers=AUTH_HEADERS)
    assert resp.status_code == 502
    assert len(router.ocr_calls) == 0


def test_ocr_network_error_does_not_leak_access_token(client, router, caplog):
    caplog.set_level(logging.DEBUG)
    router.token_responses.append(token_ok("super-secret-access-token"))
    router.ocr_responses.append(
        requests.Timeout(
            "HTTPSConnectionPool(host='aip.baidubce.com'): Read timed out. "
            "url: /rest/2.0/ocr/v1/general_basic?access_token=super-secret-access-token"
        )
    )
    resp = client.post("/cloud/ocr", data=b"img", headers=AUTH_HEADERS)
    assert resp.status_code == 502
    assert resp.get_json() == {"error": "百度识别请求失败，请稍后重试"}
    assert "super-secret-access-token" not in resp.get_data(as_text=True)
    assert "super-secret-access-token" not in caplog.text


def test_ocr_invalid_baidu_json_returns_502(client, router):
    router.token_responses.append(token_ok())
    router.ocr_responses.append(FakeResponse(json_error=True, status_code=200))
    resp = client.post("/cloud/ocr", data=b"img", headers=AUTH_HEADERS)
    assert resp.status_code == 502
    assert resp.get_json() == {"error": "百度识别响应解析失败，请稍后重试"}


# ---------------------------------------------------------------------------
# 百度 token 缓存
# ---------------------------------------------------------------------------

def test_token_cache_refreshes_after_ttl_margin():
    cache = BaiduTokenCache(margin_secs=5)
    calls = []

    def fetch():
        calls.append(1)
        return f"tok-{len(calls)}", 10  # 实际有效 ttl = 10 - 5 = 5 秒

    assert cache.get_or_fetch("key", fetch, now=100.0) == "tok-1"
    assert cache.get_or_fetch("key", fetch, now=104.9) == "tok-1"
    assert cache.get_or_fetch("key", fetch, now=105.0) == "tok-2"
    assert len(calls) == 2


def test_token_cache_short_lifetime_refetches_every_time():
    cache = BaiduTokenCache(margin_secs=5)
    calls = []

    def fetch():
        calls.append(1)
        return f"tok-{len(calls)}", 3  # 小于刷新余量 → ttl=0

    assert cache.get_or_fetch("key", fetch, now=10.0) == "tok-1"
    assert cache.get_or_fetch("key", fetch, now=10.0) == "tok-2"
    assert len(calls) == 2


def test_token_cache_different_api_key_does_not_reuse_old_token():
    cache = BaiduTokenCache(margin_secs=0)
    assert cache.get_or_fetch("key-a", lambda: ("tok-a", 100), now=1.0) == "tok-a"
    assert cache.get_or_fetch("key-b", lambda: ("tok-b", 100), now=2.0) == "tok-b"
    assert cache.get_or_fetch("key-a", lambda: ("tok-a2", 100), now=3.0) == "tok-a2"


def test_token_cache_invalidate_only_matching_token():
    cache = BaiduTokenCache(margin_secs=0)
    cache.get_or_fetch("key", lambda: ("tok-a", 100), now=1.0)
    cache.invalidate("tok-other")
    assert cache.get_or_fetch("key", lambda: pytest.fail("should stay cached"), now=2.0) == "tok-a"
    cache.invalidate("tok-a")
    assert cache.get_or_fetch("key", lambda: ("tok-b", 100), now=3.0) == "tok-b"


def test_token_cache_failure_is_not_cached():
    cache = BaiduTokenCache(margin_secs=0)
    calls = []

    def failing_fetch():
        calls.append(1)
        raise ProxyError("boom")

    with pytest.raises(ProxyError):
        cache.get_or_fetch("key", failing_fetch, now=1.0)
    assert cache.get_or_fetch("key", lambda: ("tok-ok", 100), now=2.0) == "tok-ok"
    assert len(calls) == 1


def test_token_cache_refresh_is_single_flight():
    cache = BaiduTokenCache(margin_secs=0)
    fetch_started = threading.Event()
    release_fetch = threading.Event()
    fetch_calls = 0
    results = []
    errors = []

    def fetch():
        nonlocal fetch_calls
        fetch_calls += 1
        fetch_started.set()
        assert release_fetch.wait(2.0)
        return "tok-shared", 100

    def worker():
        try:
            results.append(cache.get_or_fetch("key", fetch))
        except BaseException as exc:  # pragma: no cover
            errors.append(exc)

    t1 = threading.Thread(target=worker)
    t1.start()
    assert fetch_started.wait(2.0)
    t2 = threading.Thread(target=worker)
    t2.start()
    time.sleep(0.05)  # 让第二个线程走到刷新锁并等待
    release_fetch.set()
    t1.join(2.0)
    t2.join(2.0)

    assert errors == []
    assert results == ["tok-shared", "tok-shared"]
    assert fetch_calls == 1


def test_session_limiter_enforces_cap_and_release():
    limiter = SessionLimiter(2)
    assert limiter.try_acquire() is True
    assert limiter.try_acquire() is True
    assert limiter.try_acquire() is False
    assert limiter.active == 2
    limiter.release()
    assert limiter.active == 1
    assert limiter.try_acquire() is True
    limiter.release()
    limiter.release()
    limiter.release()  # 多余释放不能变负数
    assert limiter.active == 0


# ---------------------------------------------------------------------------
# 讯飞 WebSocket 代理（假客户端 + 假上游）
# ---------------------------------------------------------------------------

class FakeClient:
    def __init__(self, inbound=None):
        self.inbound = deque(inbound or [])
        self.sent = []
        self.closed = False

    def send(self, data):
        if self.closed:
            raise RuntimeError("client closed")
        self.sent.append(data)

    def receive(self, timeout=None):
        if self.inbound:
            item = self.inbound.popleft()
            if isinstance(item, BaseException):
                raise item
            return item
        if timeout:
            time.sleep(min(timeout, 0.01))
        return None


class FakeUpstream:
    def __init__(self, incoming=None):
        self.incoming = deque(incoming or [])
        self.sent = []  # 客户端 → 上游的普通数据帧
        self.pongs = []  # 模拟 recv_data_frame 自动回复的 Pong
        self.close_calls = 0
        self.closed = False

    def recv_data_frame(self, control_frame=False):
        if not self.incoming:
            time.sleep(0.005)
            raise websocket.WebSocketTimeoutException("timeout")
        item = self.incoming.popleft()
        if isinstance(item, BaseException):
            raise item
        opcode, data = item
        if opcode == websocket.ABNF.OPCODE_PING:
            # websocket-client 的真实行为：recv_data_frame 返回 Ping 前已自动回 Pong
            self.pongs.append(bytes(data))
        return opcode, SimpleNamespace(data=data)

    def send(self, data):
        self.sent.append(("text", data))
        return len(data)

    def send_binary(self, data):
        self.sent.append(("binary", data))
        return len(data)

    def close(self, timeout=None):
        self.close_calls += 1
        self.closed = True


def _run_proxy(client, *, upstream=None, connect=None, idle_timeout=1.0, build=None, log=None):
    if connect is None:
        assert upstream is not None
        connect = lambda url: upstream  # noqa: E731
    proxy_xfyun_session(
        client,
        build_url=build or (lambda: "wss://xf.test/ast/communicate/v1?signature=secret"),
        connect_upstream=connect,
        idle_timeout=idle_timeout,
        poll_interval=0.005,
        log=log or logging.getLogger("test.ws"),
    )


def test_proxy_forwards_upstream_text_binary_and_handles_control_frames():
    result = {"msg_type": "result", "data": {"ls": False}}
    text_frame = json.dumps(result, ensure_ascii=False).encode("utf-8")
    second_text = b'{"msg_type":"result","data":{"ls":true}}'
    upstream = FakeUpstream(
        [
            (websocket.ABNF.OPCODE_TEXT, text_frame),
            (websocket.ABNF.OPCODE_BINARY, b"\x00\x01\x02"),
            (websocket.ABNF.OPCODE_PING, b"hb"),
            (websocket.ABNF.OPCODE_PONG, b"hb"),
            (websocket.ABNF.OPCODE_TEXT, b"\xff\xfe"),  # 非法 UTF-8 丢弃
            (websocket.ABNF.OPCODE_TEXT, second_text),
            (websocket.ABNF.OPCODE_CLOSE, b""),
        ]
    )
    client = FakeClient()
    _run_proxy(client, upstream=upstream)

    assert client.sent == [text_frame.decode("utf-8"), b"\x00\x01\x02", second_text.decode("utf-8")]
    assert upstream.pongs == [b"hb"]  # Ping 被应答，且不向客户端透传控制帧
    assert upstream.sent == []
    assert upstream.closed is True
    assert upstream.close_calls >= 1


def test_proxy_forwards_client_binary_and_text_then_cleans_up_on_client_disconnect():
    from simple_websocket import ConnectionClosed

    client = FakeClient(
        inbound=[
            b"\x00\x01\x02",
            '{"end":true}',
            bytearray(b"abc"),
            ConnectionClosed(1000, "client gone"),
        ]
    )
    upstream = FakeUpstream()
    _run_proxy(client, upstream=upstream)

    assert upstream.sent == [
        ("binary", b"\x00\x01\x02"),
        ("text", '{"end":true}'),
        ("binary", b"abc"),
    ]
    assert upstream.closed is True
    assert client.sent == []


def test_proxy_closes_upstream_when_client_send_raises_oserror():
    client = FakeClient(inbound=[OSError("connection reset")])
    upstream = FakeUpstream()
    _run_proxy(client, upstream=upstream)
    assert upstream.closed is True
    assert upstream.sent == []


@pytest.mark.parametrize("status", [401, 403])
def test_proxy_connect_auth_failure_sends_xf_auth_error_and_hides_url(status, caplog):
    caplog.set_level(logging.DEBUG)
    client = FakeClient()

    def connect(url):
        raise websocket.WebSocketBadStatusException("Handshake status %d Unauthorized" % status, status)

    _run_proxy(
        client,
        connect=connect,
        build=lambda: "wss://xf.test/ast/communicate/v1?accessKeyId=AK-secret&signature=SIG-secret",
    )
    assert len(client.sent) == 1
    payload = json.loads(client.sent[0])
    assert payload["type"] == "error"
    assert payload["code"] == "xf_auth"
    assert "讯飞鉴权失败" in payload["message"]
    assert "AK-secret" not in caplog.text
    assert "SIG-secret" not in caplog.text


def test_proxy_connect_network_failure_sends_xf_network_error():
    client = FakeClient()
    _run_proxy(client, connect=lambda url: (_ for _ in ()).throw(OSError("connection refused")))
    payload = json.loads(client.sent[0])
    assert payload["type"] == "error"
    assert payload["code"] == "xf_network"
    assert "连接讯飞识别服务失败" in payload["message"]


def test_proxy_build_url_failure_sends_xf_network_error_without_leaking_exception(caplog):
    caplog.set_level(logging.DEBUG)
    client = FakeClient()
    _run_proxy(
        client,
        connect=lambda url: pytest.fail("connect must not run"),
        build=lambda: (_ for _ in ()).throw(RuntimeError("secret-in-error")),
    )
    payload = json.loads(client.sent[0])
    assert payload["code"] == "xf_network"
    assert "secret-in-error" not in caplog.text


def test_proxy_upstream_read_error_ends_session_after_delivering_prior_frames():
    upstream = FakeUpstream(
        [
            (websocket.ABNF.OPCODE_TEXT, b'{"frame":1}'),
            websocket.WebSocketConnectionClosedException("upstream dropped"),
        ]
    )
    client = FakeClient()
    _run_proxy(client, upstream=upstream)
    assert client.sent == ['{"frame":1}']
    assert upstream.closed is True


def test_proxy_idle_timeout_closes_upstream():
    upstream = FakeUpstream()
    client = FakeClient()
    started = time.monotonic()
    _run_proxy(client, upstream=upstream, idle_timeout=0.04)
    elapsed = time.monotonic() - started
    assert elapsed >= 0.03
    assert elapsed < 1.0
    assert upstream.closed is True
    assert client.sent == []


def test_proxy_client_disconnect_is_detected_even_if_send_fails_later():
    upstream = FakeUpstream()
    client = FakeClient()
    client.closed = True  # 下一次 client.send 抛错（模拟慢速写入时对端已断开）
    upstream.incoming.extend(
        [
            (websocket.ABNF.OPCODE_TEXT, b'{"frame":1}'),
            (websocket.ABNF.OPCODE_TEXT, b'{"frame":2}'),
        ]
    )
    _run_proxy(client, upstream=upstream, idle_timeout=0.05)
    assert upstream.closed is True
