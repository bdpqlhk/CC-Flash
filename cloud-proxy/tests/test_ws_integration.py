"""真实链路集成测试：Gunicorn(gthread) + Flask-Sock 代理 ↔ 本地 mock 讯飞上游。

不访问外网、不需要任何真实凭据。验证：
  - 真实 HTTP/WS 升级前 Bearer 鉴权（401）与 /healthz；
  - 代理实际发出的讯飞握手 query 顺序、参数与 HMAC-SHA1 签名可被独立复算；
  - 文本/二进制帧双向透传、最终帧后上游关闭、客户端断开后上游连接被清理；
  - 上游 401 被分类为 xf_auth 错误帧；
  - 并发语音会话上限（too_many_sessions）；
  - 上游 Ping 由代理自动回 Pong（原始 WebSocket 帧级验证）。
"""

from __future__ import annotations

import base64
import hashlib
import hmac
import json
import os
import re
import socket
import subprocess
import sys
import tempfile
import threading
import time
from datetime import datetime, timezone
from pathlib import Path
from urllib.parse import parse_qsl, quote

import pytest
import requests
import websocket

import app as cloud_app
from app import _connect_xfyun

ROOT = Path(__file__).resolve().parents[1]
AUTH_TOKEN = "integration-token-" + "i" * 40
AUTH_HEADER = {"Authorization": f"Bearer {AUTH_TOKEN}"}
XF_APP_ID = "it-app-id"
XF_API_KEY = "it-xf-api-key"
XF_API_SECRET = "it-xf-api-secret"


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def _poll_http(url: str, timeout: float = 10.0) -> None:
    deadline = time.monotonic() + timeout
    last_error = None
    while time.monotonic() < deadline:
        try:
            with requests.get(url, timeout=0.5) as resp:
                if resp.status_code == 200:
                    return
                last_error = f"HTTP {resp.status_code}"
        except requests.RequestException as exc:
            last_error = exc
        time.sleep(0.05)
    raise AssertionError(f"service did not become ready: {url} ({last_error})")


def _wait_until(predicate, timeout: float = 5.0, interval: float = 0.03):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        last = predicate()
        if last:
            return last
        time.sleep(interval)
    raise AssertionError(f"condition not met within {timeout}s (last={last!r})")


MOCK_UPSTREAM_APP = r'''
import json

from flask import Flask, jsonify, request
from flask_sock import Sock

app = Flask(__name__)
sock = Sock(app)
STATE = {"reject": False, "active": 0, "total": 0, "last_query": ""}


@app.before_request
def reject_bad_handshake():
    if request.path == "/ast/communicate/v1":
        if STATE["reject"] or request.args.get("appId") != "it-app-id" or not request.args.get("signature"):
            return jsonify(error="unauthorized"), 401
    return None


@app.get("/__mock/ping")
def ping():
    return jsonify(ok=True)


@app.get("/__mock/config")
def config():
    if "reject" in request.args:
        STATE["reject"] = request.args.get("reject") == "1"
    return jsonify(reject=STATE["reject"], active=STATE["active"], total=STATE["total"])


@app.get("/__mock/last_query")
def last_query():
    return jsonify(query=STATE["last_query"])


@sock.route("/ast/communicate/v1")
def communicate(ws):
    STATE["total"] += 1
    STATE["active"] += 1
    try:
        STATE["last_query"] = request.query_string.decode("utf-8", "replace")
        ws.send(json.dumps({"msg_type": "started", "mode": "mock"}))
        while True:
            data = ws.receive()
            if data is None:
                continue
            if isinstance(data, str):
                try:
                    msg = json.loads(data)
                except ValueError:
                    msg = {}
                if msg.get("end") is True:
                    ws.send(json.dumps({
                        "msg_type": "result",
                        "data": {"ls": True, "cn": {"st": {"type": "0", "rt": [{"ws": [{"cw": [{"w": "end"}]}]}]}}},
                    }, ensure_ascii=False))
                    break
                ws.send(json.dumps({"msg_type": "echo_text", "text": data}, ensure_ascii=False))
            else:
                ws.send(data)
    finally:
        STATE["active"] -= 1
'''


