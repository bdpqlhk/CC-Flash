"""CC Flash 云端 Key 代理（Flask）。

百度 OCR 与讯飞语音转写的上游凭据只保存在本服务的环境变量中，绝不下发给 CC Flash。
对外仅暴露三个端点：
  GET  /healthz         健康检查（无需鉴权，只返回配置布尔值，不返回任何密钥）
  POST /cloud/ocr       原始图片字节 -> 百度通用文字识别原始 JSON
  WS   /cloud/iflytek   双向透传讯飞实时语音转写（大模型版）原生帧

鉴权：Authorization: Bearer <token>
  令牌读取优先级：CCFLASH_CLOUD_TOKEN -> CCFLASH_RELAY_HOST_TOKEN（≥32 字符才生效）。
上游凭据沿用旧 relay 的环境变量名，方便直接迁移已有腾讯云 .env：
  CCFLASH_XFYUN_APP_ID / CCFLASH_XFYUN_API_KEY / CCFLASH_XFYUN_API_SECRET
  CCFLASH_BAIDU_API_KEY / CCFLASH_BAIDU_SECRET_KEY

部署：gunicorn --config gunicorn.conf.py app:app（单 worker + gthread 多线程）。
"""

from __future__ import annotations

import base64
import hashlib
import hmac
import json
import logging
import os
import re
import threading
import time
from dataclasses import dataclass
from datetime import datetime, timezone
from typing import Any, Callable, Mapping
from urllib.parse import quote

import requests
import websocket
from flask import Flask, Response, current_app, jsonify, request
from flask_sock import Sock
from simple_websocket import ConnectionClosed
from websocket import ABNF, WebSocketTimeoutException

logger = logging.getLogger("ccflash_cloud")

# ---- 上游协议常量（必须与 src-tauri/src/server/voice.rs、baidu_ocr.rs 保持一致）----
XF_WS_HOST = "office-api-ast-dx.iflyaisol.com"
XF_WS_PATH = "/ast/communicate/v1"
XF_WS_ENDPOINT = f"wss://{XF_WS_HOST}{XF_WS_PATH}"

BAIDU_TOKEN_URL = "https://aip.baidubce.com/oauth/2.0/token"
BAIDU_OCR_URL = "https://aip.baidubce.com/rest/2.0/ocr/v1/general_basic"
BAIDU_TOKEN_DEFAULT_EXPIRES_IN = 30 * 24 * 3600
BAIDU_TOKEN_TTL_MARGIN_SECS = 5 * 24 * 3600  # 百度下发 30 天，提前 5 天刷新

# ---- 服务默认值 ----
MIN_AUTH_TOKEN_LEN = 32
DEFAULT_MAX_OCR_BYTES = 8 * 1024 * 1024  # 沿用旧 /cloud/ocr 的 8 MiB 上限
DEFAULT_XFYUN_CONNECT_TIMEOUT = 10.0
DEFAULT_VOICE_IDLE_TIMEOUT = 30.0
DEFAULT_MAX_VOICE_SESSIONS = 2
DEFAULT_VOICE_POLL_INTERVAL = 0.25
DEFAULT_MAX_WS_MESSAGE_BYTES = 256 * 1024
DEFAULT_HTTP_TIMEOUT = (10.0, 30.0)  # (连接, 读取) 秒

PROTECTED_PATHS = frozenset({"/cloud/ocr", "/cloud/iflytek"})

_XF_AUTH_ERROR = {
    "type": "error",
    "code": "xf_auth",
    "message": "讯飞鉴权失败，请检查语音识别凭证配置（APP_ID/API_KEY/API_SECRET）",
}
_XF_NETWORK_ERROR = {
    "type": "error",
    "code": "xf_network",
    "message": "连接讯飞识别服务失败，请检查网络后重试",
}
_VOICE_BUSY_ERROR = {
    "type": "error",
    "code": "too_many_sessions",
    "message": "语音识别连接数已达上限，请稍后再试",
}


class ProxyError(Exception):
    """可安全返回给调用方的上游/配置错误（message 不含凭据）。"""

    def __init__(self, message: str, status: int = 502):
        super().__init__(message)
        self.message = message
        self.status = status


# ---------------------------------------------------------------------------
# 通用配置与脱敏
# ---------------------------------------------------------------------------

