# CC Flash 远程设备 V6 代码落实现状

更新时间：2026-12-25（替代 2026-12-14 的公网中继版本描述）

## 本阶段结论

远程设备现在是 **局域网直连（LAN-only）** 能力：两台设备在同一 Wi-Fi 下，通过 UDP 发现互相看到、人工核对设备指纹、用 6 位连接码或配对邀请建立信任，再由本机 WebRTC 通道传输画面与输入。公网信令中继、TURN 中转、relay 在线目录与"按定位码跨网配对"不再是远程设备入口，桌面端 `share` 模块与 `lib.rs` 中已不再注册相关命令。

在保留 Ed25519 签名校验的前提下，本阶段按借鉴清单全部落地了以下项（排除手机投屏模块）：

| 级别 | 项目 | 落地情况 |
| --- | --- | --- |
| P0-1 | 附近设备发现列表 | 昵称 / 平台 / IP:端口 / 在线 / 可达 / 是否支持远程；刷新、重新发现、点击选中；过滤本机；announce `caps` 增加 `"remote"` |
| P0-2 | 首次连接指纹人工核对 | 宿主展示公钥派生短指纹；控制端先探测目标公钥再显示同一指纹，确认后才允许提交连接码；6 位码禁止广播；公钥 / 身份变化显式红警并阻断 |
| P1-3 | 扫码邀请配对 | `ccflash-pair-v1` 邀请（5 分钟 TTL）、二维码生成 / 图片识别、粘贴邀请；保留 6 位码路径 |
| P1-4 | 信任管理与撤销清理 | 列表显示设备 ID / 指纹 / 平台 / 最近连接 / 状态；撤销时清 pairing 与 connect 缓存、关闭控制窗口、清当前连接信息 |
| P1-5 | 失败态与诊断具体化 | 发现状态 / 日志、网络变化自动重新发现、按错误码给出可操作提示、保留"停止等待" |
| P2 | 体验 | 可信 > 在线 > 最近使用排序；复制反馈；成功后展示路径与延迟；失败保留输入；重新选择目标重置指纹确认 |

明确不引入：Tailscale 账号 / 跨网路由、mDNS / zeroconf、按 IP 保存 TLS pin、每会话人工审批；不重做 WebRTC / 媒体 worker。

## 设备身份与指纹

- 身份沿用 `share-device-id` feature：Ed25519 设备密钥，设备 ID 与固定 6 位连接码均由公钥确定性派生。私钥沿用既有存储（macOS / Linux 0600 文件 + 旧 Keychain 迁移来源，Windows Credential Manager），本阶段未改动。
- 新增人工核对短指纹 `fingerprint_from_public_key`：`SHA-256("CCFLASH-DEVICE-FINGERPRINT-V1\0" || public_key)` 取前 10 字节，输出 `XXXX-XXXX-XXXX-XXXX-XXXX`（大写十六进制，5 组）。指纹非秘密，可在两侧屏幕逐组比对。
- `share_identity_status_cmd` 返回本机 `fingerprint`，首页"本机指纹"块展示并支持复制。
- 不按 IP 做 TLS pin：信任只绑定 `deviceId + publicKey`，IP / 端口仅是本次定位。

## P0-1 局域网发现

- 发现层复用既有 UDP 组播（`53318-53321`，未改组播参数），announce `caps` 新增 `"remote"`，`device_json` 据此输出 `remoteCapable`。
- `share_nearby_devices_cmd({ rediscover?, probe? })`：
  - 剔除本机（按发现 ID 与探测到的设备 ID 双重过滤）。
  - 合并地址簿（favorites）条目：组播被过滤时仍能看到之前添加的 `ip:port`，`source: "favorite"`。
  - `probe: true` 对每个候选并行做一次签名身份探测：成功项补 `verified / deviceId / publicKey / fingerprint / name / platform / online / reachable / remoteCapable / trustStatus / trustLevel / revokedAtMs / lastSeenAtMs`；失败项 `verified: false, reachable: false, trustStatus: "unreachable", probeCode`。
  - 返回 `discovery: { started, joined, ipv6, error, port, portRange }` 与最近 50 条 `log`（`{ts, kind, ip, alias, msg}`，最新在前）。日志 kind 含 `discover / move / reachable / unreachable / scan / manual / refresh / probe / favorite / announce`。
  - `rediscover: true` 调用 `request_rediscovery()`：重发宣告与探测包并跳过一次零确认门控触发网段扫描。
