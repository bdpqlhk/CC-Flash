# CC Flash 云端 Key 代理（Flask）

把百度 OCR 与讯飞语音转写的 API Key 集中放在腾讯云服务端：CC Flash 只持有一个访问令牌调用本服务的接口，
百度/讯飞的真实凭据只存在本服务的环境变量里，不进入 CC Flash 前端、安装包或本地配置。

接口协议兼容旧 relay 的 `/cloud/ocr` 与 `/cloud/iflytek`，原有 5 个上游凭据环境变量名也可直接复用。

> **当前状态**：服务端实现、测试与部署均已就绪；CC Flash 客户端已接入本服务作为**云端回退**（2026-12-18 落地）：
> 本机配置了百度/讯飞本地凭据时始终直连官方接口，仅在无本地凭据且设置了 `CCFLASH_RELAY_URL` +
> `CCFLASH_RELAY_HOST_TOKEN` 时，才把 OCR 图片与语音 WS 转发到这里。接入细节见文末「CC Flash 接入」。

## 目录

```
cloud-proxy/
├── app.py                      # Flask 应用（鉴权 / OCR / 讯飞 WS 代理）
├── gunicorn.conf.py            # 单 worker + gthread 多线程配置
├── requirements.txt            # 运行依赖
├── requirements-dev.txt        # 测试依赖（pytest）
├── .env.example                # 环境变量模板（不含真实凭据）
├── Dockerfile
├── docker-compose.yml          # 仅绑定宿主机回环 127.0.0.1:8787
├── deploy/
│   ├── nginx.conf.example      # Nginx TLS + WebSocket 反向代理
│   ├── Caddyfile.example       # Caddy 反向代理（自动 HTTPS/WS）
│   └── docker-compose.relay-network.yml  # 叠加文件：加入既有 external 网络（供另一 Compose 的 Caddy 反代）
└── tests/
    ├── test_app.py             # 单元测试（签名/鉴权/OCR/代理逻辑）
    └── test_ws_integration.py  # 真实 Gunicorn + Flask-Sock 集成测试（本地 mock 上游）
```

## 接口

所有 `/cloud/*` 接口都要求请求头：

```
Authorization: Bearer <CCFLASH_CLOUD_TOKEN 或旧名 CCFLASH_RELAY_HOST_TOKEN>
```

服务端令牌至少 32 字符；未配置或过短时受保护接口返回 `503`（fail closed）。

### `GET /healthz`（无需鉴权）

```json
{
  "status": "ok",
  "service": "ccflash-cloud-proxy",
  "auth_configured": true,
  "ocr_configured": true,
  "iflytek_configured": true
}
```

只返回配置是否就绪的布尔值，不返回任何密钥、令牌或长度。`status` 始终 `ok`（存活探针）。

### `POST /cloud/ocr`

- 请求体：图片原始字节（`Content-Type: image/jpeg` / `image/png` 等，与旧协议一致，不发 JSON/base64 包装）。
- 上限：默认 **8 MiB**（`CCFLASH_CLOUD_MAX_OCR_BYTES` 可调）。
- 成功响应：HTTP `200`，**逐字节透传百度通用文字识别（`general_basic`）原始 JSON**。例如：

```json
{"log_id":123,"words_result":[{"words":"第一行"},{"words":"第二行"}],"words_result_num":2}
```

- 百度 API 级错误（JSON 中含 `error_code`，如额度耗尽 `17`/`19`、图片格式错误等）也原样 HTTP `200` 透传，由调用方按
  `error_code` 处理；`110`/`111`（access_token 无效）会同时在服务端立即失效缓存，下一次请求自动重新换取。
- 服务端异常统一返回 `{"error":"..."}`：

| HTTP | 含义 |
| --- | --- |
| 400 | `图片为空` |
| 401 | 缺少/错误的 Bearer 令牌 |
| 413 | 图片超过服务端上限（错误 JSON 说明上限） |
| 500 | 未预期异常 |
| 502 | 百度认证/识别网络失败或响应不是合法 JSON（错误信息已脱敏，不含密钥） |
| 503 | 服务端访问令牌未配置/过短，或百度 OCR 凭据未配置 |

