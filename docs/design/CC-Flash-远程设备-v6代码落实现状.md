# CC Flash 远程设备 V6 代码落实现状

更新时间：2026-12-14

## 本阶段结论

V6.0 已完成“自部署公网信令中继 + TURN 媒体中转”的基础落地。宿主仍通过本机 `ShareSupervisor` 管理观看、控制、租约、epoch、安全码、锁屏暂停和本地停止；公网中继只负责 claim 转发与文字帧透明桥接。

V6.1 已落地持久设备 ID、固定定位码、系统密钥库、可信设备库、一次性配对、relay 在线设备目录和按 6 位定位码发起公网配对。

V6.2 已落地可信设备主动发起连接：可信控制设备请求会重新校验签名、可信库和权限级别后自动接通；普通观看请求仍进入宿主待批准列表。对端验证宿主签名和中继来源后自动打开远程页面。普通临时会话在创建时选择允许控制后，只需批准观看一次即可直接控制。

V6.4 已将产品入口收敛为 AirHand 式“固定连接码直接控制”：控制端输入对方显示的 6 位连接码后，CC Flash 先验证 relay 返回的宿主签名，再发送 `control-code` 授权请求；宿主不再进入待批准列表，而是校验连接码、设备签名和请求来源后自动创建控制会话。控制端验证宿主回执后，不再调用系统浏览器，而是在 CC Flash 内部原生 WebView 窗口打开远程桌面。首次连接成功后双方自动保存设备，之后从“我的设备”一键控制。旧的浏览器邀请、二维码、只读和逐次审批 UI 已移除。

AirHand（MIT，参考提交 `7a627b0`）主要借鉴其固定 6 位控制码、设备持久化、免宿主逐次确认和单一连接入口。CC Flash 没有引入 AirHand 的 QUIC/Noise/媒体运行时，继续使用现有 Ed25519 设备身份、WebRTC、TURN 和 worker 隔离，避免替换整个媒体栈。连接码现在是控制钥匙：只应告诉信任的人，并部署在用户自己控制的中继上。

连接码状态查询已经与私钥解耦：`share_identity_status_cmd` 只读取 `remote-device-identity-v1.json` 并立即返回固定码，不再等待 Keychain。macOS/Linux 的 32 字节签名私钥按 AirHand 的文件持久化方式保存为 `remote-device-secret-v1`（0600），旧 Keychain 凭据只作为一次性迁移来源；Windows 继续使用 Credential Manager。这样钥匙串授权弹窗或读取延迟不会再把首页卡在“读取中”。

控制权限不再受本地代码签名状态限制。连接码和设备签名验证通过后，会话直接进入最高控制权限；不再经过 pending、二次批准或“未签名只读”降级。系统层面的 macOS 屏幕录制/辅助功能权限、Windows 输入注入限制仍必须满足。

公网中继配置新增持久化文件 `share-relay-config.json`（0600），与 `CCFLASH_RELAY_*` / `CCFLASH_TURN_*` 环境变量读取同一套配置；环境变量优先，文件用于从 Finder/DMG 正常启动时生效。relay bridge、设备 presence 和 TURN 凭证统一读取该配置，不再出现服务端已部署但桌面端仍显示“未配置”的割裂状态。

中继设置页已按参考图落地为可编辑配置入口：支持 STUN/TURN 列表、添加/删除、刷新、恢复默认，以及公网中继地址、公网入口、Host Token、TURN Secret 和 TURN TTL。配置保存采用 0600 原子写；设置页刷新会重新读取磁盘，环境变量仍优先。正式包与 debug 包分别使用 `com.ccflash.app` / `com.ccflash.app.debug` 数据目录下的两份配置。

## V6.1 设备身份与固定码配对（已落地）

已落地：

- 新增 `share-device-id` feature，并纳入 `share-v6`；默认轻量构建仍不加载系统密钥库依赖。
- 使用 Ed25519 设备密钥。32 字节私钥只写入系统安全存储：
  - macOS Keychain
  - Windows Credential Manager
  - Linux Secret Service
- 设备根密钥和配对 challenge 使用 `getrandom`，系统安全随机源失败时拒绝生成身份，不使用时间随机兜底。
- 设备 ID 由公钥派生；固定 6 位控制码也由公钥确定性派生，丢失普通元数据后仍可恢复同一控制码。
- 身份元数据使用版本化 JSON、严格字段校验、原子写和 0600 权限。
- 身份文件存在但系统私钥丢失时停止自动重建，避免静默换设备身份。
- 普通配置和诊断接口只暴露公钥、设备 ID、控制码和存储状态，不暴露私钥或通用签名接口。
- 新增版本化可信设备库：
  - 最大 128 台。
  - 同一设备 ID 必须保持同一公钥。
  - 撤销后清除观看/控制信任，禁止静默重新加入。
  - 原子写、0600、严格 schema 和损坏文件 fail-closed。