- 前端：首次进入加载；每 8 秒静默轮询（页面可见且处于首页 / 设备 / 诊断页）；窗口重新聚焦、`visibilitychange` 可见、`online` 事件自动重新发现（`online` 带 `probe: true`）。"刷新"= `probe: true`，"重新发现"= `probe + rediscover`。探测成功的身份缓存在 `nearbyProbeCache`，后续未带探测结果的快照只补身份、不覆盖"不可达"态。

## P0-2 目标锁定与指纹人工核对

- 新命令 `share_probe_device_cmd({ target: { hostUrl } | { ip, port }, expectedPublicKey?, expectedDeviceId? })`：只向锁定目标 `GET` 公开签名登记，不广播连接码。
  - 成功：`{ ok, available, hostUrl, device, fingerprint, trustStatus, trustLevel, revokedAtMs, lastSeenAtMs }`，`trustStatus ∈ new / trusted / revoked / key-changed / unavailable`。
  - `expectedPublicKey` / `expectedDeviceId` 与本次不一致：返回 `code: "device-identity-changed"` + `securityAlert: true` + 当前 `device / fingerprint`，进入重新信任流程。
- 前端流程：选择附近设备或输入手动 IP → 探测 → 展示目标指纹与信任态说明 → 勾选"指纹一致" → 6 位码输入框才启用（`canSubmitCode` 要求 6 位数字 + 已确认指纹 + 已探测到公钥）。
- 身份变化：顶部红警（旧 / 新指纹对比）+ 目标卡红框，提供"重新探测（不携带旧期望）""采信新指纹""移除旧可信记录""取消"；采信后 `fingerprintConfirmed` 重置为 false，必须重新勾选。
- 重新选择目标会重置指纹确认状态与探测结果；连接失败保留连接码输入；连接成功清空。
- 旧命令 `share_device_resolve_cmd` / `share_pairing_connect_cmd`（按连接码向邻居广播解析）保留源码但不再注册到 Tauri handler。

## 连接码直连

`share_connect_code_cmd({ controlCode, hostUrl?, deviceId?, expectedPublicKey?, quality? })`：

- 无目标返回 `connect-target-required`；解析到的公钥与 `expectedPublicKey` 不一致返回 `connect-public-key-mismatch`（前端按 `SECURITY_ALERT_CODES` 判为安全事件）。
- 宿主侧校验连接码、设备签名与来源后直接创建控制会话（沿用 6 位码授权即最高凭据的规则）。
- 成功：`{ ok, available, state: "approved", requestId, shareUrl, trustSaved, warning, restoredFromRevocation, fingerprint, device }`。
  - `restoredFromRevocation: true` 表示命中此前撤销的设备，本次 6 位码授权清除撤销并恢复 Control（`restore_and_add_or_update`），前端显式提示。
  - `trustSaved: false` + `warning` 表示信任记录未能写入（系统密钥库不可用等），前端以错误样式提示。
- 控制端验证宿主回执后，在 CC Flash 内部原生 WebView 窗口打开远程页面（`share_open_controller_cmd`）。
- 前端记录 `lastConnectionInfo`：名称、路径（默认 `lan-direct`）、级别、耗时（提交到窗口打开）、指纹、恢复 / 未保存标记；成功后展示"已连接「X」· 局域网直连 · N ms"。

## 可信设备主动连接

- `share_trusted_device_connect_cmd({ deviceId, level })`：`level ∈ control | view`。仅 `policy.level == Control` 可发起 `control`；`viewTrusted` 设备可发起 `view`（宿主需人工批准）。撤销设备返回 `connect-device-revoked` + `securityAlert`；局域网公钥与可信记录不一致返回 `connect-public-key-mismatch` + `securityAlert`。成功返回 `{ ok, deviceId, level, state: "pending", requestId }`。
- `share_connect_status_cmd({ requestId })`：`pending`（含 `expiresInSec`）/ `approved`（`{ ok, available, requestId, state, shareUrl }`，不再带 device / fingerprint）/ `denied`。前端轮询约 24 × 750 ms，期间可"停止等待"（作废 generation，不再打开窗口）。
- 宿主侧待批准列表 `share_connect_pending_cmd` → `{ available, pending: [{ requestId, device, fingerprint, level, createdAtMs, expiresInSec, deciding }] }`（TTL 5 分钟）；`share_connect_decide_cmd({ requestId, decision: approve | deny })`，approve 返回 `{ ok, available, requestId, state: "approved", sessionId, shareUrl, restoredFromRevocation }`，deny 返回 `state: "denied"`，信任被撤销时返回 `connect-trust-revoked`。