实现细节：`access_token` 在进程内缓存（提前 5 天刷新，单飞防并发惊群）；所有上游请求连接超时 10s、读取超时 30s；
百度凭据不放在查询串以外的地方，异常日志会剥离可能携带 `client_secret`/`access_token` 的 URL 查询串。

> 协议提示：本接口返回的是百度原始 JSON，不是本地 `/api/ocr/baidu` 的 `{"text":"..."}`。调用方需要按
> `words_result[].words` 自行拼接文本。百度接口本身通常限制 base64 后 ≤4 MB（原始约 3 MB），CC Flash 实际发送的
> 1600px JPEG 远低于此；默认 8 MiB 是为兼容旧 `/cloud/ocr` 约定。

### `WS /cloud/iflytek`（WebSocket）

握手请求带 `Authorization: Bearer <token>`（浏览器原生 `WebSocket` 不能自定义 header，需由 CC Flash 本地 Rust 侧或
其他非浏览器客户端发起；升级前校验失败会直接得到 HTTP `401`/`503`）。

- `401`：令牌缺失/错误；`503`：服务端令牌或讯飞三元组未配置；`426`：普通 GET 没有 `Upgrade: websocket`。
- 升级成功后：服务端用环境变量里的 `APP_ID/API_KEY/API_SECRET` 生成握手签名并连接
  `wss://office-api-ast-dx.iflyaisol.com/ast/communicate/v1`。签名实现逐行对齐
  `src-tauri/src/server/voice.rs::signed_rtasr_url`：固定参数 `accessKeyId/appId/audio_encode=pcm_s16le/lang=autodialect/samplerate=16000/utc=UTC时间`，
  按参数名 ASCII 升序、键值分别按 RFC3986 编码后 `&` 拼接，HMAC-SHA1 后 base64，再把 `signature` 追加到查询串末尾。
- 帧透传：
  - 客户端 → 讯飞：二进制帧（16 kHz / 16 bit 单声道小端 PCM）与文本帧（如结束帧 `{"end":true}`）原样转发。
  - 讯飞 → 客户端：文本帧（`msg_type` / `data.cn.st...` / `data.ls` 等）与二进制帧原样转发。
  - 讯飞 `Ping` 由服务端用 `Pong` 应答，不向客户端透传控制帧；讯飞 `Close`/读错误/流结束会结束会话并关闭客户端。
  - 不额外合成 `{"type":"end"}`：与旧 relay 一样保持原生讯飞协议，由 CC Flash 本地语音层在收到 `data.ls=true` 后收尾。
- 服务端自有的两类文本控制帧：
  - 连接上游失败：`{"type":"error","code":"xf_auth"|"xf_network","message":"..."}`，分别对应讯飞握手 `401/403` 与网络/超时失败（code 与 `voice.rs` 约定一致）。
  - 超过并发上限：`{"type":"error","code":"too_many_sessions","message":"语音识别连接数已达上限，请稍后再试"}` 后关闭。
- 会话约束：默认最多 **2** 路并发（`CCFLASH_CLOUD_MAX_VOICE_SESSIONS`，应对齐讯飞套餐并发额度）；客户端连续
  **30s** 无任何上行帧即关闭并释放上游（`CCFLASH_CLOUD_VOICE_IDLE_TIMEOUT`）；单条客户端消息上限 256 KiB；
  上游握手连接超时默认 10s（`CCFLASH_CLOUD_XFYUN_CONNECT_TIMEOUT`）。
- 客户端断开后服务端立即关闭上游连接并释放名额，不会留下空跑的讯飞计费会话。

## 环境变量

