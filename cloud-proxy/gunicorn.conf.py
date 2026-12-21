"""Gunicorn 配置：单 worker + gthread 多线程。

必须保持 workers = 1：
  - 百度 access_token 缓存与语音会话并发计数都在进程内；
  - 多 worker 会各自持有一份缓存/闸门，无法共享；
  - gthread 线程模型支持 Flask-Sock 长连接，每个 WebSocket 会话占一个线程。
线程数可通过 GUNICORN_THREADS 调整（默认 16，含 OCR 请求与并发 WS 会话）。
"""

import os


def _positive_int(name: str, default: int, minimum: int = 1) -> int:
    raw = os.environ.get(name, "").strip()
    try:
        value = int(raw)
    except ValueError:
        return default
    return value if value >= minimum else default


bind = os.environ.get("GUNICORN_BIND", "0.0.0.0:8000")
workers = 1
worker_class = "gthread"
threads = _positive_int("GUNICORN_THREADS", 16, minimum=2)
# 至少 2 个线程：否则一个语音 WS 会话就会占满全部线程，/healthz 与其他请求被饿死
timeout = 60
graceful_timeout = 20
keepalive = 5
control_socket_disable = True  # 不需要 gunicorn.ctl 控制套接字

accesslog = "-"
errorlog = "-"
loglevel = os.environ.get("GUNICORN_LOG_LEVEL", "info")
proc_name = "ccflash-cloud-proxy"
