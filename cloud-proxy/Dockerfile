FROM python:3.13-slim

ENV PYTHONDONTWRITEBYTECODE=1 \
    PYTHONUNBUFFERED=1 \
    PIP_NO_CACHE_DIR=1 \
    PIP_DISABLE_PIP_VERSION_CHECK=1

WORKDIR /app

# 先装依赖再拷源码，代码改动不会让依赖层缓存失效
COPY requirements.txt ./
RUN pip install --no-cache-dir -r requirements.txt

# 只拷运行所需文件；.env 绝不进入镜像（由 compose env_file 注入）
COPY app.py gunicorn.conf.py ./

RUN groupadd --system app && useradd --system --gid app --create-home --home-dir /home/app app

USER app
EXPOSE 8000

HEALTHCHECK --interval=30s --timeout=3s --start-period=10s --retries=3 \
  CMD ["python", "-c", "import urllib.request; urllib.request.urlopen('http://127.0.0.1:8000/healthz', timeout=2)"]

CMD ["gunicorn", "--config", "gunicorn.conf.py", "app:app"]