| 变量 | 必填 | 默认 | 说明 |
| --- | --- | --- | --- |
| `CCFLASH_CLOUD_TOKEN` | 是* | – | 访问本服务的 Bearer 令牌，**至少 32 字符**；建议 `openssl rand -hex 32`。不是百度/讯飞 Key |
| `CCFLASH_RELAY_HOST_TOKEN` | 是* | – | 旧 relay 的令牌变量；未设置 `CCFLASH_CLOUD_TOKEN` 时自动使用它（新名优先） |
| `CCFLASH_XFYUN_APP_ID` | 语音必填 | – | 讯飞应用 APPID |
| `CCFLASH_XFYUN_API_KEY` | 语音必填 | – | 讯飞 APIKey（握手参数 `accessKeyId`） |
| `CCFLASH_XFYUN_API_SECRET` | 语音必填 | – | 讯飞 APISecret（HMAC-SHA1 密钥） |
| `CCFLASH_BAIDU_API_KEY` | OCR 必填 | – | 百度智能云应用 API Key |
| `CCFLASH_BAIDU_SECRET_KEY` | OCR 必填 | – | 百度智能云应用 Secret Key |
| `CCFLASH_CLOUD_MAX_OCR_BYTES` | 否 | `8388608` | OCR 请求体上限（字节，8 MiB） |
| `CCFLASH_CLOUD_XFYUN_CONNECT_TIMEOUT` | 否 | `10` | 连接讯飞握手超时（秒） |
| `CCFLASH_CLOUD_VOICE_IDLE_TIMEOUT` | 否 | `30` | 语音会话无客户端活动超时（秒） |
| `CCFLASH_CLOUD_MAX_VOICE_SESSIONS` | 否 | `2` | 同时语音会话数上限（与讯飞并发额度匹配） |
| `GUNICORN_THREADS` | 否 | `16` | Gunicorn 工作线程数（至少 2；每个语音 WS 会话长期占 1 个） |
| `CLOUD_PROXY_PORT` | 否 | `8787` | 仅 docker-compose 使用：宿主机回环映射端口 |

\* `CCFLASH_CLOUD_TOKEN` 与 `CCFLASH_RELAY_HOST_TOKEN` 至少配置一个。凭据留空时对应接口返回 `503`（健康检查显示 false），
不会以降级方式放行。

**Gunicorn 必须保持单 worker（`gunicorn.conf.py` 已固定 `workers = 1`）**：百度 token 缓存和语音并发计数都在进程内，
多 worker 会各自持有一份，无法共享。需要更高并发时先调 `GUNICORN_THREADS`。

**Gunicorn 版本固定为 `25.3.0`**（见 `requirements.txt`）：在真实 HTTP + WebSocket 并发集成测试中，`26.2.0` / `27.0.1`
的 gthread 出现连接计数 `nr_conns` 异常递减并偶发卡住普通 HTTP 请求，因此没有采用最新版。升级 Gunicorn 前请连续多轮运行
`tests/test_ws_integration.py`（或整个 `pytest -q`）确认不再复现。

## 本地运行与测试

```bash
cd cloud-proxy
python3 -m venv .venv && . .venv/bin/activate
pip install -r requirements-dev.txt

# 全部测试不访问外网：61 项，含真实 Gunicorn+Flask-Sock 与本地 mock 讯飞上游
pytest -q

# 本地调试（.env 只被 Docker Compose 自动加载；直接跑 gunicorn 需手动 export）
set -a; . ./.env; set +a
gunicorn --config gunicorn.conf.py app:app
```

测试覆盖：讯飞签名 Rust 对照向量与特殊字符编码、UTC 格式；Bearer 鉴权/令牌优先级/配置缺失 fail closed；OCR
原始字节与原始 JSON 逐字节透传、8 MiB/自定义上限（含 chunked 无 Content-Length）、token 缓存/单飞/
`110`/`111` 失效、错误脱敏；WS 双向文本/二进制透传、上游 Ping 自动回 Pong（原始帧级验证）、上游 401 →
`xf_auth`、关闭/异常/空闲/客户端断开清理、并发上限 `too_many_sessions`。

## 腾讯云部署（Docker Compose 推荐）

