# 本机 API · API Reference

> CC Flash 的本机服务默认监听 `0.0.0.0:1688`（被占用时顺延）。API 主要供自带 Web 前端、桌面/移动壳与局域网设备使用；**不是稳定的公网 API**，版本之间可能调整。完整实现见 [server/](../src-tauri/src/server/)。

## 1. 基础

- Base URL：`http://<设备IP>:<端口>`，默认 `http://127.0.0.1:1688`。
- 协议：HTTP/1.1 + WebSocket；局域网明文。上传/下载为流式。
- 访问令牌（可选）：HTTP 请求带 `X-Access-Pin: <PIN>`；WebSocket 握手因浏览器不能自定义头，带 `?pin=<PIN>`。本机回环/本机网卡地址在桌面端默认豁免；移动端启用令牌后 loopback 也校验。
- 跨源：只允许同源/受信任局域网来源；控制接口仅回环。浏览器跨源读取/删除/开票会被拒绝。
- 错误格式：HTTP 状态码 + 纯文本/JSON 错误消息；常见 `400/401/403/404/409/411/412/413/416/428/429/500/503`。
- 响应压缩：客户端带 `Accept-Encoding: gzip` 时，JSON/HTML/CSS/JS 文本响应会 gzip（`Content-Encoding: gzip` + chunked）；**下载与内联预览响应不压缩**（带 `Content-Disposition`，流式文件体，压缩会破坏客户端下载）。
- 429 自动附 `Retry-After: 5`，客户端应据此退避。

## 2. 端点

| 方法 | 路径 | 作用 | 备注 |
| --- | --- | --- | --- |
| GET | `/api/info` | 服务信息/端口/配置/运行状态 | 前端首屏 |
| GET | `/api/files` | 共享文件列表（一次性返回；分页在前端本地完成）；>5000 条时 `truncated` 标记为 true | `shareRun` 仅对应当前服务实例的共享目录 |
| POST | `/api/upload` | 整文件上传 | `X-Filename`（URI 编码）、`X-File-Size`/Content-Length；`X-Upload-Id`、`X-Sender-Id`、`X-Nickname` 可选；成功回执包含实际接收的 `shareRun` |
| GET | `/api/upload_progress` | 上传进度 | 轮询/恢复 |
| GET | `/api/upload_status?id=…` | 上传状态 | 仅 `done:true, publicationVerified:true` 确认原始文件仍在原共享目录；回执 `shareRun` 为发布文件时的会话。`done:false` 表示没有当前记录；`unconfirmed:true` 则省略 `done`，表示仍在处理或无法核实。 |
| POST | `/api/upload_cancel` | 清理旧版断点 | 只删除 v1.1.5–1.1.7 遗留的 `.ccpart/.meta`；整文件直传的在途取消由客户端 abort 完成，服务端无"在途取消"分支 |
| GET / HEAD | `/api/download/*name` | 下载 | 支持 `Range`/`If-Range`/ETag；可执行文件不下发内联预览；浏览器原生导航可用 `?shareRun=…` 代替 `X-CC-Share-Run` |
| DELETE | `/api/delete-bound/*name` | 删除共享文件 | `X-CC-Share-Run` 必须匹配列表的 `shareRun`，否则返回 412；不要回退到旧版删除路径。 |
| GET | `/api/chat` | 聊天消息 | 轮询兜底 |
| POST | `/api/chat` | 发送消息 | `{nickname,message,clientId?,quote?}`；200k 字符上限；`clientId` 幂等 |
| DELETE | `/api/chat/:id` | 删除消息 | 级联清引用 |
| GET | `/api/clipboard` | 读取共享剪贴板 | 可选功能 |
| POST | `/api/clipboard` | 写入共享剪贴板 | `{text,from?}`；2 万字上限 |
| DELETE | `/api/clipboard` | 清空共享剪贴板 | — |
| POST | `/api/share-ticket` | 生成一次性分享链接 | `{name}`；10 分钟、绑定大小/ETag、下载即焚 |
| POST | `/api/media-session` | 预览媒体短时令牌 | 绑定来源；缩略图/预览 |
| GET | `/api/voice/status` | 语音输入配置状态（`configured`） | 本地凭证（`XFYUN_*` 或 `~/.ccflash-cloud.json` 等，热读取）或云端代理（`CCFLASH_RELAY_URL`/`CCFLASH_RELAY_HOST_TOKEN`）任一可用即 `true` |
| GET | `/api/voice/iat` | 语音输入 WebSocket（讯飞实时转写代理） | 16k PCM 二进制直传；未配置回 `not_configured`；并发闸限 2、单来源槽位、64KiB 帧限幅 |
| GET | `/share` | 桌面共享 viewer 页（`share-desktop` feature 门控） | 单内联脚本页面，随分享/连接码进入 |
| POST | `/api/share/v5/claim` | 桌面共享会话认领（票据换会话） | ticket 一次性 → claim → resume cookie → WS hello 链 |
| GET | `/ws/share` | 桌面共享 WebSocket 信令 | 与 `/ws` 分开计数；`PeerSlotKind::Ws` 统一 /64 聚合限流 |
| POST | `/api/hello` | 设备自我介绍 | `{nickname?}`；局域网发现辅助 |
| GET | `/api/devices` | 周边设备列表（每条含 `reachable` 回拨结果；响应另带 `discovery` 状态与 `log` 最近 50 条发现日志） | 仅桌面/移动壳发现 |
| GET | `/api/receiver-check` | 接收端探测 | 发现/直发前检查 |
| POST | `/api/discovery/probe` | 主动探测设备：`{ip}` 单播探测指定地址 / `{code:"251"}` 短代码探测本机各 /24 前缀 / `{scan:true}` 三连发+网段扫描。**来源限制**：`code` 与 `scan:true` 只接受本机（回环）来源——非回环 `code` 返回 403「短代码探测仅限本机」，非回环 `scan:true` 静默降级为普通探测；手动扫描 5s 最小间隔。手动刷新 `{scan:true}` 会触发一轮自动 /16 网段扫描；不存在用户 CIDR 配置或相关 HTTP 端点，非回环来源仍降级为普通探测 | 局域网（ip）/ 仅本机（code, scan） |
| GET/POST | `/api/control/favorites` | 手动地址簿：列表 / 新增或更新 `{ip, port?, nickname?}` | 仅本机 |
| POST | `/api/control/favorites/remove` | 移除地址簿条目 `{ip}` | 仅本机 |
| GET | `/ws` | WebSocket | 聊天/文件/设备事件；`?pin=` 可选 |
| GET | `/api/control/status` | 服务状态 | **仅回环** |
| POST | `/api/control/start` | 启动服务 | **仅回环/壳命令** |
| POST | `/api/control/stop` | 停止服务 | **仅回环/壳命令** |
| GET | `/api/control/logs` | 服务日志 | **仅回环** |
| POST | `/api/control/logs/clear` | 清空日志 | **仅回环** |
| GET | `/favicon.ico` | 站点图标 | 内嵌 PNG |
| GET | `/*` | 静态前端/PWA | CSP/安全头；fallback |