- 新增一次性配对会话：
  - 5 分钟 TTL。
  - 32 字节随机 challenge。
  - 最多 8 次验证尝试。
  - Ed25519 签名 claim。
  - 验证成功只进入 pending，不自动成为可信设备。
  - 宿主明确批准后才写入可信库，并签发可验证的宿主批准回执。
- 新增局域网配对邀请：
  - `ccflash-pair-v1.<Base64URL JSON>`。
  - 邀请由宿主 Ed25519 私钥签名；对端先验证宿主 URL、设备 ID、公钥、控制码、challenge 和有效期，再生成自己的 claim。
  - 仅接受无凭据、无路径的 HTTP(S) 根地址。
  - 严格限制长度、版本、有效期、设备 ID/公钥匹配和挑战长度。
- 新增本机 `POST /api/share/v6/pair/claim`：
  - 16 KiB body 上限。
  - 每来源 10 次/分钟。
  - claim 必须通过 Ed25519 校验。
  - 不提供创建、批准、撤销或结束共享的宿主管理入口。
- 新增 `POST /api/share/v6/pair/status`：
  - 对端使用 32 字节随机状态令牌查询 pending / approved / denied。
  - 服务端只保存状态令牌摘要，不保存明文令牌。
  - 审批结果保留 10 分钟，最多 128 条。
  - 对端验证宿主批准回执的 Ed25519 签名后才显示配对完成。
  - 对端验证成功后把宿主写入自己的可信设备库，形成双向可信关系。
- Tauri 新增设备身份、可信设备、配对邀请、加入配对、待批准、批准、取消和撤销命令。
- relay 新增签名设备 presence：
  - `/ws/device/:device_id` 使用宿主 Bearer Token 建立长连接。
  - 设备注册签名覆盖设备 ID、公钥、定位码、名称、平台和注册时间。
  - 90 秒 heartbeat TTL、最多 256 台在线设备、固定定位码在线唯一。
  - 设备断线、过期或重复注册时释放固定码占用。
- relay 新增设备目录与公网配对转发：
  - `POST /api/share/v6/devices/resolve` 按固定码返回已签名设备描述。
  - `POST /api/share/v6/pair/offer` 将一次性邀请请求转发给目标宿主。
  - `POST /api/share/v6/pair/claim` 和 `/pair/status` 将签名 claim/status 反向转发给宿主。
  - 配对请求按来源限流，设备离线、超时和响应异常均返回明确错误。
- Tauri 新增 `share_device_resolve_cmd` 和 `share_pairing_connect_cmd`：
  - 输入 6 位定位码后先验证 relay 返回的设备注册签名。
  - 宿主按需生成 5 分钟一次性邀请，远端复用签名 claim 和宿主批准流程。
  - 邀请中的设备 ID、公钥、定位码、名称和平台必须与定位结果完全一致。
  - 公网失败时不会回退到未经验证的设备地址；局域网邀请链接仍可独立使用。
- 诊断页新增真实设备身份卡、控制码、系统安全存储状态、可信设备列表、撤销、生成邀请、6 位定位码直连、加入配对和待批准操作。
- 配对生成、claim 验证、批准、加入和撤销写入 `device-identity` 脱敏审计域。
- 新增 V6.2 可信设备主动连接：
  - `POST /api/share/v6/connect/request` 与 `/connect/status` 由 relay 反向转发给目标宿主 presence。
  - 请求和状态均由 Ed25519 签名，绑定宿主设备 ID、请求 ID、发起设备 ID、权限级别和时间窗口。
  - 请求 ID 单次使用，防重放缓存有界；待批准最多 32 条、完成回执最多 128 条、对端待确认最多 32 条。
  - 同一发起设备的新 pending 请求会原子替换旧请求；旧请求正在审批时拒绝新请求，避免单设备占满队列。
  - 待批准阶段不创建 `ShareSession`，不启动 capture worker。
  - 宿主最终批准时再次读取可信库，撤销或控制降权立即拒绝；审批中状态保持 `pending`，失败可恢复。
  - 可信控制设备验证通过后自动创建会话、等待 relay 桥真正连接，并签发 5 分钟连接回执。
  - 对端校验宿主公钥、请求绑定、回执时效和中继来源；分享 URL 只允许同一 relay 下 `/share#t=...`。
  - 可信连接运行态带代际号；服务停止先递增代际并清空 pending、completion、outgoing 和防重放缓存，晚到的请求、状态回包或审批只能失败并回收会话。
  - 诊断页可信设备列表新增“连接”入口；等待期间只允许一个出站可信连接，审批后自动打开远程页面并提供手动重开入口。