以下适用于腾讯云 CVM / 轻量应用服务器（Ubuntu 22.04+ 或同级别系统）。先确认已安装 Docker 与 Compose v2
（`docker compose version` 可用；未安装按腾讯云/ Docker 官方文档安装）。

### 1. 上传服务目录

在本地仓库执行（替换服务器地址与路径）：

```bash
rsync -av --exclude '.venv' --exclude '__pycache__' --exclude '.pytest_cache' \
  cloud-proxy/ ubuntu@<服务器公网IP>:/opt/ccflash-cloud-proxy/
```

### 2. 配置环境变量（只存在服务器）

```bash
ssh ubuntu@<服务器公网IP>
cd /opt/ccflash-cloud-proxy
cp .env.example .env
chmod 600 .env
openssl rand -hex 32        # 输出填到 CCFLASH_CLOUD_TOKEN
vim .env
```

- 不想生成新令牌：把旧 relay `.env` 中的 `CCFLASH_RELAY_HOST_TOKEN` 与 5 个上游 Key 变量原样搬到本 `.env` 即可，
  代码会自动识别旧令牌变量名。两者同时存在时 `CCFLASH_CLOUD_TOKEN` 生效。
- `.env` 已被 `.gitignore` 与 `.dockerignore` 忽略，不会进入仓库或镜像；不要把真实 Key 写进 `.env.example` 或任何文档。
- 旧的 `CCFLASH_*` Key 之前若还留在旧 relay 的 `.env` 里，确认旧 relay 不再需要后请从那边移除并重建旧容器，避免凭据多处分叉。

### 3. 启动并自检

```bash
docker compose up -d --build
docker compose ps
docker compose logs --tail=100 cloud-proxy

# 只在服务器本机回环验证，不经过公网
curl -sS http://127.0.0.1:8787/healthz
# 期望三个 configured 字段均为 true
```

Compose 只把容器 `8000` 映射到 `127.0.0.1:8787`，**公网安全组/防火墙不要放行 8787 或 8000**。
修改 `.env` 后必须重建容器使 env_file 生效：`docker compose up -d --force-recreate`（`restart` 不会重读 `.env`）。

### 4. 域名 + HTTPS 反向代理

公网只暴露 TLS 入口（`443`，`80` 用于跳转/证书续期）：

- **Nginx**（宿主机）：复制 `deploy/nginx.conf.example` 到 `/etc/nginx/conf.d/cloud-proxy.conf`，替换
  `cloud.example.com` 与证书路径 `/etc/nginx/ssl/cloud.example.com.{crt,key}`（腾讯云 SSL 证书的 Nginx 版或
  certbot 生成的证书），然后：

  ```bash
  sudo nginx -t && sudo systemctl reload nginx
  ```

  示例已配置 `client_max_body_size 9m`、WebSocket `Upgrade/Connection` 头、`proxy_read_timeout 3600s` 与
  `proxy_buffering off`，并保留 `Authorization` 头（Nginx 默认透传）。

- **Caddy**（宿主机）：参考 `deploy/Caddyfile.example`，一行 `reverse_proxy 127.0.0.1:8787` 即可，Caddy 自动处理
  HTTPS 证书与 WebSocket 升级。若 Caddy 是另一个 Compose 容器，`127.0.0.1` 不再指向宿主机，需让两个容器处于同一
  Docker 网络并使用 `reverse_proxy cloud-proxy:8000`。