def _env(name: str) -> str:
    return os.environ.get(name, "").strip()


def _env_positive_int(name: str, default: int) -> int:
    raw = _env(name)
    if not raw:
        return default
    try:
        value = int(raw)
    except ValueError:
        logger.warning("环境变量 %s 不是整数，使用默认值 %s", name, default)
        return default
    if value <= 0:
        logger.warning("环境变量 %s 必须为正整数，使用默认值 %s", name, default)
        return default
    return value


def _env_positive_float(name: str, default: float) -> float:
    raw = _env(name)
    if not raw:
        return default
    try:
        value = float(raw)
    except ValueError:
        logger.warning("环境变量 %s 不是数字，使用默认值 %s", name, default)
        return default
    if value <= 0:
        logger.warning("环境变量 %s 必须大于 0，使用默认值 %s", name, default)
        return default
    return value


def _brief_error(exc: BaseException, limit: int = 300) -> str:
    """日志脱敏：去掉 URL 查询串（可能含 client_secret/access_token）并限长。"""
    try:
        text = str(exc)
    except Exception:
        return type(exc).__name__
    text = text.split("?", 1)[0].replace("\r", " ").replace("\n", " ").strip()
    return text[:limit] or type(exc).__name__


def _redact(text: str, secrets: tuple[str, ...]) -> str:
    for secret in secrets:
        if secret:
            text = text.replace(secret, "***")
    return text


def _json_error(message: str, status: int) -> Response:
    resp = jsonify(error=message)
    resp.status_code = status
    return resp


# ---------------------------------------------------------------------------
# 讯飞握手签名（逐行对齐 voice.rs::signed_rtasr_url）
# ---------------------------------------------------------------------------

def percent_encode(value: str) -> str:
    """RFC3986 严格百分号编码：仅保留 A-Za-z0-9-_.~，其余按 UTF-8 字节编码。"""
    return quote(value, safe="-_.~", encoding="utf-8", errors="strict")


def utc_iso_now(now: datetime | None = None) -> str:
    now = now or datetime.now(timezone.utc)
    return now.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S+0000")


def sign_xfyun_params(
    app_id: str, access_key_id: str, access_key_secret: str, utc: str
) -> tuple[list[tuple[str, str]], str]:
    """返回 (按参数名升序排列的参数表, base64(HMAC-SHA1) 签名)。"""
    params = [
        ("accessKeyId", access_key_id),
        ("appId", app_id),
        ("audio_encode", "pcm_s16le"),
        ("lang", "autodialect"),
        ("samplerate", "16000"),
        ("utc", utc),
    ]
    params.sort(key=lambda item: item[0])  # ASCII 字典序与 Rust str::cmp 一致
    base = "&".join(f"{percent_encode(k)}={percent_encode(v)}" for k, v in params)
    digest = hmac.new(
        access_key_secret.encode("utf-8"), base.encode("ascii"), hashlib.sha1
    ).digest()
    signature = base64.b64encode(digest).decode("ascii")
    return params, signature


def build_xfyun_url(
    app_id: str,
    access_key_id: str,
    access_key_secret: str,
    *,
    now: datetime | None = None,
    endpoint: str = XF_WS_ENDPOINT,
) -> str:
    """构造带签名的讯飞握手地址（签名参数按原始名升序，signature 追加在末尾）。"""
    utc = utc_iso_now(now)
    params, signature = sign_xfyun_params(app_id, access_key_id, access_key_secret, utc)
    query = [f"{percent_encode(k)}={percent_encode(v)}" for k, v in params]
    query.append(f"signature={percent_encode(signature)}")
    return f"{endpoint}?{'&'.join(query)}"


# ---------------------------------------------------------------------------
# 凭证读取与鉴权
# ---------------------------------------------------------------------------

def _xfyun_creds(cfg: Mapping[str, Any]) -> tuple[str, str, str] | None:
    values = tuple(str(cfg.get(key) or "").strip() for key in ("XFYUN_APP_ID", "XFYUN_API_KEY", "XFYUN_API_SECRET"))
    if all(values):
        return values  # type: ignore[return-value]
    return None