## 无感重连（AirHand 式，2026-12-30）

对齐 AirHand 的「一次配对长期有效、掉线按退避自动重连、只有宿主显式撤销才停」模型，分两层：

- 会话内重连（`viewer.html`）：控制页 WS 非自愿断开时按 1/2/4/8s 退避自动 `hello` 恢复同一会话（恢复窗口 5 分钟，宿主侧 `viewer.connected` 在线位见 `PublicViewer.connected`）；宿主回 `session-ended`（恢复窗口超时 / 宿主重启 / 引擎异常 / 宿主结束）即切「已结束」态并显示原因，不再自动重连。
- 会话级重连（`share/auto_reconnect.rs`）：连接码直连 / 可信设备连接成功后记住目标（`requestId` + 宿主设备/公钥/地址），`share_open_controller_cmd` 打开控制窗口即启动监测：每 2s `POST /api/share/v6/connect/session`（`ConnectSessionRequest`，签名域 `CCFLASH-CONNECT-SESSION-V1`，`action=status|end`，只认创建该会话的发起设备——会话 `connect_origin` 绑定 `request_id + requester_device_id`）。判定（纯函数 `decide`，单测覆盖）：会话仍在 → 不干预；非用户意图结束（`resume-expired` / `media-reconnect-timeout` / `worker-*` / `service-stopped`）或会话不存在且宿主空闲 → 用可信设备凭据重新发起 `control` 直连（`reconnect`：请求 → 自动批准 → 状态 → `verify_response`），成功后把控制窗口导航到新会话并提示「已自动重新连接「X」」；用户意图结束（`host-ended` / `viewer-ended` / `host-denied` / `controller-closed`）→ 静默停止；宿主被他人占用（`connect-session-missing` + `active=true`，或重连得 `session-active` 除外）→ 停止并提示；宿主不可达 → 4s 后按 2/4/8s 退避拨号（地址经发现刷新一次），连续 10 分钟放弃并提示；宿主拒绝信任（`connect-trust-*` / `connect-device-revoked` / `connect-public-key-mismatch`）→ 停止并提示；旧版宿主（端点 404）→ 静默停用。
- 用户关闭控制窗口 → `WindowEvent::Destroyed` → `action=end` 结束宿主会话（`controller-closed`），不留 5 分钟占位；控制页「断开」→ WS `end` 帧 → `viewer-ended`（连接已断时用一次性短连接送达）。
- 控制页取消落地页「开始控制」步骤（2026-12-30，用户指令「直接显示被控桌面」）：`<head>` 内联脚本按票据/`sessionStorage` 会话给 `<html>` 加 `auto-join`，首帧即隐藏落地页显示控制台占位；带票据自动 `join()`（消费票据 → `render` → `connect`），无票据有会话自动恢复 `connect()`；票据被拒/会话不可恢复才切回落地页显示原因与出口。WKWebView 经 wry 默认允许自动播放（`mediaTypesRequiringUserActionForPlayback = None`），无需用户手势即可出画面。
- 发起端在新一轮连接开始（`share_connect_code_cmd` / `share_trusted_device_connect_cmd`）或 `share_close_controller_cmd` 时停止旧监测，避免误重连到已换掉的目标。

## P1-3 配对与邀请（ccflash-pair-v1）

- 邀请格式 `ccflash-pair-v1.<Base64URL JSON>`，由宿主 Ed25519 私钥签名（域 `CCFLASH-PAIR-INVITE-V1\0`），字段含 `pairingId / challenge / code / expiresAtMs / hostDeviceId / hostPublicKey / hostControlCode / hostName / hostPlatform / hostUrl`。TTL 5 分钟（`PAIRING_OFFER_TTL`），待批准 TTL 2 分钟（`PAIRING_PENDING_TTL`）。
- 命令：
  - `share_pairing_create_cmd` → 邀请对象 + `pairingLink` + `hostFingerprint`。前端用 `qrcode` 生成二维码（`errorCorrectionLevel: "M"`，不传 color，保留黑白高对比与白色静区），提供"复制邀请链接"。
  - `share_pairing_inspect_cmd({ pairingLink })` → 本地校验签名 / 有效期 / 非本机（`pairing-self-device`、过期 `pair-invite-invalid`），返回宿主指纹与 `trustStatus ∈ trusted / key-changed / revoked / new / unavailable`。仅 `new / trusted` 允许加入；`revoked / key-changed / unavailable` 禁止并给出处理说明；加入前还需勾选"指纹与邀请方屏幕一致"。
  - `share_pairing_join_cmd({ pairingLink })` → 向宿主 `POST /api/share/v6/pair/claim`，返回 `{ ok, pairingId, hostUrl, verifiedAtMs, expiresInSec, expiresAtMs }`（`statusToken` 不出后端）。
  - `share_pairing_status_cmd({ pairingId })` → `state: pending | denied | approved`，approved 含 `trustLevel / hostDeviceId / hostPublicKey / verified: true`，后端校验宿主批准回执签名后写入可信库。致命错误码（`pair-outgoing-not-found`、`pair-status-mismatch`、`pairing-response-invalid`、`pairing-http-client-failed` 等）停止轮询。
  - 宿主侧 `share_pairing_pending_cmd`、`share_pairing_approve_cmd({ pairingId, level })`（返回批准回执与最新信任列表）、`share_pairing_cancel_cmd({ pairingId })`。