PROXY_WSGI_APP = r'''
import os
import sys

sys.path.insert(0, os.environ["CLOUD_PROXY_DIR"])
import app as cloud_app

application = cloud_app.create_app()
application.config["XFYUN_WS_ENDPOINT"] = os.environ["IT_XFYUN_WS_ENDPOINT"]
'''


@pytest.fixture(scope="module")
def stack():
    tmpdir = Path(tempfile.mkdtemp(prefix="ccflash-cloud-it-"))
    mock_module = tmpdir / "mock_upstream.py"
    proxy_module = tmpdir / "it_proxy_wsgi.py"
    mock_module.write_text(MOCK_UPSTREAM_APP, encoding="utf-8")
    proxy_module.write_text(PROXY_WSGI_APP, encoding="utf-8")
    mock_log = (tmpdir / "mock.log").open("w+", encoding="utf-8")
    proxy_log = (tmpdir / "proxy.log").open("w+", encoding="utf-8")

    mock_port = _free_port()
    proxy_port = _free_port()

    clean_env = dict(os.environ)
    for key in (
        "http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY",
        "all_proxy", "ALL_PROXY", "CCFLASH_RELAY_HOST_TOKEN",
    ):
        clean_env.pop(key, None)

    mock_env = dict(clean_env)
    mock_env["PYTHONUNBUFFERED"] = "1"
    proxy_env = dict(clean_env)
    proxy_env.update(
        {
            "PYTHONUNBUFFERED": "1",
            "CLOUD_PROXY_DIR": str(ROOT),
            "IT_XFYUN_WS_ENDPOINT": f"ws://127.0.0.1:{mock_port}/ast/communicate/v1",
            "GUNICORN_BIND": f"127.0.0.1:{proxy_port}",
            "GUNICORN_THREADS": "8",
            "GUNICORN_LOG_LEVEL": "warning",
            "CCFLASH_CLOUD_TOKEN": AUTH_TOKEN,
            "CCFLASH_XFYUN_APP_ID": XF_APP_ID,
            "CCFLASH_XFYUN_API_KEY": XF_API_KEY,
            "CCFLASH_XFYUN_API_SECRET": XF_API_SECRET,
            "CCFLASH_BAIDU_API_KEY": "it-baidu-key",
            "CCFLASH_BAIDU_SECRET_KEY": "it-baidu-secret",
            "CCFLASH_CLOUD_VOICE_IDLE_TIMEOUT": "10",
            "CCFLASH_CLOUD_MAX_VOICE_SESSIONS": "2",
            "CCFLASH_CLOUD_MAX_OCR_BYTES": "64",
        }
    )

    mock_proc = subprocess.Popen(
        [
            sys.executable, "-m", "gunicorn",
            "--workers", "1", "--worker-class", "gthread", "--threads", "8",
            "--bind", f"127.0.0.1:{mock_port}",
            "--chdir", str(tmpdir), "mock_upstream:app",
        ],
        env=mock_env,
        stdout=mock_log,
        stderr=subprocess.STDOUT,
    )
    proxy_proc = None
    try:
        _poll_http(f"http://127.0.0.1:{mock_port}/__mock/ping")
        proxy_proc = subprocess.Popen(
            [
                sys.executable, "-m", "gunicorn",
                "--config", str(ROOT / "gunicorn.conf.py"),
                "--chdir", str(tmpdir), "it_proxy_wsgi:application",
            ],
            env=proxy_env,
            stdout=proxy_log,
            stderr=subprocess.STDOUT,
        )
        _poll_http(f"http://127.0.0.1:{proxy_port}/healthz")

        # 通过控制端口复位 mock 状态，避免模块内测试顺序影响
        requests.get(f"http://127.0.0.1:{mock_port}/__mock/config", params={"reject": "0"}, timeout=2)
        yield {
            "proxy_http": f"http://127.0.0.1:{proxy_port}",
            "proxy_ws": f"ws://127.0.0.1:{proxy_port}",
            "mock_http": f"http://127.0.0.1:{mock_port}",
        }
    finally:
        for proc in (proxy_proc, mock_proc):
            if proc is None:
                continue
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)
        for log_file in (mock_log, proxy_log):
            log_file.flush()
        mock_log.close()
        proxy_log.close()