def _baidu_creds(cfg: Mapping[str, Any]) -> tuple[str, str] | None:
    values = tuple(str(cfg.get(key) or "").strip() for key in ("BAIDU_API_KEY", "BAIDU_SECRET_KEY"))
    if all(values):
        return values  # type: ignore[return-value]
    return None


def _auth_token_usable(token: Any) -> bool:
    return isinstance(token, str) and len(token) >= MIN_AUTH_TOKEN_LEN


def _bearer_token(authorization: str | None) -> str | None:
    if not authorization:
        return None
    scheme, sep, credentials = authorization.partition(" ")
    if not sep or scheme.lower() != "bearer":
        return None
    credentials = credentials.strip()
    return credentials or None


def _token_matches(provided: str, expected: str) -> bool:
    return hmac.compare_digest(provided.encode("utf-8"), expected.encode("utf-8"))


# ---------------------------------------------------------------------------
# 百度 OCR：access_token 缓存（线程安全 + 单飞刷新）
# ---------------------------------------------------------------------------

class BaiduTokenCache:
    """进程内缓存百度 access_token；刷新时只允许一个线程请求百度，其余等待后复用。"""

    def __init__(self, margin_secs: float = BAIDU_TOKEN_TTL_MARGIN_SECS):
        self._margin_secs = margin_secs
        self._lock = threading.Lock()
        self._refresh_lock = threading.Lock()
        self._token: str | None = None
        self._api_key: str | None = None
        self._expires_at = 0.0

    def clear(self) -> None:
        with self._lock:
            self._token = None
            self._api_key = None
            self._expires_at = 0.0

    def invalidate(self, token: str | None = None) -> None:
        """使指定 token 失效；不误清并发请求刚刚换回的新 token。"""
        with self._lock:
            if token is None or self._token == token:
                self._token = None
                self._api_key = None
                self._expires_at = 0.0

    def _cached_locked(self, api_key: str, now: float) -> str | None:
        if self._token is not None and self._api_key == api_key and now < self._expires_at:
            return self._token
        return None

    def get_or_fetch(
        self,
        api_key: str,
        fetch: Callable[[], tuple[str, float]],
        *,
        now: float | None = None,
    ) -> str:
        current = time.monotonic() if now is None else now
        with self._lock:
            cached = self._cached_locked(api_key, current)
            if cached is not None:
                return cached
        with self._refresh_lock:
            current = time.monotonic() if now is None else now
            with self._lock:
                cached = self._cached_locked(api_key, current)
                if cached is not None:
                    return cached
            token, expires_in = fetch()
            # 对齐 Rust: expires_in.saturating_sub(5 天)；剩余寿命不足余量时下次调用会重取
            ttl = max(0.0, float(expires_in) - self._margin_secs)
            with self._lock:
                self._token = token
                self._api_key = api_key
                self._expires_at = current + ttl
            return token


def _fetch_baidu_token(api_key: str, secret_key: str, timeout: tuple[float, float]) -> tuple[str, float]:
    params = {
        "grant_type": "client_credentials",
        "client_id": api_key,
        "client_secret": secret_key,
    }
    try:
        resp = requests.post(BAIDU_TOKEN_URL, params=params, timeout=timeout)
    except requests.RequestException as exc:
        logger.warning("百度认证请求失败: %s", _brief_error(exc))
        raise ProxyError("百度认证请求失败，请稍后重试", 502) from None

    try:
        data = resp.json()
    except ValueError:
        logger.warning("百度认证响应不是合法 JSON（HTTP %s）", resp.status_code)
        raise ProxyError("百度认证响应解析失败，请稍后重试", 502) from None
    if not isinstance(data, dict):
        logger.warning("百度认证响应格式异常（HTTP %s）", resp.status_code)
        raise ProxyError("百度认证响应格式异常，请稍后重试", 502) from None

    token = data.get("access_token")
    if not isinstance(token, str) or not token:
        raw_desc = data.get("error_description") or data.get("error") or "未知错误"
        desc = _redact(str(raw_desc), (api_key, secret_key)).strip()[:200] or "未知错误"
        logger.warning("百度认证被拒绝（HTTP %s）: %s", resp.status_code, desc)
        raise ProxyError(f"百度认证失败: {desc}", 502)

    raw_expires = data.get("expires_in", BAIDU_TOKEN_DEFAULT_EXPIRES_IN)
    if (
        isinstance(raw_expires, (int, float))
        and not isinstance(raw_expires, bool)
        and raw_expires >= 0
    ):
        expires_in = float(raw_expires)
    else:
        expires_in = float(BAIDU_TOKEN_DEFAULT_EXPIRES_IN)
    return token, expires_in


