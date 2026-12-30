# CC Flash 共享桌面 v5 代码落实现状

更新时间：2026-12-12

基线：`4993e56 / v1.3.2` 工作区

## 已落地

- 新增 `share-desktop` Cargo feature，默认启用；桌面端注册 viewer 路由和 Tauri 命令，移动端不注册共享 HTTP 路由。
- 新增 `ShareSupervisor` 单写入控制面，集中管理一次性 ticket、viewer resume、观看批准、控制请求、controller lease、epoch、暂停、撤销、结束和脱敏审计。
- 宿主管理动作只走 Tauri IPC：
  - `share_create_cmd`
  - `share_status_cmd`
  - `share_approve_cmd`
  - `share_control_cmd`
  - `share_diagnostics_cmd`
- viewer 面只新增：
  - `GET /share`
  - `POST /api/share/v5/claim`
  - `GET /ws/share`
- claim 成功后设置 `HttpOnly; SameSite=Strict; Path=/` 的浏览器会话 Cookie；服务端 resume 记录在最后一次 viewer 活动后 5 分钟失效。ticket 只存摘要，claim 后立即消费；resume 不能新建会话或提升权限。
- 观看与控制分开批准。批准控制只签发短期 lease；`start-input` 还必须通过 worker 心跳门槛。
- 暂停、撤销和结束会先撤销控制 lease、递增 epoch；结束同时销毁 ticket、resume、安全码和 controller lease。
- 当前 `safetyCode` 是控制面阶段生成的“会话核对码”，不是 DTLS 证书指纹。媒体接入后才允许把它升级为 DTLS 指纹短码，UI 已按这个口径展示。
- 观看页在 sessionStorage 保留 sessionId；配合 HttpOnly session Cookie，页面刷新后可在服务端 5 分钟恢复窗口内重新连接。控制是否恢复由本次共享创建时的策略决定。
- 控制页打开即自动消费票据进入控制台（2026-12-30）：不再要求点「开始控制」，落地页只保留为票据被拒/无票据时的指引页；页面刷新自动恢复会话。
- 无感重连（2026-12-30，AirHand 式）：观看页 WS 非自愿断开按 1/2/4/8s 退避自动重连同一会话；「断开」改为结束会话（WS `end` 帧 → `viewer-ended`），不再保留可恢复占位；可信直连的会话级重连由发起端 App 承担（`auto_reconnect.rs`：签名查询 `/api/share/v6/connect/session`，非用户意图结束或宿主重启后用可信凭据重新直连并导航控制窗口，关闭窗口即结束会话），详见远程设备 v6 落实现状「无感重连」。
- 新增同一可执行文件 `CC-Flash --share-host` worker。父进程通过 stdin/stdout NDJSON 下发 StartCapture / StartWebRtc / BrowserAnswer / EnableInput / ReleaseAll / Stop，worker 每 2 秒上报心跳、能力和 WebRTC 生命周期，stderr 只承载日志。
- 新增 worker 看门狗：250ms 巡检，2 秒心跳窗口，3 次丢失即判定故障，交回 Supervisor 结束会话并回收子进程；父进程异常退出时 stdin EOF 也会让 worker 自行退出。
- worker 能力与进程存活分离。即使进程心跳正常，只要 `capture / encode / webrtc / input` 未全部上报可用，媒体与控制都不会被标成 ready。
- 新增 `PlatformAdapter` 边界；当前 `UnsupportedAdapter` 明确返回能力不可用，后续 Windows/macOS 适配器不修改 Supervisor 或 viewer 协议。
- 新增 64 条有界 `InputGate`：epoch/seq/sourceRevision/1 秒时延校验、移动事件 16ms 合并、key-up/pointer-up 优先保留、超时或源变化 fail-closed 到 ReleaseAll。
- 托盘新增“结束共享桌面（本地）”，不依赖 viewer 或媒体 worker 响应。
- 审计改为内存环 + 后台 JSONL 双写：字段去除控制字符并限长，文件权限 0600，5MB 自动轮转并保留 3 个历史文件；队列满时独立计数，服务停止时 flush。
- worker 使用无弹窗权限预检：macOS 通过 `CGPreflightScreenCaptureAccess` 与 `AXIsProcessTrusted` 区分 Granted / Denied，其他平台返回 Unknown；预检结果随 capabilities 和诊断下发。
- 新增 opt-in `share-capture` feature：默认包不编译 xcap，也不请求任何采集权限。启用后使用 xcap 的 ScreenCaptureKit/WGC/PipeWire 后端接收显示器 RGBA 视频帧，并按 `window:<id>` 选择窗口快照，以 33ms 间隔接入同一编码管线。
- 宿主新增 `share_sources_cmd`：后台枚举显示器和窗口，返回稳定来源 ID、标题、尺寸与焦点；Tauri 页面可真实选择来源，枚举任务不阻塞 UI 线程。
- 采集严格遵循“先批准后采集”：`PrepareSession` 只探测能力；只有观看批准进入 ViewOnly 后才发送 `StartCapture`。暂停、撤销或结束立即 `StopCapture + ReleaseAll`。
- 未启用 `share-encode` 时，每轮批准最多验证并上报一帧首帧元数据后停止采集，避免持续占用 CPU。macOS 实机已取得 `2880x1800` 首帧。
- 新增 opt-in `share-encode` feature，使用 OpenH264 单一软件编码器；默认 `smooth` 输出边界为 1280x720、15fps、2.5Mbps，创建共享时可显式选择 `hd`（1920x1080、30fps、6Mbps）。
- 画质通过 `QualityProfile -> MediaQuality -> SessionPolicy -> PrepareSession/SetQuality` 从创建页传入 worker；worker 运行中收到 `SetQuality` 时重建编码器并保留当前采集来源。
- 自适应只使用保守档位：`1080p30@6Mbps -> 1080p20@6Mbps -> 1080p20@4.5Mbps -> 720p15@2.5Mbps`，严格做到先降帧率、再降码率、最后降分辨率；恢复顺序相反。
- 编码单帧超过 28ms，或 viewer telemetry 的排队时延、RTT、实际码率异常时，连续 3 个坏样本降一级；连续 8 个好样本升一级。worker 协议拒绝未知尺寸、未知码率与 0fps 等非法画质组合。
- 编码层实行帧间隔限流和每秒统计上报；编码后的 H.264 sample 直接写入 WebRTC `TrackLocalStaticSample`，只有 PeerConnection 进入 Connected 后才把 `worker_capabilities.webrtc` 和 `capabilities.media` 标成 ready。
- 默认构建不包含 OpenH264；软件编码 feature 继续保持独立，避免专利、包体和构建时间风险进入默认发布。
- 新增 opt-in `share-webrtc` feature：使用 webrtc-rs `0.21.3`、`runtime-tokio` 和 `crypto-ring`，注册 H.264 PT 102（`packetization-mode=1`、`profile-level-id=42e01f`），只创建视频轨和可靠有序的 `cc-control` DataChannel。
- WebRTC 使用非 trickle 首发：宿主等待 ICE gathering complete 后发送完整 SDP offer；浏览器生成完整 answer 后才提交。offer 只在宿主批准观看后生成，并可通过实时通道补发给稍后接入的 viewer。
- 浏览器每秒通过既有 `/ws/share` 上报聚合指标；不做逐帧 ACK、无限档位 QoS、RTCP PLI/FIR 或在途窗口。画质切换只发生在上述有限档位，发送端每 2 秒主动生成一个关键帧。
- `PublicSnapshot.metrics` 暴露首帧、编码帧数/字节、当前目标分辨率/码率/FPS、画质档位、浏览器解码/丢帧、排队时延、RTT 和最近 telemetry 时间；viewer 不再硬编码 720p15。
- 输入协议只携带 epoch、seq、sourceRevision 和事件；时间在 worker 接收时统一生成，不依赖浏览器时钟偏移，超过 1 秒的旧输入仍 fail-closed。
- `sourceRevision` 写入公共指标；分辨率变化递增 revision、撤销控制并要求重新请求。viewer 输入携带真实 revision。
- 媒体安全码改为从 SDP `a=fingerprint` 提取 DTLS 证书指纹末 8 位，不再使用随机码。
- 移除本地代码签名控制门槛：连接码和设备签名已经完成对端认证，控制权限在会话建立后直接启用。macOS/Windows 仍必须由用户在系统设置中授予屏幕录制和输入辅助权限，这是操作系统硬限制。
- 使用 `rightkit-power` 监听锁屏、休眠、退出会话和显示器关闭，触发时停止媒体、释放全部输入并进入 `Suspended`；恢复后由宿主手动继续。
- 新增 `Reconnecting` 状态和 60 秒媒体恢复窗口；媒体断开先释放控制，恢复后按本次权限回到只读或续控，在线观看端超时结束会话。窗口只在观看端 WS 在线时计时（2026-12-30 修复）：观看端点「断开」必然拆掉引擎 peer 进入 Reconnecting，此前 60s 后会话即被 `media-reconnect-timeout` 结束，观看端承诺的 5 分钟恢复窗口内重连只得到「共享会话已结束」；现在离线期间只由 `resume-expired`（5 分钟）收尾，重连成功时媒体恢复窗口重新计时，20s 遥测超时同样以在线为前提并随断开清零。
- `/ws/share` 新增严格 WebRTC 信令入口：只接受浏览器 `media-answer` 和 `telemetry`，拒绝浏览器 offer、trickle ICE、跨 session 信令、超大 SDP 和越界遥测值。
- 每观看连接增加 120 条/秒消息预算，避免持票 viewer 以高频信令占用 CPU。
- 新增 opt-in `share-input` feature：通过 Enigo 向 Windows/macOS/X11 注入鼠标、滚轮与键盘事件；远程输入由 DataChannel 送入 InputGate，只在 `input-active`、epoch/seq/sourceRevision 有效且 lease 未过期时执行。
- 输入输出均 fail-closed：window blur、页面隐藏、控制释放、媒体断开、暂停、worker 心跳丢失都会先 ReleaseAll；浏览器端同时保留“释放控制”入口。
- 新增按需加载的 `remote` 前端模块和 `/share` 浏览器观看页，沿用 v5 UI 的白底、品牌蓝、状态贴纸和控制条；观看页使用真实 `<video>`、完整 SDP answer、DataChannel 控制与 1 秒 WebRTC telemetry。
- 宿主页面已移除“媒体未接入”占位状态，改为真实来源选择、首帧、固定媒体策略、RTT 与实时码率；移动端指标从遮罩改为独立可读网格。
- 现有文件、聊天、剪贴板、`/ws`、下载票据、PIN 和服务中心协议未改动。