当前边界：

- 连接码即控制凭证；持有连接码并知道 self-host relay 地址的人可以发起控制。
- 中继必须由用户自行控制；如果使用不受信任的第三方中继，中继本身可以伪装成控制端。
- 设备密钥主动轮换和恢复 UI 尚未实现。
- Windows Credential Manager、Linux Secret Service 需要在对应平台实机验收；macOS Keychain 已完成真实设置、读取、删除往返测试。
- 无感自动重连和原生 peer 直连仍属于后续阶段。

直接连接码控制操作：

1. 被控电脑启动 CC Flash 局域网服务，并连接自部署 relay。
2. 被控电脑首页显示固定的 6 位“本机连接码”。
3. 控制电脑输入该连接码并点击“连接控制”。
4. relay 按连接码返回签名设备描述；控制端验证宿主公钥、设备 ID 和连接码后发送签名控制请求。
5. 被控端验证请求，自动创建控制会话并启动采集 worker，不弹审批框。
6. 控制端验证宿主回执和 `/share#t=...` 来源，在 CC Flash 内部窗口打开远程桌面。
7. 双方保存设备；之后从“我的设备”点击“连接”即可一键控制。

## 已落地

### 独立公网中继

- 新增 `relay/` 独立 Rust crate，当前版本 `6.2.0`。
- 提供 `/share`、`/api/share/v5/claim`、`/api/share/v5/ice`、`/ws/host/:room`、`/ws/device/:device_id`、`/ws/share` 和 `/healthz`。
- 提供 V6 设备目录、配对与主动连接转发接口：`/api/share/v6/devices/resolve`、`/api/share/v6/pair/offer`、`/api/share/v6/pair/claim`、`/api/share/v6/pair/status`、`/api/share/v6/connect/request`、`/api/share/v6/connect/status`。
- 宿主 WebSocket 使用至少 32 字符的 Bearer Token，比较采用常量时间实现。
- 宿主 WebSocket 在房间登记完成后发送 `host-ready`；客户端只有验证协议版本和 room 后才把桥标记为已连接，消除“握手成功但房间尚不可 claim”的窗口。
- 房间 ticket 至少 20 字节，只允许安全字符；首次成功 claim 后不能通过中继缓存再次领取同一 resume。
- 中继只保存临时内存状态，不持久化 ticket、resume、画面、按键或剪贴板。
- 宿主在线期间房间不会因固定 10 分钟 TTL 被误清理；宿主断开后保留 10 分钟供桥重连。
- resume 映射有效期 5 分钟，与本地 CC Flash viewer 恢复窗口一致。
- 同一 resume 只保留一个观看桥，新连接会关闭旧桥，避免帧串线。
- host / viewer 通道改为容量 256 的有界队列；浏览器到宿主消息限制为 64 KiB、120 条/秒。
- relay 的 device request、claim 和 viewer-open 待处理表均有全局上限，满队列返回 busy 或关闭连接，不使用无限等待。
- 新 viewer 只有在 `viewer-open` 成功后才原子替换旧 resume 映射；过期 session 会同步关闭旧 viewer，避免失败连接踢掉可用观看端。
- claim 按真实来源 IP 限制为每分钟 30 次；经 Caddy 时读取最后一个合法 `X-Forwarded-For`，直接部署默认不信任代理头。
- TURN 使用 HMAC-SHA1 REST 临时凭证，TTL 限制在 5 分钟到 24 小时之间。

### CC Flash 中继桥

- 新增 `src-tauri/src/share/relay_bridge.rs`。
- 创建共享时启动桥，结束共享、停止服务或本地停止时关闭桥。
- 桥主动出站连接公网 relay，因此宿主不需要公网 IP、端口映射或修改路由器。
- 收到 relay claim 后，桥调用本机 `127.0.0.1` 的既有 `/api/share/v5/claim`，不复制 Supervisor 状态。
- 桥读取本机 Set-Cookie，再带同一 Cookie 打开本机 `/ws/share`；relay 与本地 WebSocket 之间只转发文字帧。
- 断线后以 2 秒间隔自动重连；状态分为 `connecting / connected / retrying / stopped`。
- 有界 relay 和本机观看通道，避免慢连接导致无限内存增长。
- 桥接错误写入日志前遮蔽 room ticket。