def _ws_connect(stack, headers=None, timeout=5):
    return websocket.create_connection(
        stack["proxy_ws"] + "/cloud/iflytek",
        header=headers or {},
        timeout=timeout,
        suppress_origin=True,
        enable_multithread=True,
    )


def _mock_config(stack, **params):
    return requests.get(f"{stack['mock_http']}/__mock/config", params=params, timeout=2).json()


def _wait_mock_active(stack, expected):
    def check():
        try:
            cfg = _mock_config(stack)
        except requests.RequestException:
            return None  # 测试辅助端点偶发瞬断时重试，直到 _wait_until 超时
        return cfg if cfg["active"] == expected else None

    return _wait_until(check)


def _recv_json(ws, timeout=5):
    ws.settimeout(timeout)
    data = ws.recv()
    assert isinstance(data, str), f"expected text frame, got {data!r}"
    return json.loads(data)


def test_healthz_and_bearer_auth_over_real_http(stack):
    resp = requests.get(stack["proxy_http"] + "/healthz", timeout=3)
    assert resp.status_code == 200
    assert resp.json()["auth_configured"] is True
    assert resp.json()["iflytek_configured"] is True
    assert resp.json()["ocr_configured"] is True

    for headers in ({}, {"Authorization": "Bearer wrong-token"}, {"Authorization": f"Bearer {AUTH_TOKEN}x"}):
        with pytest.raises(websocket.WebSocketBadStatusException) as exc_info:
            _ws_connect(stack, headers=headers)
        assert exc_info.value.status_code == 401

    # 未做 WebSocket 升级的普通 GET：鉴权通过后返回 426（JSON），不会触发 Flask-Sock 内部错误
    plain = requests.get(stack["proxy_http"] + "/cloud/iflytek", headers=AUTH_HEADER, timeout=3)
    assert plain.status_code == 426
    assert plain.json() == {"error": "需要 WebSocket 升级"}