def _call_baidu_ocr(
    token: str, image: bytes, timeout: tuple[float, float]
) -> tuple[bytes, Any]:
    encoded_image = base64.b64encode(image).decode("ascii")
    try:
        resp = requests.post(
            BAIDU_OCR_URL,
            params={"access_token": token},
            data={"image": encoded_image},
            timeout=timeout,
        )
    except requests.RequestException as exc:
        # 异常原文可能含 ?access_token=...，_brief_error 已剥离查询串
        logger.warning("百度识别请求失败: %s", _brief_error(exc))
        raise ProxyError("百度识别请求失败，请稍后重试", 502) from None
    try:
        data = resp.json()
    except ValueError:
        logger.warning("百度识别响应不是合法 JSON（HTTP %s）", resp.status_code)
        raise ProxyError("百度识别响应解析失败，请稍后重试", 502) from None
    return resp.content, data


def _baidu_error_code(data: Any) -> int | None:
    if not isinstance(data, dict):
        return None
    code = data.get("error_code")
    if isinstance(code, int) and not isinstance(code, bool):
        return code
    return None


def _format_limit(limit: int) -> str:
    if limit >= 1024 * 1024:
        return f"{limit / (1024 * 1024):g} MiB"
    if limit >= 1024:
        return f"{limit / 1024:g} KiB"
    return f"{limit} 字节"


def _read_body_limited(limit: int) -> tuple[bytes | None, str | None]:
    """按上限读取原始请求体；超限立即停止，避免把超大请求整体读入内存。"""
    limit = max(1, limit)
    declared = request.content_length
    if declared is not None and declared > limit:
        return None, "too_large"
    chunks: list[bytes] = []
    total = 0
    stream = request.stream
    while total <= limit:
        chunk = stream.read(min(64 * 1024, limit + 1 - total))
        if not chunk:
            break
        chunks.append(chunk)
        total += len(chunk)
    if total > limit:
        return None, "too_large"
    return b"".join(chunks), None


# ---------------------------------------------------------------------------
# 讯飞 WebSocket 代理
# ---------------------------------------------------------------------------

class SessionLimiter:
    """并发语音会话闸：每个会话占用一路讯飞计费连接。"""

    def __init__(self, limit: int):
        self._limit = max(1, int(limit))
        self._active = 0
        self._lock = threading.Lock()

    @property
    def active(self) -> int:
        with self._lock:
            return self._active

    def try_acquire(self) -> bool:
        with self._lock:
            if self._active >= self._limit:
                return False
            self._active += 1
            return True

    def release(self) -> None:
        with self._lock:
            if self._active > 0:
                self._active -= 1


@dataclass
class CloudState:
    token_cache: BaiduTokenCache
    voice_slots: SessionLimiter


def _connect_xfyun(url: str, connect_timeout: float, poll_interval: float) -> Any:
    """建立到讯飞的 WebSocket 连接。

    suppress_origin=True 对齐 Rust tokio-tungstenite（不发 Origin）；
    enable_multithread=True 允许主线程发送音频/结束帧的同时由下行线程读取与自动回 Pong。
    握手超时与后续轮询超时分开设置，后者让下行线程能及时响应停止信号。
    """
    upstream = websocket.create_connection(
        url,
        timeout=connect_timeout,
        suppress_origin=True,
        enable_multithread=True,
    )
    upstream.settimeout(poll_interval)
    return upstream


def _is_xfyun_auth_failure(exc: BaseException) -> bool:
    status = getattr(exc, "status_code", None)
    if status is None:
        status = getattr(exc, "status", None)
    if status in (401, 403):
        return True
    try:
        head = str(exc).split("?", 1)[0][:300]
    except Exception:
        return False
    if re.search(r"\b(?:401|403)\b", head):
        return True
    lowered = head.lower()
    return "unauthorized" in lowered or "forbidden" in lowered