### ICE / TURN

- 新增 `src-tauri/src/share/ice.rs`。
- `browser_ice_servers()` 为浏览器提供短期 TURN 配置。
- `rtc_ice_servers()` 将同一配置交给 webrtc-rs。
- 新增本机与 relay 的 `/api/share/v5/ice` 接口。
- `viewer.html` 在创建 PeerConnection 前读取 ICE 配置。
- 媒体仍优先 P2P；P2P 失败时使用 TURN，不降级为明文。

### UI 与诊断

- `RemoteWorkspace.vue` 新增独立 `relayInfo` 状态。
- 首页和远程设备页提供“中继设置”入口；设置页展示配置来源、ICE 服务器和自部署中继表单。
- 首页可区分“局域网可达”和“局域网与公网中继可用”。
- 设备与网络页显示公网中继未配置、待命、连接中、重连中或已连接。
- 诊断页区分“已配置”和“已连接”，显示 relay 协议版本、公网地址和最近错误。
- presence 心跳由 relay 返回 `device-heartbeat-ack`；客户端 75 秒无入站帧即主动重连，避免 Caddy/内核半开连接造成假在线。
- 邀请页在 relay 重连时提示链接保留，恢复后自动继续。
- V6.0 相关文案不再错误显示“V5.0 不支持公网中继”。
- viewer 页路径文案改为“直连或 TURN 中继”。

### 部署

- 新增 `relay/Dockerfile`、`relay/docker-compose.yml` 和 `relay/Caddyfile`。
- Caddy 自动获取与续期 HTTPS 证书。
- coturn 使用 auth-secret、user quota、total quota 和公网外部 IP。
- `.env.example` 与 `README.md` 覆盖域名、Token、TURN secret、TTL、公网 IPv4 和 CC Flash 客户端环境变量。
- Compose 明确 V6.0 为单实例内存模型，不能不经共享状态直接横向扩容。

### 构建

- 新增 `share-v6 = ["share-webrtc"]` 发布别名。
- 默认构建仍只包含轻量控制面，不把采集、OpenH264、WebRTC 和输入注入强制带入所有包和移动端。

## 文档

- `CC-Flash-远程设备需求设计方案-v6.html`
- `CC-Flash-远程设备技术实现方案-v6.html`
- `CC-Flash-远程设备UI设计稿-v6.html`
- `docs/assets/diagrams/v6/relay-architecture.svg`
- `docs/assets/diagrams/v6/relay-sequence.svg`
- `relay/README.md`

## 验证清单

已执行：

```bash
npm run build
cargo check --manifest-path src-tauri/Cargo.toml
cargo check --manifest-path src-tauri/Cargo.toml --no-default-features
cargo check --manifest-path src-tauri/Cargo.toml --no-default-features --features share-v6
cargo test --manifest-path relay/Cargo.toml
cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --features share-v6 --lib -- --test-threads=1
cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --features share-v6 --lib share:: -- --test-threads=1
python3 -B scripts/share-webrtc-smoke.py
python3 -B scripts/share-webrtc-smoke.py --relay-url http://62.234.52.102 --capture
python3 -B scripts/share-v6-ui-smoke.py
python3 -B scripts/share-v6-doc-smoke.py
cargo clippy --manifest-path relay/Cargo.toml -- -D warnings
```

浏览器回归使用 Vite 预览页 `?remotePreview=1`，覆盖桌面和手机视口。

本轮结果：