## 已验证链路

- `share-capture`：xcap 真实帧采集；macOS 曾取得 `2880x1800` RGBA 首帧。本次最终环境未枚举到可采集显示器时，smoke 会如实失败，不伪造首帧。
- `share-encode`：OpenH264 合成帧测试通过；Apple Silicon release benchmark 连续编码 90 帧 1080p，实测 48.44fps、首帧 36625us、P95 28030us、最后单帧 18915us。
- 真实屏幕 release 冒烟连续两次通过：采集 2880x1800，编码 1728x1080；首帧分别为 2880ms 与 2798ms，显示 `elapsedMs`、1080p 边界和码流统计均正常。Intel Mac 与 Windows 的性能 runner 已由 `.github/workflows/share-performance.yml` 覆盖，具体性能结果以对应 runner 实际运行为准；本机已完成两目标编译检查。
- `share-webrtc`：Chromium 与 worker 完成真实 `offer → answer → DTLS → SCTP` 协商，`cc-control` 进入 `open`，浏览器收到 1 条视频轨。
- `share-capture`：显示器与窗口使用同一 `PlatformAdapter`；窗口 ID 是首选目标，窗口标题仅作兼容回退。
- `telemetry`：浏览器每秒通过 `/ws/share` 上报聚合指标；旧的双 DataChannel、逐帧 ACK、动态 QoS 和 RTCP 关键帧反馈路径已删除。
- `share-input`：DataChannel 输入协议、边界、epoch/seq、时间与文本长度校验均有测试；键盘映射与滚轮步进有专项测试。
- viewer：通过 mock WebSocket + 真实 worker SDP 验证页面能生成 answer、接受媒体状态并显示“媒体已连接”。