- **复用现有 Caddy Compose 项目（最小改动）**：不要修改原项目的 `docker-compose.yml`，也不要重建原项目（避免
  误丢 `caddy-data`/`caddy-config` 等命名卷）。先用 `docker network ls` 确认 Caddy 所在网络名，按需修改
  `deploy/docker-compose.relay-network.yml` 里的 `relay_ccflash` 后叠加启动：

  ```bash
  docker compose -f docker-compose.yml -f deploy/docker-compose.relay-network.yml up -d --build
  ```

  原 Caddyfile 只在现有站点块内追加两个入口，其余 `/components/*`、relay 路由与证书配置保持不动，备份后校验并热重载
  （`caddy reload` 不重建容器、不断开已有连接）：

  ```caddyfile
  handle /cloud/ocr {
      reverse_proxy cloud-proxy:8000
  }
  handle /cloud/iflytek {
      reverse_proxy cloud-proxy:8000
  }
  ```

  Caddy 的 `reverse_proxy` 会自动升级 WebSocket 并透传 `Authorization`。若 Caddyfile 是单文件 bind mount，请**原地写入**
  宿主机文件（避免 `mv`/`sed -i` 换 inode 后容器仍读到旧内容），再
  `docker exec <caddy容器> caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile` 与
  `docker exec <caddy容器> caddy reload --config /etc/caddy/Caddyfile --adapter caddyfile`。

- **腾讯云防火墙/安全组**：仅放行 TCP `80`/`443`（SSH 按需限制来源）。如果使用中国大陆地域的域名，需完成 ICP 备案；
  未备案可先用已有备案域名或改用香港等地域。使用 CLB/负载均衡时健康检查配 `GET /healthz` 期望 `200`。
- **还没域名时**：不要把明文 8787 暴露公网（Bearer 令牌会被窃听）；可以临时用 SSH 隧道从本机访问：
  `ssh -L 8787:127.0.0.1:8787 ubuntu@<服务器IP>`，然后本机请求 `http://127.0.0.1:8787`。

### 5. 线上验证

```bash
# 健康检查
curl -sS https://cloud.example.com/healthz

# 百度 OCR（把 sample.jpg 换成真实图片；令牌放环境变量避免进 shell 历史）
read -rs CCFLASH_CLOUD_TOKEN && export CCFLASH_CLOUD_TOKEN
curl -sS -X POST "https://cloud.example.com/cloud/ocr" \
  -H "Authorization: Bearer $CCFLASH_CLOUD_TOKEN" \
  -H "Content-Type: image/jpeg" \
  --data-binary @sample.jpg
# 期望看到百度原始 JSON：{"log_id":...,"words_result":[...],...}
# 提取文本示例：... | python3 -c 'import sys,json; d=json.load(sys.stdin); print("\n".join(x["words"] for x in d.get("words_result",[])))'

# 鉴权回归：去掉 Authorization 应返回 401
curl -sS -o /dev/null -w '%{http_code}\n' -X POST "https://cloud.example.com/cloud/ocr" --data-binary @sample.jpg
```

讯飞语音需用真实原生帧联调（二进制 PCM + `{"end":true}`），最直接的方式是让 CC Flash 云端分支连上后实测；
本仓库的 `tests/test_ws_integration.py` 已在本地用真实 Gunicorn + Flask-Sock 验证升级、鉴权、签名 query、
双向帧、Ping/Pong、并发上限与断开清理。

## 运维与安全

- **绝不明文公网暴露**：令牌与语音数据都在连接里，必须由 Nginx/Caddy 终止 TLS；8787/8000 只绑定回环。
- **最小泄漏面**：`healthz` 不返回密钥；日志不打印 `Authorization`、上游 Key、`access_token` 或带签名的握手 URL，
  上游异常字符串会剥离 `?` 后的查询串并对 `client_secret` 做替换。即便如此，也不要把 `CCFLASH_*` 环境变量贴进工单/日志。
- **轮换**：换令牌/Key 时更新 `.env` 后 `docker compose up -d --force-recreate`，再更新 CC Flash 侧配置；令牌或 Key
  疑似泄漏时立即在百度/讯飞控制台重置对应 Key。
- **额度保护**：持有访问令牌即可消耗百度/讯飞额度，令牌只分发给自己的 CC Flash 客户端；免费 OCR 额度有限，
  可在 Nginx 上按 IP 追加 `limit_req` 限流；语音并发上限按讯飞套餐设置，避免触发风控/并发占满。
- **资源**：每个语音会话占 1 个 Gunicorn 线程 + 1 个上游读线程；OCR 请求会按图片大小占用内存（最大 8 MiB 原图
  经 base64 后约 11 MiB），按机器内存调整 `GUNICORN_THREADS`。liveness 用 `/healthz`；容器已配置 healthcheck。