- 前端：支持上传二维码图片（复用 `src/app/qrDecode.js` 的 `decodeQrFromBlob`）或粘贴邀请；扫码后替换输入并立即校验；加入后轮询状态，批准后可"连接该设备"，也可"停止等待"（额外调用 `share_pairing_cancel_cmd`）。
- 本机 HTTP 端点：`/api/share/v6/pair/offer`、`/pair/claim`、`/pair/status`、`/connect/request`、`/connect/status`、`/devices/resolve`；claim 继续限制 16 KiB body 与每来源速率。

## P1-4 信任管理与撤销清理

- `share_trusted_devices_cmd({ includeRevoked })`：条目 `deviceId, publicKey, fingerprint, controlCode, name, platform, addedAtMs, lastSeenAtMs, revision, viewTrusted, controlTrusted, revokedAtMs`。前端拆成"我的设备"（`deviceRows`）与"已撤销记录"（`revokedRows`），显示平台、最近连接、添加时间、指纹、短设备 ID 与状态 pill（可信 / 离线 / 已撤销）。
- `share_trusted_device_revoke_cmd({ deviceId })`：标记撤销后同时清理该设备的 pairing pending / outgoing / completions 与 connect pending / completions / outgoing，返回 `{ ok, available, revision, activeCount, devices, clearedPairing, clearedConnectRequests, revokedDeviceId }`。前端随后关闭控制窗口（`share_close_controller_cmd`）、清空 `lastConnectionInfo`、重置该目标的指纹确认、刷新附近 / 待批准列表。
- 可信库：0600 原子写、严格 schema、损坏 fail-closed；连接码 / 授权码不写入日志与诊断。

## P1-5 诊断与失败态

- 诊断页新增"局域网发现"卡：`discoverySummaryText`（启动 / 加入组播 / UDP 端口与范围 / IPv6 / 错误）、附近设备数、本机服务状态、"重新发现 / 刷新状态 / 查看发现日志"（滚动展示时间、kind 标签、alias、ip、msg）。
- 探测失败按错误码给出提示：服务未启动、超时（同 Wi-Fi / 访客网络 / AP 隔离 / 本地网络权限 / 入站规则）、身份变化（重新核对指纹、移除旧记录）；空态区分"读取失败 / 服务未运行 / 暂未发现"并给出同一 Wi-Fi、AP 隔离、防火墙、手动 IP 的指引。
- 自动刷新：状态 1.2 s 轮询、附近设备 8 s、待批准列表 2.5 s（仅首页、页面可见）；`online` / 聚焦 / 可见性变化触发重新发现。连接与配对轮询均保留"停止等待"。

## 前端工程约束（门禁）