当前构建已经具备完整的“批准观看 → WebRTC 视频 → 二次批准控制 → DataChannel 输入 → 释放/暂停/结束”代码路径。剩余风险集中在不同平台的真实权限、显示器枚举、输入焦点与长期稳定性，而不是缺少控制面或媒体运行时。

## 安全不变量

1. 局域网 HTTP 不存在 create / approve / end 宿主管理入口。
2. 未 claim 的 ticket 只保存 SHA-256 摘要；claim 后不能在刷新时复活。
3. resume Cookie 只认证同一 viewer，不能提升观看或控制权限。
4. 未批准观看时 `capabilities.view=false`，未批准控制时 `capabilities.input=false`。
5. pause / revoke / end 都递增 epoch，旧输入租约不可复用。
6. 审计只记录 sessionId、动作、结果和平台级摘要，不记录 ticket、resume、安全码、按键、画面或剪贴板。
7. 安全码只从当前 SDP 的 DTLS 证书指纹生成；媒体断开即清除，不在 claim 阶段用随机值替代。
8. release 构建未通过平台签名校验时 `controlTrusted=false`，观看保持可用，控制请求和输入均被拒绝。

## 验证

```bash
cargo check --manifest-path src-tauri/Cargo.toml
cargo check --manifest-path src-tauri/Cargo.toml --no-default-features
cargo test --manifest-path src-tauri/Cargo.toml --lib share:: -- --test-threads=1
cargo test --manifest-path src-tauri/Cargo.toml --features share-webrtc --lib share:: -- --test-threads=1
cargo build --manifest-path src-tauri/Cargo.toml --bin CC-Flash
python3 scripts/share-worker-smoke.py
cargo build --manifest-path src-tauri/Cargo.toml --bin CC-Flash --features share-capture
python3 scripts/share-capture-smoke.py --require
cargo build --manifest-path src-tauri/Cargo.toml --bin CC-Flash --features share-encode
python3 scripts/share-encode-smoke.py
cargo build --manifest-path src-tauri/Cargo.toml --bin CC-Flash --features share-webrtc
python3 scripts/share-window-capture-smoke.py
python3 scripts/share-webrtc-smoke.py
npm run build
```