def _safe_client_send_json(client: Any, payload: Mapping[str, Any]) -> None:
    try:
        client.send(json.dumps(payload, ensure_ascii=False, separators=(",", ":")))
    except Exception:
        pass


def proxy_xfyun_session(
    client: Any,
    *,
    build_url: Callable[[], str],
    connect_upstream: Callable[[str], Any],
    idle_timeout: float,
    poll_interval: float = DEFAULT_VOICE_POLL_INTERVAL,
    log: logging.Logger = logger,
) -> None:
    """在已升级的客户端 WS 与讯飞上游 WS 之间双向透传原生帧。

    - 客户端 -> 讯飞：binary PCM / text JSON 原样转发；
    - 讯飞 -> 客户端：text JSON / binary 原样转发；控制帧不向客户端透传；
      Ping 由 websocket-client 的 recv_data_frame 自动回 Pong（上游心跳不能断）；
      收到上游 Close/读错误/流结束即结束本会话并关闭客户端；
    - 连接失败：按 voice.rs 约定给客户端发一帧 {"type":"error","code":"xf_auth"|"xf_network"}；
    - 客户端断开/空闲超时：关闭上游连接，避免讯飞会话与线程泄漏。
    """
    url: str | None = None
    try:
        url = build_url()
        connect_error: BaseException | None = None
        upstream: Any = None
        try:
            upstream = connect_upstream(url)
        except Exception as exc:
            connect_error = exc
        finally:
            url = None  # 不保留带签名的握手地址
        if connect_error is not None:
            auth_fail = _is_xfyun_auth_failure(connect_error)
            log.warning(
                "连接讯飞失败: type=%s status=%s detail=%s",
                type(connect_error).__name__,
                getattr(connect_error, "status_code", None),
                _brief_error(connect_error),
            )
            _safe_client_send_json(client, _XF_AUTH_ERROR if auth_fail else _XF_NETWORK_ERROR)
            return
    except Exception as exc:
        log.error("生成讯飞握手地址失败: %s", type(exc).__name__)
        _safe_client_send_json(client, _XF_NETWORK_ERROR)
        return

    stop = threading.Event()
    upstream_ended = threading.Event()

    def _pump_upstream() -> None:
        try:
            while not stop.is_set():
                try:
                    # control_frame=True 时 Ping 也会返回，但 recv_data_frame 在返回前已自动发过 Pong，
                    # 这里不能重复 pong；Close 同样由 recv_data_frame 自动回 Close 帧。
                    opcode, frame = upstream.recv_data_frame(control_frame=True)
                except WebSocketTimeoutException:
                    continue
                except Exception as exc:
                    if not stop.is_set():
                        log.warning(
                            "讯飞下行读取失败: %s: %s",
                            type(exc).__name__,
                            _brief_error(exc),
                        )
                    break

                if opcode == ABNF.OPCODE_TEXT:
                    raw = frame.data
                    try:
                        text = raw.decode("utf-8") if isinstance(raw, (bytes, bytearray)) else str(raw)
                    except UnicodeDecodeError:
                        log.warning("讯飞下行文本帧不是合法 UTF-8，已丢弃")
                        continue
                    try:
                        client.send(text)
                    except Exception:
                        break
                elif opcode == ABNF.OPCODE_BINARY:
                    raw = frame.data
                    if isinstance(raw, str):
                        raw = raw.encode("utf-8")
                    try:
                        client.send(bytes(raw))
                    except Exception:
                        break
                elif opcode == ABNF.OPCODE_CLOSE:
                    break
                elif opcode in (ABNF.OPCODE_PING, ABNF.OPCODE_PONG):
                    continue
        finally:
            upstream_ended.set()

    reader = threading.Thread(target=_pump_upstream, name="ccflash-xfyun-downlink", daemon=True)
    reader.start()
    last_client_activity = time.monotonic()

    try:
        while not upstream_ended.is_set():
            try:
                data = client.receive(timeout=poll_interval)
            except (ConnectionClosed, OSError):
                break

            if data is None:
                # simple-websocket 等待超时返回 None；底层断连会在下一次/本次抛 ConnectionClosed
                if idle_timeout > 0 and time.monotonic() - last_client_activity >= idle_timeout:
                    log.info("语音代理会话客户端空闲超时（%.0fs），关闭连接", idle_timeout)
                    break
                continue

            last_client_activity = time.monotonic()
            try:
                if isinstance(data, str):
                    upstream.send(data)
                elif isinstance(data, (bytes, bytearray)):
                    upstream.send_binary(bytes(data))
            except WebSocketTimeoutException:
                log.warning("向讯飞发送超时，关闭语音会话")
                break
            except Exception as exc:
                if not upstream_ended.is_set():
                    log.warning("向讯飞发送失败: %s: %s", type(exc).__name__, _brief_error(exc))
                break
    finally:
        stop.set()
        # close 默认最多等 3s 对端 Close 帧；客户端已断开时没必要久等，限时后直接 shutdown 释放上游连接
        try:
            upstream.close(timeout=0.25)
        except Exception:
            pass
        reader.join(timeout=2.0)