- `relay`：`10 passed`，`cargo clippy -D warnings` 通过。
- `share-v6` 完整 lib（no-default）：`178 passed / 2 ignored`。
- `share-v6` 共享模块（no-default）：`58 passed / 1 ignored`。
- macOS Keychain 真实往返测试：`1 passed`。
- relay bridge：`5 passed`。
- `--no-default-features --features share-v6` 的 `cargo check` 和桌面二进制构建通过。
- relay release 构建通过。
- relay release 二进制实际启动成功；`/healthz` 返回 `ok=true`、协议 v1，`/share` 返回 200、CSP、`no-store` 与 `no-referrer` 安全头。
- WebRTC smoke 通过：SDP、DTLS、SCTP、单 `cc-control`、视频轨和 `/ws/share` telemetry。
- 公网 TURN smoke 通过：worker 和 Chromium 均 relay-only，候选对为 `relay-relay`，真实窗口采集帧在浏览器中成功解码。
- Vite 生产构建通过。
- V6 UI 浏览器回归通过，覆盖桌面 1440px、手机 390px、6 位定位码连接、可信设备主动连接、宿主批准与拒绝、邀请加入和双向配对完成态；无横向溢出，主要触控按钮高度不小于 44px。
- 三份 V6 HTML 文档在桌面与手机视口均加载成功，本地图表和截图资源完整。
- Compose YAML 已静态解析，确认 relay/Caddy/coturn 三服务、代理信任、公网 IPv4 和 TURN 端口存在。
- 当前工作区存在与本任务无关的 `phone_mirror/provider.rs` 与 `scrcpy.rs` 签名不一致，默认 `phone-mirror` feature 的完整构建暂不可用；V6 验证使用 `--no-default-features --features share-v6`，未修改该无关模块。
- 桌面 `share-v6` clippy 仍被既有采集、worker 和平台代码中的历史警告阻断；本轮新增的定位码配对和主动连接代码没有产生 clippy 诊断。

## 公网验收部署（2026-12-13）

- 腾讯云 Ubuntu 20.04 CVM：`62.234.52.102`，2 核 / 1.9 GiB / 35 GiB 可用。
- 部署目录：`/home/ubuntu/apps/ccflash-v6/relay`。
- Docker 24.0.5 + Compose v2.20.2，relay、Caddy、coturn 三个容器已启动。
- 验收中发现 Docker systemd 服务原本为 `disabled`，公网入口曾因此中断；现已执行 `systemctl enable docker`，重启后可自动恢复，三个容器当前重新在线。
- 因没有已备案域名，Let's Encrypt 对 `sslip.io` 的 HTTP-01 和 TLS-ALPN-01 均被腾讯云入口重置。受限验收入口使用 `http://62.234.52.102`；正式分享仍应切换为已备案域名和 HTTPS。
- Caddy 公网 `/healthz` 实测返回 200，relay 返回版本 `6.2.0`、协议 `v1`、`turn=true`。
- 公网真实信令 E2E 已通过：Bearer 宿主 WebSocket 注册、一次性 claim、resume Cookie、viewer WebSocket 和双向透传文字帧。
- 公网设备 presence 实网通过：使用与桌面端一致的外层签名域、双向长度前缀和公钥派生控制码完成设备注册、固定码解析以及配对/连接请求反向转发。
- coturn 容器已稳定运行；使用 relay 现场签发的 TURN REST 临时凭证，在服务器内部完成 allocation 测试，认证和 coturn 配置正确。
- 腾讯云安全组已放行 TCP 3478、UDP 3478、UDP 49160-49200。
- 公网浏览器强制 relay 已取得多个 `typ relay` candidate，无 `icecandidateerror`。
- 中国大陆服务器构建 crates.io 可能很慢；Dockerfile 已支持可选 `CCFLASH_CARGO_MIRROR_INDEX`，本次使用 `sparse+https://rsproxy.cn/index/` 完成 release 构建。

尚未完成：

- 正式 HTTPS，需要已备案域名或允许签发证书的其他部署区域。
- 手机蜂窝网络和弱网长稳验收。

## 安全不变量

1. 公网 HTTP 不存在创建、批准、暂停、撤销或结束共享的宿主管理接口。
2. 宿主注册必须持有 relay Token；浏览器不能注册宿主房间。
3. ticket 只允许成功 claim 一次；resume 不能创建新会话或提升权限。
4. 中继不解析或保存 WebRTC 媒体、按键、剪贴板与文件正文。
5. 观看与控制仍分别批准；控制必须经过 lease、epoch、revision 和 worker 能力门槛。
6. 暂停、锁屏、断线、撤销和结束都先释放输入。
7. 中继错误日志不包含完整 room ticket。
8. TURN 只使用短期凭证，不配置开放中继账号。

## 下一阶段

1. 使用已备案域名切换正式 HTTPS，并完成手机蜂窝网络和弱网长稳 smoke。
2. 完成 Windows Credential Manager、Linux Secret Service 实机验收和设备密钥主动轮换。
3. 将已配对可信策略接入浏览器会话和原生 peer 会话，并增加设备密钥轮换。
4. 在已落地的可信设备主动连接上增加无感断线重连、原生 peer 角色切换和跨会话状态恢复。
5. 仅在签名、权限和长稳验收完成后扩展文件、剪贴板、声音、多屏和多会话。