- `src/phone-mirror-theme.test.js` 整文件禁止 `RemoteWorkspace.vue` 出现 `#[0-9a-fA-F]{3,8}\b|rgba?\(|hsla?\(`（script / template / style / 注释均不可含），颜色只能用全局 token、`--rw-*` 别名、`color-mix(in srgb, ...)`、`currentColor / transparent`，二维码容器使用命名色 `white / black`；必须保留 `[data-mode="light"] .remote-workspace { color-scheme: light; ... }`。
- `src/ws-events-contract.test.js` 禁止该组件引用 `wsBus`；自动刷新全部走轮询 + DOM 事件。
- 填码直连码绑定（2026-12-27 深检 P0）：resolve 响应强制携带 `codeProof`（CCFLASH-CODE-PROOF-V1：access_code+nonce 的设备签名），客户端以用户输入码验签——防恶意局域网应答方截码；仅 controlCode 查询强制，deviceId 公开寻址不涉；旧版对端无 proof，填码直连对其断开（文案引导走附近设备/配对邀请）。
- 页面形态（2026-12-26 按用户指令回退）：远程设备页整体回退至 v1.3.3.2（tag 70694f9）单体版（`RemoteWorkspace.vue` 1933 行），12-25 深检批起的拆分/组合式抽取全部撤除（`src/modules/remote/`、`deviceUi.js`、`remotePreview.js`、`usePolling.js` 及其单测已删）；`useComponentProgress.js` 因被手机投屏页引用保留。
- 共享引擎能力包安装位置（2026-12-28 用户报障修复）：共享 worker 只在被控端（宿主）拉起，引擎能力包必须装在宿主而非发起端；`RemoteWorkspace.vue` 不再在连接前于发起端检测/下载引擎包（12-27 的 `ensureEnginePack()` 已移除），改由宿主 `approve_pending_connect` 在批准连接前调用 `engine_pack::ensure_engine_installed()` 按需自愈（进度经 `component://progress` → `app/useComponentProgress.js` 汇点 toast 可见；失败回滚待批并返回 `engine-pack-unavailable`）。旧版宿主（≤v1.3.3.4）的 `worker-start-failed` +「共享能力包」报错由发起端 `connectFailureText` 翻成可操作指引；填码直连超时宿主 60s / 前端 IPC 75s 以覆盖首次下载。

## 命令清单

| 命令 | 用途 |
| --- | --- |
| `share_identity_status_cmd` | 本机身份、连接码、指纹、信任库状态 |
| `share_nearby_devices_cmd` | 附近设备 + 发现状态 + 日志（可探测 / 重新发现） |
| `share_probe_device_cmd` | 探测目标公钥 / 指纹 / 信任态，身份变化告警 |
| `share_connect_code_cmd` | 6 位连接码直连（需目标与期望公钥） |
| `share_trusted_device_connect_cmd` / `share_connect_status_cmd` | 可信设备发起连接与状态轮询 |
| `share_connect_pending_cmd` / `share_connect_decide_cmd` | 宿主审批可信连接请求 |
| `share_pairing_create_cmd` / `inspect` / `join` / `status` | 邀请生成、校验、加入、状态 |
| `share_pairing_pending_cmd` / `approve` / `cancel` / `claim` | 宿主侧配对审批 |
| `share_trusted_devices_cmd` / `share_trusted_device_revoke_cmd` | 信任列表与撤销清理 |
| `share_open_controller_cmd` / `share_close_controller_cmd` | 控制窗口（打开后启动会话级自动重连监测，关闭即结束宿主会话） |

## 安全不变量

- 连接码只提交给已核对指纹的锁定目标；不向局域网邻居广播 6 位码。
- 首次连接必须人工核对指纹；公钥 / 身份变化默认阻断，需显式采信或移除旧记录后重新信任。
- 信任只绑定 `deviceId + publicKey`，不按 IP pin；撤销后不能静默恢复，6 位码恢复 Control 必须显式提示。
- 配对批准回执、邀请与 claim 均需 Ed25519 签名验证；`statusToken` 不离开后端。
- 授权码不入日志 / 诊断 / 审计明细。

## 验证清单

```bash
npm run build
node --test src/*.test.js
cargo test --manifest-path src-tauri/Cargo.toml --lib -- --test-threads=1
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets
```

本轮结果（2026-12-25）：`npm run build` 通过；`src/*.test.js` 159 passed（含主题 / ws 契约门禁）；Rust `--lib` 327 passed / 14 ignored；`cargo clippy --all-targets` 无新增警告（仅既有 `java` / `ip` unused）。`npm run dev` + `?remotePreview` 预览核对：附近设备选择 → 探测指纹 → 勾选 → 连接码连接（展示路径与延迟、输入清空）、设备页撤销记录、诊断页发现日志、配对邀请二维码 / 粘贴校验 / 加入 → 已配对，均无 Vue 运行时告警。

## 已知限制

- 发现依赖 UDP 组播与地址簿，跨网段 / 访客网络 / AP 隔离场景需手动 IP；暂不引入 mDNS / zeroconf。
- 可信连接等待宿主批准的轮询窗口约 18 秒（24 × 750 ms），超时需重试；宿主待批准 TTL 为 5 分钟。
- 二维码识别依赖 `jsqr`，模糊 / 截断图片可能失败，可直接粘贴邀请链接。