## 3. 上传示例

```bash
# 先编码文件名，再发送原始字节；没有分片/多部分
curl -X POST "http://127.0.0.1:1688/api/upload" \
  -H "X-Filename: $(python3 -c 'import urllib.parse;print(urllib.parse.quote("报告 v1.pdf"))')" \
  -H "X-File-Size: $(stat -f%z "报告 v1.pdf")" \
  -H "Content-Type: application/octet-stream" \
  --data-binary @"报告 v1.pdf"
```

成功返回 `{"ok":true,"name":"报告 v1.pdf","final":"报告 v1.pdf","size":...,"shareRun":"…"}`；同名自动顺延为 `报告 v1(1).pdf`。缺少 `X-File-Size`/`Content-Length` 返回 411；超出声明大小 413、接收不足声明大小 400；正在上传的标记存在时下载返回 409。

绑定到文件列表的上传、回执查询和下载应携带 `X-CC-Share-Run`（浏览器原生下载可改用 `shareRun` 查询参数）。服务实例不匹配时返回 412；这些端点仍兼容不带条件的旧客户端。删除仍然必须带匹配的请求头。

响应丢失时请用原 `X-Upload-Id` 查询回执，而不是换标识重传。已在处理或仍有回执的标识再次 POST 返回 409，不会再发布文件。`unconfirmed:true` 不是失败或成功；请稍后查询或在接收端检查文件。旧账本、文件变更、不支持可靠文件 ID 的磁盘都可能导致无法核实。回执会过期或被限量淘汰，且服务异常退出可能丢失尚未持久化的回执；`done:false` 不保证文件从未落盘。

**删除接口迁移**：从同一个接收端 `GET /api/files` 取得文件名和 `shareRun`。用户确认时保留该值，调用 `DELETE /api/delete-bound/<逐段 URL 编码的文件名>`，带 `X-CC-Share-Run: <shareRun>`。收到 412 时重新加载列表，让用户重新确认，不要用新标识自动重试。没有 `shareRun` 或端点不可用时请升级接收端；不要回退到 `/api/delete/*name`，旧版接收端可能忽略条件头。旧网页请刷新，旧客户端请升级。

## 4. 下载 / Range

```bash
curl -H "Range: bytes=0-1023" "http://127.0.0.1:1688/api/download/报告%20v1.pdf" -o part
```