def test_ws_connects_with_valid_signature_and_expected_query_order(stack):
    ws = _ws_connect(stack, headers=AUTH_HEADER)
    try:
        started = _recv_json(ws)
        assert started == {"msg_type": "started", "mode": "mock"}
    finally:
        ws.close()

    query = requests.get(stack["mock_http"] + "/__mock/last_query", timeout=2).json()["query"]
    pairs = parse_qsl(query, keep_blank_values=True, strict_parsing=True)
    assert [k for k, _ in pairs] == [
        "accessKeyId", "appId", "audio_encode", "lang", "samplerate", "utc", "signature",
    ]
    values = dict(pairs)
    assert values["accessKeyId"] == XF_API_KEY
    assert values["appId"] == XF_APP_ID
    assert values["audio_encode"] == "pcm_s16le"
    assert values["lang"] == "autodialect"
    assert values["samplerate"] == "16000"
    assert re.fullmatch(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\+0000", values["utc"])
    utc_dt = datetime.strptime(values["utc"], "%Y-%m-%dT%H:%M:%S%z")
    assert abs((utc_dt - datetime.now(timezone.utc)).total_seconds()) < 300

    # 独立复算签名：用实际发出的原始 query（除 signature 外）做 HMAC-SHA1，再比对
    raw_parts = query.split("&")
    assert len(raw_parts) == 7
    base = "&".join(raw_parts[:-1])
    expected_sig = base64.b64encode(
        hmac.new(XF_API_SECRET.encode("utf-8"), base.encode("ascii"), hashlib.sha1).digest()
    ).decode("ascii")
    assert raw_parts[-1] == "signature=" + quote(expected_sig, safe="-_.~")
    _wait_mock_active(stack, 0)


def test_ws_bidirectional_text_binary_and_cleanup_on_both_close_paths(stack):
    # 1) 正常会话：二进制 PCM、文本 JSON 透传；上游发最终结果后关闭 → 客户端收到完整帧与关闭
    ws = _ws_connect(stack, headers=AUTH_HEADER)
    assert _recv_json(ws)["msg_type"] == "started"

    pcm = b"\x00\x01\x02\xff\x7f\x80"
    ws.send_binary(pcm)
    ws.settimeout(5)
    assert ws.recv() == pcm

    text = "你好，CC Flash"
    ws.send(text)
    echo = _recv_json(ws)
    assert echo == {"msg_type": "echo_text", "text": text}

    ws.send(json.dumps({"end": True}))
    final = _recv_json(ws)
    assert final["msg_type"] == "result"
    assert final["data"]["ls"] is True

    # 上游关闭后代理关闭客户端：recv 返回空关闭帧（或直接抛连接已关闭）
    ws.settimeout(5)
    try:
        tail = ws.recv()
        assert tail in ("", b"")
    except websocket.WebSocketConnectionClosedException:
        pass
    ws.close()
    _wait_mock_active(stack, 0)

    # 2) 客户端主动断开（未发 end）：代理必须关闭上游，mock 的 active 回到 0
    ws2 = _ws_connect(stack, headers=AUTH_HEADER)
    assert _recv_json(ws2)["msg_type"] == "started"
    _wait_mock_active(stack, 1)
    ws2.close()
    _wait_mock_active(stack, 0)


def test_ws_upstream_auth_failure_is_reported_as_xf_auth_frame(stack):
    try:
        _mock_config(stack, reject="1")
        ws = _ws_connect(stack, headers=AUTH_HEADER)
        try:
            err = _recv_json(ws, timeout=5)
            assert err["type"] == "error"
            assert err["code"] == "xf_auth"
            assert "讯飞鉴权失败" in err["message"]
        finally:
            ws.close()
    finally:
        _mock_config(stack, reject="0")
    _wait_mock_active(stack, 0)


def test_ws_session_limit_returns_too_many_sessions_and_recovers(stack):
    _wait_mock_active(stack, 0)
    before_total = _mock_config(stack)["total"]
    ws1 = _ws_connect(stack, headers=AUTH_HEADER)
    ws2 = _ws_connect(stack, headers=AUTH_HEADER)
    try:
        assert _recv_json(ws1)["msg_type"] == "started"
        assert _recv_json(ws2)["msg_type"] == "started"
        _wait_mock_active(stack, 2)

        ws3 = _ws_connect(stack, headers=AUTH_HEADER)
        try:
            err = _recv_json(ws3, timeout=5)
            assert err["type"] == "error"
            assert err["code"] == "too_many_sessions"
            assert "上限" in err["message"]
        finally:
            ws3.close()
        # 被拒会话不得到达上游
        assert _mock_config(stack)["total"] == before_total + 2

        ws1.close()
        _wait_mock_active(stack, 1)

        # 释放一个名额后可重新建立
        ws4 = _ws_connect(stack, headers=AUTH_HEADER)
        try:
            assert _recv_json(ws4)["msg_type"] == "started"
            _wait_mock_active(stack, 2)
        finally:
            ws4.close()
    finally:
        for ws in (ws1, ws2):
            try:
                ws.close()
            except Exception:
                pass
    _wait_mock_active(stack, 0)


# ---------------------------------------------------------------------------
# 上游心跳：原始 WebSocket 帧级验证 Ping 自动回 Pong
# ---------------------------------------------------------------------------

def _recv_exact(conn: socket.socket, n: int) -> bytes:
    buf = b""
    while len(buf) < n:
        chunk = conn.recv(n - len(buf))
        if not chunk:
            raise ConnectionError("socket closed")
        buf += chunk
    return buf


def _raw_ws_ping_server(port_holder: dict, result: dict) -> None:
    server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    server.bind(("127.0.0.1", 0))
    server.listen(1)
    server.settimeout(5)
    port_holder["port"] = server.getsockname()[1]
    port_holder["ready"].set()
    try:
        conn, _ = server.accept()
        conn.settimeout(5)
        with conn:
            request = b""
            while b"\r\n\r\n" not in request:
                chunk = conn.recv(4096)
                if not chunk:
                    raise ConnectionError("client closed during handshake")
                request += chunk
            head = request.split(b"\r\n\r\n", 1)[0].decode("latin-1")
            result["request_headers"] = head
            match = re.search(r"(?im)^Sec-WebSocket-Key:\s*(.+?)\s*$", head)
            assert match, head
            accept = base64.b64encode(
                hashlib.sha1(
                    (match.group(1) + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode("ascii")
                ).digest()
            ).decode("ascii")
            conn.sendall(
                (
                    "HTTP/1.1 101 Switching Protocols\r\n"
                    "Upgrade: websocket\r\n"
                    "Connection: Upgrade\r\n"
                    f"Sec-WebSocket-Accept: {accept}\r\n\r\n"
                ).encode("ascii")
            )
            # 稍等客户端完成握手读取，避免 Ping 与 101 响应粘包被 websocket-client 的握手读取丢弃
            time.sleep(0.15)
            # 服务端 -> 客户端 Ping（不掩码）：FIN=1 opcode=9，长度 2，payload "hb"
            conn.sendall(b"\x89\x02hb")
            # 读取客户端 Pong：FIN=1 opcode=10，客户端帧必须掩码
            header = _recv_exact(conn, 2)
            result["pong_opcode"] = header[0] & 0x0F
            masked = bool(header[1] & 0x80)
            length = header[1] & 0x7F
            assert length == 2, header
            mask = _recv_exact(conn, 4) if masked else b"\x00\x00\x00\x00"
            payload = bytes(b ^ mask[i % 4] for i, b in enumerate(_recv_exact(conn, length)))
            result["pong_masked"] = masked
            result["pong_payload"] = payload
            # 回 Close(1000)，让客户端 recv 循环正常收尾
            conn.sendall(b"\x88\x02\x03\xe8")
            # 给客户端一点时间回 Close 帧后直接关闭
            try:
                conn.settimeout(0.5)
                conn.recv(64)
            except OSError:
                pass
    finally:
        server.close()


def test_upstream_ping_is_answered_with_pong_and_no_origin_header():
    port_holder = {"ready": threading.Event()}
    result = {}
    thread = threading.Thread(target=_raw_ws_ping_server, args=(port_holder, result), daemon=True)
    thread.start()
    assert port_holder["ready"].wait(3)
    port = port_holder["port"]

    upstream = _connect_xfyun(
        f"ws://127.0.0.1:{port}/ast/communicate/v1?signature=dummy",
        connect_timeout=3,
        poll_interval=0.1,
    )
    try:
        saw_close = False
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            try:
                opcode, _frame = upstream.recv_data_frame(control_frame=True)
            except websocket.WebSocketTimeoutException:
                continue
            if opcode == websocket.ABNF.OPCODE_CLOSE:
                saw_close = True
                break
        assert saw_close is True
    finally:
        try:
            upstream.close()
        except Exception:
            pass
    thread.join(timeout=5)

    assert result["pong_opcode"] == websocket.ABNF.OPCODE_PONG
    assert result["pong_masked"] is True
    assert result["pong_payload"] == b"hb"
    headers = result["request_headers"].lower()
    assert "\r\norigin:" not in "\r\n" + headers
    assert "\r\nauthorization:" not in "\r\n" + headers
    assert "sec-websocket-key:" in headers