# ---------------------------------------------------------------------------
# Flask 应用工厂
# ---------------------------------------------------------------------------

def _env_config() -> dict[str, Any]:
    return {
        # 新名优先，兼容旧 relay .env 里的 CCFLASH_RELAY_HOST_TOKEN
        "CLOUD_AUTH_TOKEN": _env("CCFLASH_CLOUD_TOKEN") or _env("CCFLASH_RELAY_HOST_TOKEN"),
        "XFYUN_APP_ID": _env("CCFLASH_XFYUN_APP_ID"),
        "XFYUN_API_KEY": _env("CCFLASH_XFYUN_API_KEY"),
        "XFYUN_API_SECRET": _env("CCFLASH_XFYUN_API_SECRET"),
        "BAIDU_API_KEY": _env("CCFLASH_BAIDU_API_KEY"),
        "BAIDU_SECRET_KEY": _env("CCFLASH_BAIDU_SECRET_KEY"),
        "MAX_OCR_BYTES": _env_positive_int("CCFLASH_CLOUD_MAX_OCR_BYTES", DEFAULT_MAX_OCR_BYTES),
        "XFYUN_CONNECT_TIMEOUT": _env_positive_float(
            "CCFLASH_CLOUD_XFYUN_CONNECT_TIMEOUT", DEFAULT_XFYUN_CONNECT_TIMEOUT
        ),
        "VOICE_IDLE_TIMEOUT": _env_positive_float(
            "CCFLASH_CLOUD_VOICE_IDLE_TIMEOUT", DEFAULT_VOICE_IDLE_TIMEOUT
        ),
        "MAX_VOICE_SESSIONS": _env_positive_int(
            "CCFLASH_CLOUD_MAX_VOICE_SESSIONS", DEFAULT_MAX_VOICE_SESSIONS
        ),
        "XFYUN_WS_ENDPOINT": XF_WS_ENDPOINT,
        "HTTP_TIMEOUT": DEFAULT_HTTP_TIMEOUT,
        "BAIDU_TOKEN_TTL_MARGIN_SECS": BAIDU_TOKEN_TTL_MARGIN_SECS,
        "VOICE_POLL_INTERVAL": DEFAULT_VOICE_POLL_INTERVAL,
        "MAX_WS_MESSAGE_BYTES": DEFAULT_MAX_WS_MESSAGE_BYTES,
    }