- 206 + `Content-Range`；`If-Range` 匹配 ETag 才走 206；越界 416。
- 分享票据下载地址：`/api/download/<name>?ticket=<12hex>`（具体以 `/api/share-ticket` 返回为准）。

## 5. WebSocket

- 用于聊天/文件/设备在线状态实时推送；断线重连由前端负责，轮询兜底。
- 事件类型：`chat:new`、`chat:changed`、`clipboard:changed`、`devices:changed`、`devices:presence`（携带完整设备列表）、`files:changed`（`action:"uploaded"` 表示新上传）、`status:up` / `status:down`、`sync:needed`（服务端广播积压、需全量同步）、`hb`（15s 心跳）。字段可能随版本调整，客户端应忽略未知事件。
- 服务端对 WS 连接数（全局 64、单来源 8）、消息长度（64 KiB）有限制；详见 [SECURITY-MODEL.md](SECURITY-MODEL.md)。

## 5.5 语音识别（讯飞实时转写代理）

| 端点 | 方法 | 说明 |
|---|---|---|
| `/api/voice/status` | GET | 返回 `{"configured":bool}` —— 服务端是否已配置讯飞凭证 |
| `/api/voice/iat` | WebSocket | 语音转写代理：客户端上行二进制帧（16k/16bit/单声道 raw PCM），下行文本帧（JSON：ready/结果/end/error）；**仅限本机来源**（is_local_source），并发闸 2，帧上限 64KiB，30s 空闲回收 |
| `/api/ocr/baidu` | POST | 云端文字识别代理（百度通用文字识别）：body 为图片字节（jpeg/png/bmp，客户端缩至 1600px，原始上限 3MB），回 `{"text"}`；未配置凭证回 503；经 PIN/Origin 中间件与 body 闸约束 |

- 凭证只存服务端：统一配置 `~/.ccflash-cloud.json`（0600；`xfyun` 段 app_id/api_key/api_secret、`baidu_ocr` 段 api_key/secret_key）或环境变量 `XFYUN_*` / `BAIDU_OCR_API_KEY`,`BAIDU_OCR_SECRET_KEY`；旧独立凭证文件兼容。
- **本地凭据优先，云端代理回退**：本机无凭据且设置了 `CCFLASH_RELAY_URL`（基址）+ `CCFLASH_RELAY_HOST_TOKEN`（≥32 字符访问令牌）时，OCR/语音自动转发到自部署云端 Key 代理（`{base}/cloud/ocr`、`{base 推导 ws(s)}/cloud/iflytek`，Bearer 鉴权）；百度/讯飞 Key 只存云端代理，客户端只持有基址与令牌。`configured` 对本地或云端任一可用即为 `true`。详见 [cloud-proxy/README.md](../cloud-proxy/README.md)。
- 未配置时 `/api/voice/iat` 仍可升级，但首帧即回 `{"type":"error","code":"not_configured"}` 后关闭。
- 客户端协议：文本 `"stop"` = 结束；下行结果为讯飞大模型版原始结果帧（`msg_type:"result"`，文本在 `data.cn.st.rt[].ws[].cw[].w`），末尾 `{"type":"end","reason":"done"}` 表示正常说完。
- 未发送音频就停止时返回 `end/no_audio`；上游发送失败、超时或音频队列满时返回 `error/xf_send` 并结束，不返回 `end/done`。
- 用户停止后，客户端立即关闭麦克风，最多等待 8 秒接收剩余文字。收尾出错、意外断开或超时时提示识别未完成，已回填的文字仍保留。
- 错误形态（本地直连与云端代理一致）：云端代理握手 `401/403` → `xf_auth`（提示检查访问令牌）、`503` → 未就绪提示、`404` → 提示检查 `CCFLASH_RELAY_URL`；OCR 云端 `401/403` 一律映射为 503/502 返回给前端（不用 401，避免被当作配对失效清码），百度 `error_code` 17/19 仍为 429 配额提示。

## 6. 限制与约定

- 单条消息 200000 字符；聊天总字符 2,000,000；昵称 20 字符；上传深度 8 段；文件列表最多 5000 条。
- 聊天历史或消息 ID 高水位无法加载时，聊天 GET、POST 和 DELETE 返回 503，不改写原文件；存储修复后可在进程内重试，无需重启。
- 上传/下载/文件列表/WS 有全局与按来源并发配额；来源级配额满返回 429（WS 全局闸满为 503）。
- 控制接口仅本机；移动端控制走 Tauri 命令，不走 HTTP。
- CORS/CSP 与 Host 校验见 [SECURITY-MODEL.md](SECURITY-MODEL.md)；不要假设 API 可被任意网页调用。
- API 不承诺向后兼容；升级前请阅读 [CHANGELOG.md](../CHANGELOG.md)。