启用真实采集、编码、WebRTC 与输入注入的开发运行：

```bash
npx tauri dev --features share-webrtc
```

该环境变量只在 debug 构建生效；release 构建必须通过平台签名校验。媒体默认 smooth 720p15 / 2.5Mbps；创建共享时可选择 hd 1080p30 / 6Mbps，并在编码或弱网压力下自动回退。

浏览器设计验证使用 `?remotePreview=1`，只在 Vite 开发态生效；生产构建不显示预览数据。

本轮验证结果：默认 Rust 全量 `131 passed / 1 ignored`，`share-webrtc` 共享模块 `33 passed`；默认构建、`share-webrtc` 构建、无默认 feature 构建和 `npm run build` 均通过。最终二进制上，`share-webrtc-smoke.py` 验证 SDP、DTLS、SCTP、单一 `cc-control`、视频轨和 `/ws/share` telemetry；`share-window-capture-smoke.py` 取得 `76x48` 首帧并编码 `1` 帧/`692` 字节；`share-worker-smoke.py` 验证 macOS worker 心跳 `1 -> 2`。

## 下一阶段

1. 保持 OpenH264 两级媒体路径作为稳定基线；硬件编码只在包体、签名和跨平台收益明确后另行评估。
2. 完成 Windows SendInput/安全桌面、macOS CGEvent/TCC、Linux X11/Wayland 的逐平台输入验收。
3. 用真实安装包验证系统屏幕录制、辅助功能权限、升级路径和回滚。
4. 执行长稳、弱网、ICE 换路、首帧、CPU、延迟和崩溃恢复门槛测试。