def create_app(overrides: Mapping[str, Any] | None = None) -> Flask:
    app = Flask(__name__)
    app.config.from_mapping(_env_config())
    if overrides:
        app.config.update(overrides)
    app.json.ensure_ascii = False
    app.json.sort_keys = False

    max_ws_message = int(app.config["MAX_WS_MESSAGE_BYTES"])
    if max_ws_message <= 0:
        max_ws_message = DEFAULT_MAX_WS_MESSAGE_BYTES
    app.config["SOCK_SERVER_OPTIONS"] = {
        "max_message_size": max_ws_message,
        "ping_interval": None,
    }

    state = CloudState(
        token_cache=BaiduTokenCache(float(app.config["BAIDU_TOKEN_TTL_MARGIN_SECS"])),
        voice_slots=SessionLimiter(int(app.config["MAX_VOICE_SESSIONS"])),
    )
    app.extensions["ccflash_cloud"] = state
    sock = Sock(app)

    @app.before_request
    def _guard_protected() -> Response | None:
        if request.path not in PROTECTED_PATHS:
            return None
        token = current_app.config["CLOUD_AUTH_TOKEN"]
        # 服务端未配置/令牌过短时 fail closed（503 而非 401，便于运维定位）
        if not _auth_token_usable(token):
            return _json_error("服务端未配置有效的访问令牌", 503)
        provided = _bearer_token(request.headers.get("Authorization"))
        if provided is None or not _token_matches(provided, token):
            resp = _json_error("未授权", 401)
            resp.headers["WWW-Authenticate"] = "Bearer"
            return resp
        if request.path == "/cloud/iflytek":
            if _xfyun_creds(current_app.config) is None:
                return _json_error("讯飞语音识别未配置", 503)
            if request.method == "GET" and request.headers.get("Upgrade", "").lower() != "websocket":
                return _json_error("需要 WebSocket 升级", 426)
        return None

    @app.get("/healthz")
    def healthz() -> Response:
        cfg = current_app.config
        return jsonify(
            status="ok",
            service="ccflash-cloud-proxy",
            auth_configured=_auth_token_usable(cfg["CLOUD_AUTH_TOKEN"]),
            ocr_configured=_baidu_creds(cfg) is not None,
            iflytek_configured=_xfyun_creds(cfg) is not None,
        )

    @app.post("/cloud/ocr")
    def cloud_ocr() -> Response:
        cfg = current_app.config
        limit = int(cfg["MAX_OCR_BYTES"])
        body, too_large = _read_body_limited(limit)
        if too_large:
            return _json_error(f"图片过大（上限 {_format_limit(max(1, limit))}）", 413)
        if not body:
            return _json_error("图片为空", 400)

        creds = _baidu_creds(cfg)
        if creds is None:
            return _json_error("百度 OCR 未配置", 503)
        api_key, secret_key = creds
        state_: CloudState = current_app.extensions["ccflash_cloud"]

        try:
            token = state_.token_cache.get_or_fetch(
                api_key,
                lambda: _fetch_baidu_token(api_key, secret_key, tuple(cfg["HTTP_TIMEOUT"])),
            )
            raw, data = _call_baidu_ocr(token, body, tuple(cfg["HTTP_TIMEOUT"]))
        except ProxyError as exc:
            return _json_error(exc.message, exc.status)

        error_code = _baidu_error_code(data)
        if error_code is not None:
            if error_code in (110, 111):
                # access_token 无效/过期：只让本次使用的 token 失效，下次请求自动重取
                state_.token_cache.invalidate(token)
            logger.warning("百度 OCR 返回错误: error_code=%s error_msg=%r", error_code, data.get("error_msg"))
            # 百度 API 级错误（额度耗尽 17/19、参数/图片错误等）原样透传 JSON 与 HTTP 200
        return Response(raw, status=200, mimetype="application/json")

    @sock.route("/cloud/iflytek")
    def cloud_iflytek(ws: Any) -> None:
        cfg = current_app.config
        state_: CloudState = current_app.extensions["ccflash_cloud"]
        if not state_.voice_slots.try_acquire():
            _safe_client_send_json(ws, _VOICE_BUSY_ERROR)
            return
        try:
            creds = _xfyun_creds(cfg)
            if creds is None:  # before_request 已拦截，这里兜底避免竞态
                _safe_client_send_json(ws, _XF_AUTH_ERROR)
                return
            app_id, api_key, api_secret = creds
            endpoint = str(cfg["XFYUN_WS_ENDPOINT"])
            connect_timeout = float(cfg["XFYUN_CONNECT_TIMEOUT"])
            poll_interval = float(cfg["VOICE_POLL_INTERVAL"])
            proxy_xfyun_session(
                ws,
                build_url=lambda: build_xfyun_url(
                    app_id, api_key, api_secret, endpoint=endpoint
                ),
                connect_upstream=lambda url: _connect_xfyun(url, connect_timeout, poll_interval),
                idle_timeout=float(cfg["VOICE_IDLE_TIMEOUT"]),
                poll_interval=poll_interval,
            )
        finally:
            state_.voice_slots.release()

    return app


app = create_app()


if __name__ == "__main__":  # 仅本地调试；生产用 gunicorn
    app.run(
        host="127.0.0.1",
        port=int(os.environ.get("PORT", "8000")),
        threaded=True,
    )