- **单实例限制**：当前 token 缓存/会话计数为进程内单 worker 设计。若未来要多实例水平扩展，需用共享存储同步 token 缓存
  或接受每实例各自刷新，并把语音并发限制前移到入口层（本服务不依赖会话粘滞，单次 WS 天然粘在一个 worker/实例）。

## CC Flash 接入（客户端已落地）

客户端（Rust）云端分支已实现，语义为「本地凭据始终优先，云端只是本机无凭据时的显式配置路径」：

- **客户端配置**（只配服务基址 + 访问令牌，绝不配置百度/讯飞 Key）：
  - `CCFLASH_RELAY_URL`：服务基址，http/https，可带路径前缀（如 `https://cloud.example.com/ccflash`），拒绝 userinfo/查询参数/片段；
  - `CCFLASH_RELAY_HOST_TOKEN`：访问令牌，≥32 字符且不含空白/控制字符，与服务端 `CCFLASH_CLOUD_TOKEN` 同值。
  - 任一变量缺失或非法即视为「云端未配置」，不会出现半配置状态；注意桌面 App 从 Finder/Dock 启动不继承 shell
    环境变量，需在启动环境注入（macOS `launchctl setenv` 或终端启动、Windows 用户级环境变量后重启）。
- **目标选择**（`src-tauri/src/server/cloud_proxy.rs` 新增；`voice.rs`/`baidu_ocr.rs` 消费）：
  本地凭据（环境变量 → `~/.ccflash-cloud.json` → 旧独立文件）任一存在即直连官方接口；无本地凭据才走云端代理。
  `/api/voice/status` 的 `configured` 对本地或云端任一可用即为 `true`。
- **OCR**（`baidu_ocr.rs`）：`POST {base}/cloud/ocr` 原始图片字节 + Bearer；按 `words_result[].words` 拼文本；
  `error_code` `17/19` → 429 配额文案，其余 → 502 `百度 OCR: <error_msg>`；云端 `401/403` → 503 提示检查访问令牌
  （不用 401，避免浏览器 apiFetch 误清配对码）；云端 `503` → 503 未就绪（附服务端 error 原文）。
- **语音**（`voice.rs`）：连接 `{base 推导的 ws(s)}/cloud/iflytek`，握手带 `Authorization: Bearer <token>`，之后与
  直连讯飞完全相同的原生帧协议。握手失败归类：`401/403` → `xf_auth`（检查访问令牌）、`503` → 未就绪提示、
  `404` → 提示检查 `CCFLASH_RELAY_URL`、其余/超时（30s） → `xf_network`；超过并发时收到服务端
  `too_many_sessions` 错误帧并透传给前端。
- **测试**：
  - 单测随 `cargo test` 运行：基址/令牌校验、HTTP/WS URL 推导（含路径前缀与 ws(s) 转换）、本地优先选择、
    OCR 云响应各状态码映射、语音连接失败归类，以及用本地 TCP 假服务验证「Bearer 头 + 路径前缀」真实握手。
  - 真实端到端冒烟（默认 `#[ignore]`，需真实基址/令牌，不打印令牌）：

    ```bash
    CCFLASH_RELAY_URL=https://cloud.example.com CCFLASH_RELAY_HOST_TOKEN=... \
    CCFLASH_E2E_OCR_IMAGE=/path/to/text.jpg CCFLASH_E2E_OCR_EXPECT='期望文本' \
      cargo test --lib cloud_ocr_live -- --ignored --nocapture

    CCFLASH_RELAY_URL=https://cloud.example.com CCFLASH_RELAY_HOST_TOKEN=... \
    CCFLASH_E2E_VOICE_WAV=/path/to/16k-mono-pcm.wav CCFLASH_E2E_VOICE_EXPECT='期望文本' \
      cargo test --lib cloud_voice_live -- --ignored --nocapture
    ```

