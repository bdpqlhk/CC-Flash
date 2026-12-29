# 更新日志 · Changelog

本项目的所有正式版本都会在 [GitHub Releases](https://github.com/bdpqlhk/CC-Flash/releases) 发布完整说明；
逐日的开发过程记录见 [docs/整个过程历史改动记录_*](./docs/) 系列文档。

本文件只保留**最近版本的摘要索引**，便于快速了解演进节奏。

## 最近版本

### 2026-12-29 v1.3.3.5 共享能力包改由被控端自愈，移除发起端本地下载

本版最大变化：修复填码直连/可信连接时同时弹出「共享 worker 启动失败：未安装共享能力包」与「正在下载共享能力包…」双 toast 的问题——共享引擎能力包必须装在拉起共享 worker 的被控端（宿主），现改由宿主在批准连接前按需自愈安装，发起端不再下载自己的引擎包。

- 🖥 **共享能力包改由被控端自愈**：宿主在批准填码直连/可信连接前检查共享引擎能力包，缺失则自动下载安装（进度经宿主组件进度提示可见）；准备失败回滚待批并返回「被控端共享能力包准备失败：…」可读原因；连接码请求超时放宽（宿主 60s / 前端 IPC 75s）覆盖首次下载。
- 🔌 **发起端移除本地引擎包门控**：共享 worker 只在被控端拉起，发起端不再检测/下载自己的引擎包；对旧版宿主（≤v1.3.3.4）返回的 `worker-start-failed` +「共享能力包」报错，发起端改为提示「对方设备未安装共享能力包：请在对方设备上准备组件（手机投屏页可下载）或升级对方设备到最新版后重试」。
- 🧹 **依赖审计收尾**：advisory-db#3841 已合并（RUSTSEC-2026-0724 patched 含 zbus 5.19.1），移除 `src-tauri/deny.toml` 临时忽略。
- ✅ 门禁：`cargo test` 主库 325 项（dist-full 329 项）/ 引擎 35 项（1 忽略）· `node --test` 174 项 · check-docs。

### 2026-12-28 v1.3.3.4 填码直连/可信连接补引擎能力包前置门控

本版最大变化：修复填码直连与可信设备连接绕过引擎能力包前置门控的问题——此前会话创建后才报「未安装共享能力包」，现在提交前检测缺失、自动下载并续连。

- 🖥 **连接前自动备齐共享能力包**：填码直连与可信设备连接提交前检测 `share-desktop` 引擎组件，缺失时自动下载（进度经全局组件进度提示展示），装完自动续连；检测失败不阻断连接（交给后端原有报错）；浏览器预览不受影响。
- 📖 **文档版本标注同步**：保姆级使用说明（主版/UU 版）资产示例与版本标注更新为 v1.3.3.4。
- 🛠 **发版脚本加固**：旧版本残留门禁对版本号做正则转义（修复 CSS `1.33333rem` 被误判为 `1.3.3.3` 的假红）；失败回滚改为按运行前快照恢复被改写文件（不再抹掉未提交的文档修改）；引擎时序门禁修正上一 tag 读取（去掉重复的 `v` 前缀）；Release 说明模板补传上一版本占位。
- ✅ 门禁：`cargo test` 主库 324 项（dist-full 328 项）/ 引擎 35 项（1 忽略）· `node --test` 174 项 · check-docs。

### 2026-12-25 v1.3.3.2 组件按需下载 + 报错中文化 + 帧通道鉴权 + 12-25 全检批

本版最大变化：组件获取改为<b>功能触发按需下载</b>——点击查看画面、无线配对、鸿蒙连接、无线接收等功能入口时弹确认框，只列该功能缺的组件，确认后自动下载并继续操作（联网一次，之后离线可用）；取消首用自动下载，adb/hdc 调试工具严格使用应用下载的组件。同期完成 12-25 全检批（四域全量重读，13+ 处修复）与协议报错全中文化。

- 🧩 **组件功能触发确认框**：点功能入口弹框只列该功能缺的组件（勾选 + 体积 + 合计随勾选联动），「下载并继续」装完自动续做；单组件形态精简无勾选；诊断框附组件安装状态与安装日期，旧引擎英文报错经前端映射显示中文。
- 🖥 **投屏稳定性与安全**：帧通道读超时收敛（半发停滞不再挂死）；帧通道鉴权防本机进程注入伪帧；采集重启先释放已注入键鼠；鉴权拒绝不再被放大成会话终止。
- 🛠 **深检修复**：macOS 编码器像素格式类型宽度 UB 修复；鸿蒙视频桥静屏重发/观察快照生效、编码线程错误不再静默；服务生命周期 stop/start 代际重构、启动取消回收监听、退出收尾硬上限；聊天存储分层恢复；上传账本/缓存落盘失败回报；确认框与诊断交互按用户反馈两轮重设计。
- 🚀 **发版基建**：release.sh 引擎时序门禁 + 分相流程 + 回填确认脚本；CI 引擎 crate 门禁与 NSIS 模板预检；官网部署后置到 Release 公开后。

### 2026-12-22 v1.3.3.1 能力包懒加载架构 + 三遍全量深检修复批

本版最大变化：桌面共享/投屏的采集、编码、WebRTC 推流与输入注入拆入独立引擎进程（ccflash-engine），安装包从 9.5MB 瘦到 3.0~3.4MB，安卓 APK 亦为历史首次成功构建发布；重型组件（鸿蒙 4.1MB / AirPlay 1.7MB / 引擎 1.4MB）改为首次使用时从内置组件仓库按需下载（sha256 校验 + 原子落盘），一次下载后永久离线可用。同期完成三遍全量深检（mac/win 全功能点），36 处深检修复 + 发版过程 11 处实锤修复全部通过门禁验证。

- 🏗️ **能力包懒加载（架构级）**：workspace 拆分为主程序 + `ccflash-engine` 双成员；主程序与引擎经 stdio JSON 行协议（`protocol/` 单一事实来源）通信；共享重栈物理出主包，首用自动引导下载引擎，设备身份/信任判定留在主进程（引擎侧默认拒绝，经 trust 钩子注入放行）。
- 📱 **手机投屏三链路组件平台化**：鸿蒙（hosscrcpy + harmony-video-bridge）、iPhone 无线（AirPlay 接收器，四位 PIN、自定义接收名）、安卓（scrcpy-server 内嵌，USB 即插即用）；投屏宿主重构为多会话管理（manager/model 重写），组件损坏/缺失自动按需重下，投屏状态事件节流降噪（60fps 会话不再逐帧广播）。
- 🎛️ **桌面远控与 ESP32 键鼠**：远控键鼠注入需宿主批准租约（epoch 单调 + 安全桌面失败关闭 + 平台恢复自愈）；ESP32-BLE-HID 硬件桥固件入库（滚轮 12 计数 / 灵敏度 1.3 实调参数），iPhone 免越狱远控链路打通。
- 🎙️ **语音转写（讯飞大模型版）**：输入框麦克风流式听写，中英混说；密钥只存电脑端或云端 Key 代理（`cloud-proxy/`，Flask），本机凭证优先、无凭证可配云端回退。
- 🔍 **扫码与识别**：图片右键/长按识别二维码一键复制；手机浏览器扫码支持二维码 + 文字 OCR（中英混合）双路；jsQR 按需加载不占首屏。
- 🐞 **三遍全量深检修复批（36 处）**：共享中显示器热插拔/编码器故障后自动恢复（原冻结死会话）；控制中刷新页面即时续控（原失灵 30s）；Windows 安全桌面后远控自愈；慢网花屏窗口从 2s 缩到下一帧；悬浮码开关崩溃与隐藏小窗常驻耗电修复；未授权观看端不可再断他人远控画面；引擎并发首用互斥；4K 以上显示器"原画"档正常出画面；超长 SDP 不再中断推流。
- 🤖 **安卓 APK 历史首次构建发布**：默认特性集安卓直编打通（share 控制面 cfg 互补收口 5 处）；主 CI 恢复 android 编译门禁（与发版构建同参，覆盖此前的 E0317/E0308 历史悬案）。
- 🚀 **发版链路加固**：签名/公证失败降级告警不再阻断发布；移除 cancel-in-progress（25-30 分钟发布构建不再被连坐取消）；release-audit 每日巡检资产 allowlist；体积门禁收紧至懒加载形态基线（DMG≤4.5MB / EXE≤6.5MB）。
- ✅ 门禁：cargo test 302（src-tauri 273 + engine 29，14 ignored）· node --test 133 · clippy 三组合零警告 · check-docs / check-size · 发布资产实测：DMG 3.07/3.37MB、EXE 3.04MB、APK 8.74MB（体积门禁 DMG≤4.5MB / EXE≤6.5MB 全过）。

### 2026-12-11 v1.3.2.6 直发回执崩溃修复与设备卡布局批

本版最大变化：修复直发文件/文字后必现的「界面遇到一个问题」——文件其实已送达，崩溃发生在写回执那一刻（计数器被解构成 const 后自增，WKWebView 抛 `Attempted to assign to readonly property`）。

- 🐞 **直发回执崩溃**：回执/在途结果序号改由 `nextDirectReceiptSeq()` 统一分配，两处 `++` 全部替换并补回归测试；直发完成不再误报失败。
- 🎨 **设备卡全端重排**：收藏（上）/传输历史（下）纵向排列、与两行文本等高；卡片上下留白收窄、行距放宽；宽屏侧栏 200→224px；列表卡片描边/底色强化 + 右侧常显细滚动条；手机设备页卡片铺满宽度。
- ℹ️ **「附近设备」说明**：细线圆 i、点击弹 5 秒说明（离线 3 分钟隐藏 / 收藏常驻地址簿）、透明背景（修复嵌套 CSS 使重置规则从未命中、一直用 UA 灰底）、箭头光标、与文字间距约 5px。
- 🕘 **状态行**恢复「最后活跃 12-10 14:31」口径（侧栏加宽后单行完整显示）。
- ⌨️ **手动发送面板**跟随 visualViewport：手机键盘弹出时整块上移，输入框与发送按钮不再被键盘盖住。
- 🔢 **字数计数器**右移让开目标条的「切回本机共享」按钮。
- 🧪 **Debug 验证包**改用独立数据目录（`com.ccflash.app.debug`）：不再与正式包共用 discovery-id，避免同 id 双端口导致对端判「目标已更改」；正式包行为与体积不变。
- 📦 **拖拽目录兜底**：WKWebView 对 File 重定义 `webkitRelativePath` 失败时退回 `__ccRelPath`，整批拖入不再中断。
- 🚀 **发版链路**：`scripts/release.sh` 打 tag 前全量同步 README/docs/介绍页/官网版本串，并阻断旧版本残留。
- ✅ 门禁：cargo test 104（1 ignored）· node --test 88（前端）+ 15（scripts）· check-docs / check-size · Debug 包 13 项回归 PASS。

### 2026-12-10 v1.3.2.5 三轮全量深检修复与发版基建批

本版覆盖 v1.3.2.4 之后至今的全部改动。最大变化是**三轮全量深检 122 项修复**（六端全部功能点）与**发版基建加固**（体积门禁、ULMO 压缩、说明模版）。

- 🛡 **全量深检修复（122 项，P2 数十项/无 P0/P1 遗留）**：语音仅本机来源+全程超时；应用凭据/配置目录/Safari 数据纳入导出与悬浮球导入黑名单；剪贴板同步按端默认（桌面关/手机与浏览器开）与终态防重试；切共享目录重置文件基线（独立 dirEpoch，不牵连直发）；上传账本命中校验文件仍在；主题/明暗/自动昵称先读 pref 再写；favorites/clip/chat 落盘序号仲裁；扫码与语音页面隐藏/卸载即停采集；控制面单飞+缓存；网卡黑名单双侧对齐（含 veth）；批量上传 2000 上限三入口统一。
- 📦 **发版基建**：新增体积预算门禁（`check-size.sh` 接入巡检 workflow）；dmg 压缩改 **ULMO(LZMA)**，实测 2.90MB（较 UDBZ -15~21%，macOS 11+ 兼容）；Release 说明固定模版（CHANGELOG 条目自动成稿）。
- 📋 **交互补齐（重发批次）**：桌面「粘贴」双数据源（本机剪贴板为空时直接取共享剪贴板槽——手机回传的内容一键取用，不依赖桌面同步开关）；设备离线 **3 分钟**后自动从附近设备列表隐藏（ⓘ 悬停说明）；输入框有文字时显示清除叉号（语音按钮左侧，语音功能不受影响）；DMG 体积阈值按实测收紧至 3.3MB。
- 🧹 **代码卫生**：诊断计数按钮移除；tesseract 本地引擎移除（安装包 -17MB）；未用依赖（sha2/httpdate）与死代码（chatCount/selfRoleLabel/20 解构项/CSS 死规则 8+2/空媒体块）清零；文档口径全量对齐（同一局域网/剪贴板按端/语音仅桌面/云凭证统一文件/API 状态码/测试数）。
- ✅ 门禁：cargo clippy 0 / cargo test 104（1 ignored）/ node --test 101 / check-docs ✓ / check-size ✓；功能自测 12 项 ×3 遍全 PASS；三视口（320/390/1280）零溢出；ULMO dmg 实测 2.90MB。
- 📌 真机待验：NSImage 双风味粘贴、iOS 壳语音、悬浮码拖拽观感、Android 12+ 剪贴板轮询系统提示。

## 最近版本

### 2026-12-09 六遍全量深检修复批（工作树，未发版）

本批基于 v1.3.2.4 全量代码执行 6 遍顺序完整深检（服务端 16 模块 + 前端全量 + 脚本/CI + 六端），累计发现并修复 **76 项**（P2×20 / P3×56；无 P0/P1 遗留）。

- 🛡 **安全**：应用自身凭据/配置目录纳入导出与悬浮球导入黑名单（`.ccflash-*`、com.ccflash.app、`~/Library/Safari`）；语音端点强制本机来源（防局域网白嫖讯飞计费）；上传账本命中校验文件仍在/大小一致。
- 📋 **持久化与恢复**：chat_delete 锁内取号（防旧快照覆盖新消息）；剪贴板/文件事件 flush 同锁取号；设备昵称退出 flush；favorites 300ms 合并+写锁+无丢唤醒；主题/明暗与 auto-nick 先读 pref 再写（WKWebView 场景不重置）。
- ⚙️ **并发与资源**：语音全部 send/close 5s 超时；语音 getUserMedia 代际取消 + 页面隐藏/卸载停麦克风与摄像头；扫码 await 代际取消；control_status 单飞+缓存（防阻塞线程池耗尽）；async 首次读盘启动预热；upload_status stat 走 spawn_blocking；发现线程超时恢复置位 + 网卡黑名单两侧对齐。
- 🎨 **体验**：浏览器「粘贴即回传」门控修正（默认开真正生效）；删除恰好 5000 文件误报截断；二维码识别大小上限（防 OOM）；OCR 原尺寸重绘/429 与 401 专属提示；弹层配对框自动聚焦。
- 🤖 **Android**：移除多余 RECORD_AUDIO 权限；「用户主动停止服务」标记（onResume 不再无条件重启保活）。
- 📖 **文档**：README/docs/介绍页/官网「同一局域网」「剪贴板按端默认」「语音仅桌面 App」「云凭证统一文件」口径统一；API.md 表格与协议修正；发版说明模版固定化。
- ✅ 门禁：cargo clippy 0 / cargo test 104（1 ignored）/ node --test 101 / check-docs ✓ / check-size ✓；Debug 包全链路回归 12 项 ×N 全 PASS。
- 📌 真机待验：macOS 图片复制双风味粘贴（微信/访达）、iOS 壳语音、悬浮码拖拽观感。

### 2026-12-08 v1.3.2.4 · 云端文字识别 + 稳定性与体验深检修复批

- ☁️ **文字识别重构为百度智能云通用文字识别**（本版最大变化）：拍照图经本机服务代理调用（凭证只存电脑端 `~/.ccflash-cloud.json`(600，讯飞+百度统一管理) 或环境变量，绝不进前端/仓库）；未配置时扫码仍识别二维码并给出配置指引；识别需联网。中文精度显著优于本地引擎（样张对比：自测→精确命中）。
- 🗑 **tesseract 本地引擎移除**：安装包 **-17MB**（源资产实测 -16.5MB，发版产物差值以实际为准），OCR 字节全部移出客户端。
- 🛡 **全量六遍深查修复 44 项**（服务端安全/前端竞态/平台差异/发版链路 4 路专项 + 终局复核），P1×2（百度凭证错误脱敏、OCR 401 误清配对令牌）/ P2×7（移动端 10 个持久化点失效、OCR 无频控、body 闸旋钮错位、stop 超时 STOPPING 悬挂、并行测试 flaky、语音 stop 兜底、flush 同锁取号）/ P3×35（详见 git log）。
- 🗑 **共享文件删除三态合一**：底部唯一删除动作——删除所有 / 删除选中 / 删除全部（跨页选择语义明确）。
- 📛 **设备昵称后缀 A-Z → A-H**（已分配的旧后缀不变）。
- 🎨 **扫码入口双语义图标**（二维码点阵+文字行）；局域网 HTTP 自动降级系统相机拍照识别。
- 🖼 **macOS 图片复制重构为 NSImage 双风味**：剪贴板自动生成 TIFF/PNG/JPEG/BMP 等全部图像风味——微信/QQ/办公等所有应用均可粘贴出图片，Finder 可粘贴文件（修复"聊天图片复制大概率失败"）。
- 🖱 **悬浮码拖拽上传体验优化**：外环放大（150px）、拖拽模式窗口扩容（180×210）、淡入/缩放/弹性徽标过渡动画。
- 📣 **口径收尾**：悬浮码 caption 与故障诊断等剩余「同一 Wi-Fi」表述统一为「同一局域网」；README.en 同步。
- 📣 **口径统一**：README/官网/Intro/交互提示「同一个 Wi-Fi」→「同一局域网」（跨 Wi-Fi 也可以，自动扫描跨网段设备）。
- ✅ 门禁：cargo clippy 0 / cargo test 104 / node --test 101 / check-docs ✓ / 真机实测：iPhone 拍照 OCR 密集页文字提取 ✓、Android 浏览器消息互通 ✓。


### 2026-12-07 晚 · v1.3.2.3 重发补丁（全量六遍深查修复批 + OCR 引擎重构）

- ♻️ **OCR 引擎重构（本批追加）**：移除 tesseract 本地引擎（语言包 + wasm 核心源资产实测 **-16.5MB**，安装包为压缩格式、实际差值以发版产物实测为准），文字识别改走**百度智能云通用文字识别**——拍照图经本机服务代理调用（凭证只存电脑端 `~/.ccflash-baidu-ocr.json`(600) 或环境变量，绝不进前端/仓库）；未配置凭证时扫码仍识别二维码，文字识别给出配置指引（服务端回 503，不占用配对 401 通道）；识别需联网。中文精度显著优于 tesseract（自测样张对比）。

- 🛡 **六遍全量深查**（服务端安全 / 前端竞态 / 平台差异 / 发版链路 4 路专项 + 新增代码对抗 + 交叉复核），修复 **P0×2 / P1×3 / P2×12 / P3×16**。
- **P0×2**：① OCR 资产 URL 拼接把协议双斜杠折叠（OCR 全废，自审抓出）；② 剪贴板同步上行注入键名错位，TypeError 被吞导致方向整体失效且开关提示误导。
- **P1×3**：① 官网桌面下载文件名三段版本指向新 tag → 404，同步正则泛化 + 文件名断言进 check-docs/deploy-site 双门禁；② release.sh 版本正则硬编码 v1.3.2（发 v1.3.3+ 静默失效）→ 泛化 + 发布日期随版本同步；③ FORCE 重发「删旧 tag→推新 tag」窗口竞态致 CI 门禁假红（v1.3.2.3 重发实测）→ 根治：两脚本调序为「先 tag 后 main」+ check-docs 强制重拉 tags 重试。
- **P2×12**：语音代理 bounded channel + 讯飞连接 30s 超时（OOM 面）+ 音频帧 try_send 背压分级；扫码重入门禁（摄像头孤儿流）；聊天/文件 401 退避+短路；讯飞可用性缓存口径；OCR worker 失败重建；useToasts 第三参口径归一；Android 手机浏览器文件夹上传拦截；麦克风文案分平台；微信内置浏览器反馈跳转；壳 CSP 补 worker-src/wasm-unsafe-eval（随 tesseract 移除回退，不影响功能）；release.sh 找 run 按 workflow 过滤；EXIT trap 恢复文档文件。
- **P3×16**：release-notes 版本子串错配、index.lock 残留、监控超时误报、FORCE 恢复指引、CI NDK 版本对齐 27.2、scripts 15 个测试用例入 CI、语言包逐包解包、discovery-id 原子写、昵称占位符消毒（含历史条目）、讯飞错误脱敏、凭证读取 spawn_blocking、iOS capture/权限文案分流、HEIC 提示、capabilities 注释口径、blob URL 泄漏、符号链接锁键 canonical。
- ✅ 门禁：cargo clippy `-D warnings` **0** / cargo test **104** / node --test **101**（含 scripts 15 项首次入 CI）/ check-docs ✓ / 官网文件名断言 ✓；真机待验：iOS 扫码双路、Android 壳返回键、iOS 壳语音。


### 2026-12-07 v1.3.2.3（下载体验与交互优化 + 依赖安全修复）

- 🏷 **README 下载区重做**：下载量徽章（Shields.io，置顶）+ 版本/许可证/平台徽章；分平台下载表（dmg×2 / exe / APK 实际文件名）；macOS 一键安装脚本（自动识别芯片架构，经 `releases/latest` 重定向解析最新 tag，不依赖 api.github.com 免限流，发新版本零维护）。
- 🗑 **共享文件删除交互三态合一**：底部唯一删除动作——未选=「删除所有」/ 部分选中=「删除选中」/ 选中即全部=「删除全部」；消除全选时两枚等价红按钮并列的重复与误触；确认弹窗文案如实区分「全部 / 选中的」。
- 🔤 **设备昵称后缀**：自动后缀字母池 A-Z → A-H；已分配的旧后缀保持不变。
- 📷 **扫码入口修复**：手机浏览器局域网 HTTP 环境下摄像头 API 不可用（Secure-Context-only，原提示「请检查权限」误导且无解）→ 自动降级为「调系统相机拍照 → jsQR 识别」，内容照常填入输入框；HTTPS / localhost 环境仍为实时取景扫码；相册选图同样可识别。
- 🩹 **依赖安全**：serde_json 1.0.154 → 1.0.157（RUSTSEC-2026-0649 RawValue 反序列化校验缺失；本项目未使用 RawValue，零实际暴露）。
- 🔧 **发版基建**：修复官网下载链接 404（release.sh 版本替换截断）与 api-push.sh ROOT 未定义崩溃；release.sh 监控节改为只监控不发布（发布唯一入口 = workflow publish 作业，发布红线）；README 下载表文件名随发版自动同步。


### 2026-12-07 v1.3.2.2 重发（UI 修复批 + 发版基建加固）

- 🧩 **UI 修复批**（f8d47d6）：文件列表复选框遮挡修复；文件列表新增「删除所有」按钮；语音入口按端裁剪；摄像头扫码入口修复。
- 🛡 **发版基建**：release.yml 声明「发布红线」——草稿→正式的唯一入口是 publish 作业（desktop+android 双绿门禁 + 资产 allowlist 断言）；新增 Release 完整性巡检 workflow（每次 Release 构建结束 + 每日 cron 校验最新已公开 Release 资产完整性，缺 APK/桌面包即报红告警，只读不自动修改）。背景：2026-12-07 v1.3.2.2 首发时 android 作业因 GitHub 账户限额未启动，草稿被 Actions 之外的操作提前公开，线上曾出现缺 APK 的残缺"正式版"。
- 🔧 **release.sh 增强**：并入 docs/README 与官网版本同步（check-docs 门禁）、官网部署、CI 监控与 Release 说明自动写入。


### 2026-12-06 全量深度检查与修复批（已发版 v1.3.2.1）

- 🔍 **六路并行全量深查**（服务端 15 模块全文/App.vue 7,000 行/13+ composables/平台配置/跨层一致性，非仅本次改动），发现并修复：
- 🩹 **P0×2**：① `resetSessionState` 残留悬空引用 `loadingFiles`（B2 拆分迁移遗漏）→ 移动 App 的停止/重启/重试服务三路径必抛 ReferenceError 且 `mobileControlBusy` 永久卡死——修复：useFiles 导出 `resetFilesInflight()`（互斥标志+节流定时器一并复位），App.vue 改走钩子；onUnmounted 的 `filesThrottleTimer` 悬空同步清除。② 语音结果契约断裂——服务端原样转发讯飞大模型版帧而前端按旧听写格式解析，转写永不回填 → `useXfyunVoice` 重写：按 `data.cn.st.rt`/`msg_type` 解析、type 0 句确定/type 1 中间、committed+interim 组装。
- 🩹 **P1×5**：语音 WS 补齐四层防护（并发闸限 2=每连接一个计费会话/单来源槽位/64KiB 限幅/停服 kick+30s 空闲看门狗）；讯飞 Ping 显式回 Pong（tokio-tungstenite 不自动回，不回则网关静默关闭会话——此前"静默无响应"的另一半根因）；`useXfyunVoice` 走 `apiBase`+`voiceWsUrl()`（壳内 origin 不是服务端口，此前壳内整链坏死）；听写状态机（starting 互斥防双击、CONNECTING 期停止可取消、握手失败释放麦克风并提示）；discovery v6 收包线程补 CANCEL 检查（停服泄漏线程+socket，重启后双份处理）。
- 🔧 **P2×8**：chat_delete 序列化移出锁（对齐 P2-1 纪律）；`flush_persistents` 补 file-events/clip 的落盘序号协调（停服窗口数据回退）；stop 超时路径恢复 `DISCOVERY_CANCEL`（设备发现静默失效自愈）；detectFileQr 令牌先于早返回（非图片菜单不再错挂旧图片识别结果）；移除 `knownFileNames` 死代码；Cargo 注释协议纠正（hmac-sha256→HmacSHA1）；语音/识别错误提示可操作化（麦克风权限→系统设置路径）；**CI 测试 glob 修正**（`src/*.test.js` + `src/app/*.test.js` 显式列出——此前 src/app/ 子目录测试 CI 静默不跑，正是两个 P0 入库的盲区）。
- 🩹 **追加修复（同一批）**：崩溃自检死代码改真实实现——持久化运行标记（启动写 `~/.ccflash-running-mark`、干净停服清除、异常退出残留 → 下次启动告警"上次可能未正常退出"）；原 LAST_EXIT_CLEAN 内存态标志为死代码且 stop 超时路径语义颠倒（未停成反标"干净"）已一并移除；stop 超时路径补 `DISCOVERY_CANCEL` 恢复（设备发现静默失效自愈）；`voice_status` 走 contracts.rs 类型化 `VoiceStatus` 契约（消除手写 json! 键名）+ 防漂移测试覆盖 VoiceStatus 全字段 + useXfyunVoice.js 消费点核对；麦克风失败分档提示（非安全上下文 HTTP ≠ 权限拒绝，提示语可操作化）。
- 📌 **延后项（设计级，不阻塞）**：TOFU fe80→IPv4 迁移口子收紧（需迁移确认协议，收紧会破坏双栈设备合法迁移）、IPv6 /64 聚合限流语义、CGNAT 网段扫描、restore_cached_devices 重设计、崩溃自检持久化标记、上传队列抽取。语音链路 [voice] 帧级调试日志暂留（新功能排障期，稳定后移除）。
- ✅ 门禁：`cargo test` **104 过**（含真转写回归）/ clippy **0** / `node --test` **85/85** / build ✓；三轮自测 p1/p2/p3 **0 失败**、八档 UX **19/19**、瘦身三遍到地板，终版 DMG 见流水线。


### 2026-12-06 讯飞实时语音转写接入（工作树，未发版，已配凭证待真机核验）

- 🎙 **语音输入接入讯飞「实时语音转写（大模型版）」**（用户实际开通的服务，5 小时免费额度，中英+202 方言免切）：语音入口优先走讯飞流式识别，服务未配置凭证时**自动回落现有 Web Speech**，入口与交互不变。架构为服务端代理——浏览器采集 16k/16bit/单声道 PCM（二进制直传，实时节奏）→ 本机服务新增 `/api/voice/iat` WebSocket（`src-tauri/src/server/voice.rs`）→ 讯飞 `wss://office-api-ast-dx.iflyaisol.com/ast/communicate/v1` → 结果实时回填输入框。协议要点：握手 query 携带 appId/accessKeyId/utc/lang=autodialect/audio_encode=pcm_s16le/samplerate=16000 + **HmacSHA1 签名**（参数升序、键值 urlencode、"k=v&" 拼接去尾 &、accessKeySecret 签名后 base64）；音频二进制直传（推荐 40ms/1280B）；结束发文本 `{"end":true}`；结果帧含 data.cn.st.rt（type 0=确定 1=中间）与 data.ls（末帧）。
- 🔐 **凭证安全**：凭证只存服务端——环境变量优先或本机文件 `~/.ccflash-xfyun.json`（权限 600，桌面主通道，热读取免重启），**绝不进前端分发物**；未配置时 `/api/voice/iat` 回 `not_configured`。**鉴权失败自动回落** Web Speech（不卡错误提示）。
- 🩺 **过程中修复的 P0**：tokio-tungstenite 的 rustls-tls-webpki-roots 特性不带加密 provider → 首次 TLS 握手 panic → **整个 App 闪退**（panic=abort）。修复：显式启用 ring provider + 进程级 install_default。
- 💓 **心跳关键修复**：讯飞网关会发 WS Ping，tokio-tungstenite **不自动回 Pong**——不回则网关"正常关闭"会话（无错误帧的静默断开）。下行任务显式回 Pong。
- 📦 **依赖**：`hmac 0.12`/`sha1 0.10`/`base64 0.22`/`httpdate 1`/`rustls 0.23`(ring) + tokio-tungstenite 升主依赖（启用 rustls-tls-webpki-roots）。**体积代价**：binary +~800KB（TLS 栈），DMG 终版 3,500,802 B。
- 🧪 **新增真转写回归测试**（`debug_xfyun_roundtrip`）：真实凭证+合成语音→讯飞→断言转写非空（首个运行已验证全链路：started+完整转写"你好，世界这是讯飞语音识别测试。"）；反复异常会话触发讯飞侧并发/风控时网关静默关闭——该环境条件下测试跳过而非失败。
- ✅ 门禁：`cargo test` **104 过**（含真转写回归）/ clippy 0 / node **85/85** / build ✓；三轮自测 0 失败、UX 19/19。**待真机核验**：真机点语音按钮说话（转写出字、停止收尾）。
- 📌 **排障记录**（同批珍贵经验）：① 讯飞"apikey not found"=截图转写错位（APIKey 第 8/9 位转置），官方算法对照实验证明实现正确；② 静默关闭需区分：网关鉴权 401（key 错）vs 会话建立后静默（服务未开通/并发占用/未回 Pong）；③ afconvert WAV 含 FLLR 填充块，PCM 切片按 data 块标记定位（固定 44/4098 偏移不可靠）；④ 讯飞只在语句结束（status:2/end）后返回最终结果，流式中只有 type=1 中间帧。
- 🔐 **凭证安全**：凭证只存服务端——环境变量 `XFYUN_APP_ID/XFYUN_API_KEY/XFYUN_API_SECRET`（优先）或本机凭证文件 `~/.ccflash-xfyun.json`（`{"app_id","api_key","api_secret"}`，桌面 App 由 Finder 启动不继承 shell 环境，文件为主通道；权限 600），**绝不进前端分发物**；未配置时 `/api/voice/status` 返回 configured=false，`/api/voice/iat` 回 `not_configured`。**首接实测发现**：用户提供的 APIKey 被讯飞判 `apikey not found`（Rust 代理与 Python 官方算法对照实验结果一致——实现正确、凭证侧问题），鉴权失败已做体验兜底：自动标记凭证无效并回落 Web Speech，不卡错误提示。待用户在讯飞控制台逐字核对/重置 APIKey（确认应用 9bb81755 已开通语音听写流式版）。
- 🔧 **壳权限补齐**：macOS `Info.plist` 补 `NSMicrophoneUsageDescription`（无声明系统直接拦麦克风采集）；Android 清单补 `RECORD_AUDIO`。
- 📦 **依赖**：`hmac 0.12`/`sha2 0.10`/`base64 0.22`/`httpdate 1`（签名链）、`tokio-tungstenite` 升为**主依赖并启用 rustls-tls-webpki-roots**（wss 出站必须 TLS；rustls 纯 Rust 免系统 openssl，Linux CI 友好）。**体积代价**：binary 4,267,952 → 4,683,184 B（+415KB，TLS 栈），DMG 终版 3,230,637 B；换取真实可用的壳内语音输入（WKWebView 不提供 Web Speech，此前桌面壳内语音实际不可用）。
- ✅ 门禁：cargo check/clippy 0、`cargo test` **103 过/1 忽略**、`node --test` **85/85**、`npm run build` 通过；探针实测——未配置时 `/api/voice/status` 404→前端正确回落（xfyunOk=false、听写启动）、错误提示分档（权限/服务错误/静默收尾）；三轮自测 p1/p2/p3 **0 失败**、八档 UX **19/19**、终版 DMG **3,230,637 B**。**待凭证激活**：填入三凭证后真机点语音按钮实测转写链路（讯飞 wss 连通→出字→60s 会话收尾）。

### 2026-12-06 扫码入口与图中二维码识别（已发版 v1.3.2.1）

- 📱 **扫码入口裁剪**：输入框内右侧的扫码入口改为**仅手机浏览器**显示（`!isDesktop && touchOnly`——无壳触屏设备）；桌面壳/手机 App/桌面浏览器不再显示（桌面与手机 App 有更直接的连接方式）。
- 🎨 **扫码图标更换**：原"二维码方块"图标语义不清（像二维码本身不像"扫码"），换为通用**扫描框**图标（四角框 + 中线）。
- 🔍 **识别图中二维码（新功能，桌面端 + 手机 App）**：文件卡片右键菜单（桌面）与长按操作面板（手机 App）对**图片文件**后台识别二维码——命中才显示"识别图中二维码"菜单项（定位文件之后），点击提取内容并复制，提示"二维码内容已复制"；未命中/非图片不显示，不打扰。解码用 **jsQR（新增依赖，MIT，1.4.0）**，动态 import 按需加载（独立 chunk 130KB 不进主包，浏览器端与未识别会话零加载）；识别范围限位图扩展名（png/jpg/webp/gif/bmp），超大图先等比缩到 1200px 再解；菜单快速开关/换文件用竞态令牌，慢解码不覆盖新菜单。
- 🧷 **端上细节**：识别仅桌面壳与手机 App 触发（浏览器端不下载不解码）；下载走与预览同源的票据/Pin 链路，配对保护文件识别不出时菜单项不出现。
- ✅ 门禁：`node --test` **85/85**、`npm run build` ✓、`cargo test` **103 过/1 忽略**、clippy 0；探针实测：桌面浏览器扫码入口=0/语音=1，手机浏览器扫码入口=1 且图标=扫描框，jsQR 真解码提取 `https://…` 数据 ✓、坏图返回 null ✓、扩展名门控 ✓；三轮自测 p1/p2/p3 **0 失败**、八档 UX **19/19**、终版 DMG **3,014,351 B**（+90KB 为 jsQR 按需 chunk）。

### 2026-12-06 架构优化（已发版 v1.3.2.1）

- 🧱 **类型化契约**：服务端新增 `server/contracts.rs`（`ServiceSnapshot`/`FrontendConfig`/`PollIntervals`/`InfoResponse`/`ControlStatusResponse`/`CommandResult`，serde camelCase 单一序列化口径，`ServicePhase` 三态补上优雅停服可观测语义），`chat.rs`/`pin.rs`/`runtime.rs` 的手写 `json!` 字面量全部改为类型化结构，`service_snapshot()` 成为状态快照唯一来源；前端新增 `src/contracts/runtime.js` 运行时归一化器（坏类型走安全默认值，新字段原样透传）。
- 🗂 **模块注册表 + 视图路由 + 生命周期**：`src/modules/`（视图 id/旧入口别名/环境可用性单点登记，重复与别名冲突启动期即抛错）、`src/app/useViewRouter.js`（setView 语义单源：切换联动/已读标记/草稿高度）、`src/app/createLifecycle.js`（监听器与定时器统一登记、卸载逆序清理、disposed 安全）。
- 🔀 **WS 事件总线**：新增 `src/ws-bus.js` 注册制分发（`on(type, handler)`，单处理器异常互不阻断、错误落诊断），App.vue 的 `ws.onmessage` 7 分支 if-else 链收缩为 3 行 emit + 10 个注册处理器（含 `ws:open` 重连补拉），逐分支语义等价。
- 🪟 **弹层注册表**：新增 `src/app/layers.js`——Esc 关闭顺序（22 层）与 chatCovered 遮挡判定（19 项并列）**合并为同一张表**，新弹层登记点从 2 处变 1 处；漏登记 `coversChat` 默认按"遮住"处理（宁保留未读不误清）；文件面板窄/宽语义用函数型 coversChat 精确保留；Esc 顺序与旧实现逐分支等价。
- 💬 **聊天域拆分（B1，读/写分离）**：读侧新增 `src/app/useSeenWatermark.js`（未读计数/追平已读/条件化标已读单源，弹层遮挡/页面隐藏/失焦/上翻四重守卫，visibility/hasFocus 可注入）；写侧新增 `src/app/useChat.js`（loadChat 110 行逻辑逐字迁入：断线恢复/水位过滤/签名去重/滚动跟随、clearChatDisplay、chat:new·changed 注册、在途互斥与 2s 失败补拉）——聊天读/写两侧首次分离，App.vue 7,160→7,039 行。跨域状态（sessionEpoch/断网恢复标志）以 getter 对注入规避闭包捕获，消息三 ref（chatMsgs/chatCount/clearedTs）回归 App.vue 所有、以可写引用注入（与 fileEvents 同模式），打破水位↔装载的循环依赖。
- 📂 **文件列表读侧拆分（B2）**：新增 `src/app/useFiles.js`——loadFiles 全逻辑逐字迁入（800ms 合并节流/手动刷新转圈/签名去重/远端文件→时间线卡片派生含 1.5s 自传复核/删除同步含截断规则/分页回收/选中清理/失败 2s 补拉）+ `resetFileBaseline()` 会话重置钩子。上传队列（uploads/XHR 工作流，与分享票据/配对暂停/唤醒锁深度耦合）仍归 App.vue 如实标注为 B2 残留。App.vue 7,039→**6,923 行**（自 A 组起累计 -1,237 行）。
- 🧪 **契约防漂移**：新增 `src/contracts-sync.test.js`——解析 `contracts.rs` 字段与快照清单强相等（字段增删即红，强制有意识的契约变更+前端核对），并断言 `runtime.js` 覆盖 ServiceSnapshot/CommandResult 全字段、`ServicePhase` 枚举与前端 PHASES 白名单一致。
- 🏷 **端能力命名表（B4）**：新增 `src/capabilities.js`——`deriveCapabilities()` 把环境判别布尔命名成能力语义（clipboardSync/desktopPlugins/discovery/desktopShell/qrPetWindow），功能代码查表不再散写复合布尔；剪贴板同步簇 2 处复合门控先行迁移，其余按增量策略（复合式 ≥2 次才迁，单变量布局类保留）。+5 单测。
- 🔄 **服务端生命周期聚合（B3 批次一+二，完成）**：批次一把 `runtime.rs` 的 `STOPPING`/`STOP_IN_FLIGHT`/`LAST_PREFERRED_PORT` 三个散 static 收拢为单点 `LifecycleState`（访问走 `stopping()`/`stop_in_flight()` 访问器，diagnostics/transfer 6 处跨模块调用点机械改名）；批次二把原 `ws.rs` 的 `PORT` 收拢为 `service_port()` 访问器（runtime 写 + discovery 5 读 + 服务快照统一口径）——调用面与存储解耦，后续换 `Arc<ServerState>` 注入只动 runtime.rs 内部。`PEER_CONN` 为函数内自持单点、`running_slot` 已是访问器形态，维持原状。
- ✅ 门禁：`cargo test` **103 过/1 忽略**、clippy 0、`node --test` **85/85**（新增 ws-bus 5 / layers 8 / contracts-sync 4 / seen-watermark 6 / capabilities 5 等）、`npm run build` 通过；三轮自测 p1/p2/p3 **0 失败**、八档 UX **19/19**、产物瘦身三遍到地板（卷图标候选 29,773B > 原版 9,606B 不替换；UDZO 3,502,866 > UDBZ 2,924,434 维持 UDBZ），release 冒烟通过，终版 DMG **2,924,434 B**。

### 2026-12-05 晚（已发版 v1.3.2）

- 🖼 **安装窗**：窗口 560×420 → **640×480**、图标 104 → **128pt**、背景按新尺寸重出（1280×960 @144DPI，说明文字矢量重绘）；修复 macOS 15 下 Finder 不再持久化 `.DS_Store` 导致安装窗回到默认布局的问题——改为构建期直接写 `.DS_Store`（`scripts/vendor` 内置 MIT 许可的 `ds_store`/`mac_alias`，模板 `dmg-assets/ds-store-template`），`verify-dmg.sh` 增加布局校验。**图标边缘优化（12-06 终版）**：以原 icns 成员为画布分档锐化（256px r1.6/p95、512 r2.2/p85、128 r1.2/p75、64/32 递减、16 不锐化，仅动 RGB、alpha 不动，全套 9 成员、去 512px 冗余 ic14）——期间验证了 `assets/brand/ccflash-logo-1024.png` 母版路线并否决（合成白底口径仅 186 vs 原成员 722，母版本身更软）；关闭 QuickLook 预览。系统渲染器（NSImage）同口径复测 **722.7→905.6**（@256）、**441.0→543.1**（@192），安装窗截图同口径 **561.4→667.8**；4 倍放大轮廓更紧、无光晕。icns 114KB→331KB、DMG ≈2.8MB。
- 🎛 **桌面消息发送页**：设备入口图标替换为用户提供的绿色风车图（按原图去白底、保留原色，不重绘），按钮放大（30px 高 / 13.5px 字 / 17px 图标）；输入框**内部最右侧**新增语音输入与扫码入口（语音走 Web Speech API、不支持时明确提示；扫码打开本机二维码），文字区内边距避让。三遍自测发现并修复两处语音边界：听写过程中手动编辑输入框不再被识别结果覆盖（自动重定起点）；`no-speech`/`aborted` 静默结束不再误报"识别失败"（仅权限类错误提示），fake-SR 动态测试 12/12。**风车图深度优化（12-06）**：旧版去白底误用 `alpha=1-min(R,G,B)/255`（只对黑色剪影成立），彩色图形 49% 像素沦为半透明导致发糊；改从用户原图 78×88 正规抠底（边界洪泛去白 + 边缘带按内部色反推 alpha 并反预乘），按 17px 实际显示尺寸定制瓣缝宽度（腐蚀 1px），生成 17px 的 4 倍整数 68px 资产；半透明占比 49%→20%，17px 显示模拟瓣缝清晰可辨，真实壳 8 倍放大复核。
- 🔴 **收起侧栏**：有未读消息时只显示小红点（不再显示数量）；展开侧栏与移动底栏仍保留数字角标。
- ✅ 门禁：`cargo test` 98 过/1 忽略、clippy 0、`node --test` 40/40、`npm run build` 通过；dev 900/1280/393 与 release 冒烟、DMG 挂载截图核对。

### 2026-12-05（已发版 v1.3.2，未签名正式版）

- 🧱 **结构手术**：`server.rs` 12,824 行拆为 238 行壳 + 13 个功能域模块（transfer/chat/discovery/pin/ws/runtime/paths/clipboard/diagnostics/commands/assets/tests）；`App.vue` 8,282 → 7,162 行，抽出 13 个 composable（主题/日志/剪贴板/手动发送/传输历史/昵称/Markdown/配对码/唤醒锁/二维码/介绍页/Toast/更新）；`api.rs` 更名 `transfer.rs`。
- 🧪 **发现可测化**：发现报文解析与 TOFU 拒绝级联抽成纯函数，新增 18 个对抗单测（抢注/令牌降级/跨 IP 迁移/防驱逐/端口与清洗），登记段行为不变。
- 🩹 **修复**：gzip 压缩破坏流式下载（浏览器下载/预览被取消）——压缩谓词排除带 `Content-Disposition` 的响应；composable 重构遗留的 3 处未导出标识符引用（剪贴板基线、传输历史定时器、storage 监听）；剪贴板读取契约改为始终返回字符串；悬浮球批量导入除零；设备昵称缓存改 LRU + 旧格式兼容；日志时间戳补毫秒；clippy 伪 dead 告警；文件抽屉与二维码浮层的 Esc 关闭顺序。
- 🔧 工程：修复 `release.sh` 未加载 `scripts/guard-common.sh` 导致的发版中断（`SECRET_CONTENT_RE: unbound variable`）。
- ✅ 门禁：`cargo test` **99（98 过 / 1 忽略）**、clippy **0**、`node --test` **40/40**、`npm run build` 通过；三轮自测 **177 项**、八档 UX **19/19**、端上交互深审 **28/28**、新代码专项 22×3、拖拽/粘贴 5×3；产物瘦身 3 遍（binary 4,268,032 B，DMG UDBZ 2,632,634 B）。

### 2026-12-04（含于 v1.3.2）

- ⚡ **行为质量优化**：引入 `tower-http` gzip（文本响应压缩；下载/预览流式体在 12-05 修复为不压缩）、日志环 warn/普通双 FIFO + 丢弃计数、429 `Retry-After`、Vue 全局错误边界、并发闸水位巡检、CSS 拆为十个模块、崩溃恢复自检、协议能力协商（`PROTO_VERSION`）。
- 🧭 **架构审计收尾**：主题初始决策单源 `decideInitialTheme`、偏好根目录 `ui_pref_dir` 注入 + `schemaVersion` 迁移管线、闸值收敛 `config.rs`（13 项）、Esc 弹层顺序表、CSP 评估结论落档。
- 🔐 **工程**：`cargo-deny` 依赖审计、`npm audit`、CI 增加 macOS/Windows 编译矩阵与 Linux 构建门禁；新增 `deny.toml`。
- ✅ 当轮 `cargo test` 72+ 项全过、clippy 0、前端构建通过。

### 2026-12-03（已发版 v1.3.1.5，未签名正式版）

- 🏠 **桌面品牌区官网入口**：侧栏顶部「Logo + CC Flash」整体可点击，直接打开官网 `https://ccflashv5.github.io/`；右侧「介绍」按钮仍打开应用内介绍页；收起侧栏后 Logo 仍可点击。
- 🔧 CI 未签名包继续按正式 Release 发布（不标记 prerelease），仅保留 macOS/Windows 首次打开提示。
- 🧩 **多选布局修复**：多选时隐藏收藏/历史，右侧完整让给勾选框，不再重叠；勾选/取消与整行发送入口正常。
- 📏 **状态行统一**：在线状态去掉「可发送」，仅显示「在线」；收藏/历史图标与状态文字垂直居中对齐。
- 🌐 **官网 logo/标签图标保持最新品牌 logo**：官网页面与使用说明页的页头/页脚/顶栏 logo、favicon 统一用 `logo-v20261130.png`（开发中短暂试用的 emoji 图标已撤销并清理资产）。
- 📋 **浏览器文件卡「预览」后增加「下载」，下载后卡片置灰**；分享/复制出来的链接只有纯地址（开启访问码时为一次性票据链接），不再附带提示文案。
- 📱 **手机文件页刷新动效**：顶栏刷新按钮点击后旋转，刷新完成自动停止（与桌面 tx-mini 同款动效）。
- 🧹 **二维码弹窗瘦身**：移除「请确保在同一 Wi-Fi 下打开…」提示行及无引用的 TIP_QR 常量与样式。
- ✅ 品牌入口专项 3 轮 30/30；多选与状态行专项验证通过；复制/刷新专项 3 轮全过（剪贴板 image/png 与下载链接断言）；官网 logo 替换产物验证 3 轮 21/21；`npm run build`、`node --test` 33/33、`cargo test` 72/72 通过。

### 2026-12-03（已发版 v1.3.1.4，未签名正式版）

- 🛰 **附近设备体验修复**：列表改为收藏置顶 → 在线优先 → 昵称/ID 稳定排序，移除 `last_seen` 排序键，修复心跳刷新导致的设备位置频繁变化；窄屏/收起侧栏「设备」入口显示当前台数，0 台不显示。
- 📝 **设备名单行显示**：超长名称单行省略号 + `title` 全名；桌面设备栏把收藏/历史移到状态行右侧，名称可用宽度 99→129px、行高 62→47px；触屏保留 28px 热区与 62px 行高；移动设备页同步单行。
- 📱 **手机 App 发送页**：底部输入框占位文案垂直居中（38px 高、上下 7px、行高 22px）。
- 🔳 **品牌二维码**：弹窗/悬浮球/介绍页统一为 H 级纠错 + 440px + 中央白色圆角块 + CC Flash logo；官网演示码同步，压缩 28,373→8,204 B 且逐像素一致。
- 🌐 官网版本、四个下载链接、体积与发布日期更新到 v1.3.1.4。
- 🔧 未签名包恢复按正式 Release 发布（不再自动标记 prerelease，与旧流程一致）；仍保留 macOS/Windows 首次打开提示。
- ✅ 全功能 3 轮 177/177、新增专项 3 轮 135/135、设备名单行 3 轮 33/33、发现链路 3 轮 18/18、官网 3 轮 60/60、UX 19/19；`cargo test` 72/72、clippy 0、`node --test` 33/33；DMG 瘦身 3 遍 UDBZ 2,599,050 B。

### 2026-12-03（已发版 v1.3.1.3，prerelease/未签名）

- 🔒 全仓六轮深度审查与健壮性修复：确认 7 项 P1、约 20 项 P2，全部代码级修复。TOFU 跨 IP 迁移要求持久化 token；回拨探测原子占位 + 8 路配额 + 端口抖动不重置；下载 canonical 名 + nosniff 修复符号链接 inline XSS；IPv6 `%zone` 直发与分享地址；上传队列 401 暂停/恢复；iOS Safari 令牌下载保留用户激活。
- 🛰 **默认自动 /16 全量扫描**：移除「CC设置 → 跨网段扫描」与 CIDR 配置，自动扫描本机所在 /16（覆盖同 LAN 不同 VLAN）与历史设备 /24；单飞，200 台/批、批间 100ms。单轮 /16 实测约 **5 分钟**（约 6.5 万主机 × 4 个发现端口，逐地址 `sendto` 的内核路由/邻居开销），因此大网段自动扫描间隔设为 **30 分钟** 控制占空比，手动刷新不受该间隔限制；实测自动发现本机 /22 之外的 `10.161.18.46` 并回拨成功。
- 🖥 平台：Windows socket2 双栈、macOS 双栈自检修复；Android 停止/启动同步保活服务；pet 窗 capability 最小化；退出先 stop 再 flush，补 peer-bindings/cache/favorites；过期 `.ccimport` staging 清理；分享票据 generation 锁内校验；`devices:changed` 真正广播（修复误写成自我递归导致每秒空转线程且事件永不发出）；发现日志不再被已绑定设备 3s 心跳的伪「换址」刷屏；`/16` 探测 socket 改非阻塞，避免 ARP 队列满时整轮卡死。
- 🧹 工程：api-push 增加 main 分支与二进制密钥扫描；Gradle SHA-256；LaunchAgent 迁移；DMG 图标失败即失败；iOS 实验 ATS 收窄；移除含本机路径的 diagram 元数据；CI 增加 macOS/Windows 编译与前端单测门禁。
- ✅ 全功能自测 3 遍（run-selftest 各 3 轮 p1/p2/p3 全 0，共 177 项）+ 发现专项 3 轮 40/40（地址簿、单播/短代码探测、WS `devices:changed`/`presence`、bye 清理）+ 产物瘦身 3 遍（DMG UDBZ 2,598,104 B < UDZO 3,193,927 B；卷图标原版 9,606 B 最优；安装窗 background 7,294 B / doc-icon 4,355 B；应用二进制 4,234,752 B）+ p4 八档视口 3 遍 19/19。`cargo test` 72/72、clippy 0、`node --test` 全通过；真实网络手动 /16 扫描实测约 294s、服务全程可用，符号链接 PoC 由 inline 变 attachment，正常预览不回归。

### 2026-12-02 晚（开发中，未发版）

> 2026-12-03 已移除手动 CIDR 设置，改为默认自动 /16 扫描；以下为当时的实现记录。

- 🛰 **自定义跨网段扫描**：桌面「CC设置 → 跨网段扫描」与手机 App 设置页可手动填写内网 IPv4 CIDR（每行一个，最多 8 段、单段 ≤/16；重叠/相邻网段合并后合计 ≤131068 个地址；公网/回环/169.254 拒绝）。自动推断不到的 VLAN 也能找到设备：保存即扫一轮，之后上一轮结束后间隔 300 秒复扫，也可点「立即扫描」；50 台/批、批间 1.5 秒，停止服务、端口变化或改配置会尽快中止当前轮。
- 🔒 配置读写只走应用内 Tauri 命令，不注册 HTTP 配置端点；本机手动刷新可触发一轮扫描，非回环来源降级。发现日志只写「N 个自定义网段」，不把用户配置的内网 CIDR 下发给局域网设备。服务未启动/发现未就绪/socket/线程失败会返回明确原因，不再谎称已开始；相同配置再次保存不会打断正在跑的长扫描。
- 🩹 **健壮性修复**：配置读取前检查大小（>64KB 按损坏处理）、区分读取/解析失败；保存改为同步写盘并回传 `persisted`；列表/范围/代次一次快照，避免「旧范围 + 新代次」跑满整轮；pending 补扫不再被并发启动吞掉；启动前同步预检并创建 socket/probe，`Started` 才代表真的开始发；本机地址跳过并在进度中扣除；回包节流表超限时保留最新 128 条。
- 🖥 前端：读取未完成时禁用保存（防止空文本框清空已存配置）；有未保存修改时禁用「立即扫描」；每 5 秒轮询按值比较、不覆盖草稿、旧响应不覆盖新状态；移动壳输入框 16px（iOS 聚焦不缩放），禁用态有视觉反馈。
- ✅ 门禁（3 轮）：`cargo check` 通过；`cargo test` **73/73**（新增 4 条）；`cargo clippy --lib -- -D warnings` 0 警告；`npm run build` 通过；Playwright 桌面/移动/预览 **32/32**。真实环境验证：重叠配置合并 254 个地址、尾部空斜杠/超大字面被拒、发现日志脱敏、含本机地址时按「255 计划 − 1 本机 = 254」计数、损坏/超大/1000 条无效配置分别给出明确告警。

### 2026-12-02（已发版 v1.3.1.2，prerelease/未签名）

- 🖥 **附近设备名称完整展示**：桌面设备栏名称由单行省略改为最多 3 行、手机设备页 2 行，20 字符昵称不再被截断。
- 🤖 **Android 本地网络权限误报修复**：仅在 Android 17+（API 37）申请 `ACCESS_LOCAL_NETWORK`，Android 16 及以下不再申请（此前会被系统直接判 DENIED，装完即误报“未授予本地网络权限”）；与通知权限分开申请，真实拒绝时改为可“去设置”的弹窗。
- 🏷 **自动昵称后缀改为 A-Z**：`设备名-随机字母`（如 `Xiaomi 17 Pro Max-O`），设备名上限 15→18 字；旧数字后缀自动迁移，手动昵称优先不变。
- 📦 **安装包继续瘦身**：`icon.icns` 349,479→114,316 B（−67.3%）、卷图标 26,112→9,606 B（−63.2%），最终 DMG 约 2.59 MB（UDBZ）。
- 🔎 附近设备发现增强（参考 LocalSend 1.19 设计）：**默认自动网段扫描**——不加设置项，后端自动推断本机网卡真实子网 + peer-cache/地址簿历史设备所在 /24（最多 8 段、每段 ≤1024 地址、排除 169.254），**分级发现**只在组播/广播/单播心跳 1s 零确认时才扫（自动扫描 60s 最小间隔），解决企业多 VLAN 下电脑与手机互相看不到的问题；真实环境实测启动后扫到另一 /24 的 Xiaomi 17 Pro。
- 📡 **宣告三连发**（0/500/2000ms）在启动、手动刷新、新网卡入组时触发；**确认制回拨**：新设备首次登记时本机向对方 `/api/devices` 发轻量 HTTP 探测，失败标为「无法连接」（橙色空心点），点卡片直接拦截并提示原因；**发现日志**（环形 200 条，随 `/api/devices` 下发最近 50 条）记录首次发现/换址/可达/不可达/扫描/探测/刷新/地址簿，诊断弹窗第 6 项按类型着色展示。
- ⭐ **手动地址簿**（`favorites.json`，≤32 条，`/api/control/favorites` 仅本机）：收藏设备 = 置顶 + 写入地址簿，之后永久参与单播探测；**`#短代码`**：诊断弹窗输入 `#251` 对本机每个 /24 前缀拼末段数字各探一次。
- 🛠 自测中修复 1 个 bug：大网段（/22）截 /24 时误用网段起始地址，推断出扫 `10.161.116.0/24` 而漏掉本机所在的 118 段；改为以本机/历史 IP 为锚点，加单测锁住。
- ✅ 门禁：`cargo check` 零警告；`cargo test` 63/63（新增 7 条）；`npm run build` 通过，前端产物 328.48 kB（低于改前 328.96 kB）；`node --test` 32/32。真实环境（macOS dev 版 + Playwright）验证 11 项通过，详见历史改动记录。
- 🔍 **第 8 轮全量三遍深查**（五路并行全读 ~28,000 行 → 逐条亲验 → 跨边界/六端矩阵/对抗裁决）：无 P0；**P1 ×2、P2 ×4、P3 ×23**，修复 27 条，6 条为设计决策不改（`panic=abort`、电池优化权限、浏览器端剪贴板默认关、`run_blocking` 超时语义、PIN 设置锁内落盘、Android `onDestroy` 停 Rust 服务需架构调整）。
- 🐛 **P1-2（本轮引入）** 移动壳收藏设备调 `POST /api/control/favorites` 必 403（`mobile_client_only()` 对移动构建的 `/api/control/*` 一律拒绝），地址簿在 Android/iOS 完全不可用——中间件对 `favorites` 三条路由豁免，保留回环 + 跨站门控。**P1-1** 昵称/手动发送地址/诊断 IP 三处输入框 Enter 无 IME 守卫，中文用户按回车选词会提交半截拼音——统一走 `onEnterKey(e, fn)`。**P2** Esc 关配对框绕过 `snoozePin` 改为同语义；网段扫描/短代码限本机来源 + 手动 5s 间隔（实测非回环 `scan:true` 两次间隔 2s 均 200 的放大面已关）；导出黑名单补 vimrc/emacs/fish/systemd/PowerShell profile 等 13 项；导入黑名单补 pgpass/Bitwarden/1Password/KeePassXC/浏览器 Login Data 与 Cookies。
- 🛠 **P3**：回拨验证仅对 TOFU 已绑定设备执行；绑定表/地址簿写盘失败加错误日志；IPv6 宣告侧过滤公网 GUA；`bind_dualstack` 自检 300ms 内循环等探针（真实客户端抢连不再误回落纯 IPv4）；删除接口的 `active_uploads` 死防线改为注释说明真实保护机制；票据消费补审计日志；`reveal_path_cmd` iOS 显式 Unsupported；日志入队 O(2000) 扫描改计数器；票据路径 Range 超界 end 与主路径同样 clamp；ZIP 打包字段加 debug_assert；`open_lan` 注释与"移动端始终开放"行为对齐；前端：PIN 走 `X-Access-Pin` 头不再拼 URL、上传 XHR 429 改读 `pinRequired` 字段不靠文案、`shareFile` 移动壳 `lanIp="--"` 守卫、`loadFiles` 1.5s 复核加 epoch、`chatHtml` 缓存 key 防御式取值、`app-toast`/`mq` 监听补 `setupDisposed`/`onUnmounted` 清理、剪贴板延迟启动加卸载守卫、手动发送空目标先判空、两处非按钮元素补 role/tabindex/键盘、`main.js` 全局 errorHandler（Vue errorHandler + unhandledrejection + error，3s 节流 toast）；平台：托盘失败兜底全平台、`env::args` → `args_os`、下载文件名按字节截断保留扩展名、qr-pet 重复 `CloseRequested` 删除、`file_paths.xml` 死配置删除。
- ✅ 门禁升级：`cargo clippy --lib -- -D warnings` 本地 0 警告并加入 CI；`cargo test` **69/69**（+6）；`node --test` 32/32。真实验证：dev 版 P2-1 四项（非回环降级/403、回环 5s 间隔、候选排除 169.254）通过；Playwright P1-1（IME Enter 不提交、普通 Enter 提交）与 P2-4（Esc 后 60s 免打扰 + toast）通过；P1-2 门控组合五项（回环 200/非回环 403/其他控制接口 403/WebView 放行/跨站 403）通过，Android 真机未验。

### 2026-12-01（已发版 v1.3.1.1，prerelease/未签名）

- 🔍 第 7 轮三遍全量深度检查（后端 11,367 行 + 壳/Android/CI/脚本 + 前端关键路径）：未发现 P0/P1，修复 12 条 P2。
- 🖥 服务端：`stop()` 不再持 `running_slot` 全局锁做 UDP bye 网络 IO；IPv4 组播 join 补 VPN/虚拟网卡过滤（与 v6/发送侧一致）；发现限流表加 4,096 条硬上限（防伪造多源洪泛撑爆内存）；`/api/info` 与 `/api/control/status` 的偏好读盘移入 `spawn_blocking`；删除 `upload_cancel` 从未生效的"在途取消"死分支；分享票据表加代际校验，`put_ticket` 不再复活已作废票据；Windows「在文件夹中显示」剥 `\\?\` 前缀且进程拉起失败不再误报成功；悬浮球导入改异步查盘。
- 🛡 纵深防御：`save_text_file_cmd` / `export_diagnostics_cmd` 路径守卫改为 canonical + 原始路径双匹配，补齐 `.zshenv/.zprofile/.bash_profile/.gitconfig/.cargo/config/.npmrc/.netrc` 等；悬浮球导入拒绝 `~/.ssh`、`~/.aws`、`~/.kube`、Keychains、Windows Credentials 等敏感目录。
- 📦 发版链路：`release.sh` 二进制守卫循环后恢复 `pipefail`；远端 tag 删除复核改为不走管道（网络失败不再误判为"已删除"）；`api-push.sh` 私钥文件名守卫与 `release.sh` 完全同源（补 `.env`、`key.properties`、`id_dsa`、`.cer/.der/.p7b/.p7c` 等）；`sw.js` 预缓存失败不再 `skipWaiting`（避免旧缓存被删后离线壳静默退化）；Pet 关闭 pref 改原子写。
- 🖼 安装窗：窗口 560×420，说明文字上移到图标标签下方，帮助文档移至说明文字下方右侧；图标 `icon.icns` 补全 128/256/512 档位（pngquant 限色后转回 RGBA，446 KB），Finder 104pt 显示清晰。
- 📄 安装窗帮助文档由 `应用程序打不开怎么办.doc` 改为 `.rtf`（`textutil` 转换，TextEdit 原生打开，文本与排版逐字节核对一致）；`rebuild-dmg.sh` / `verify-dmg.sh` / `slim-pass3.sh` 中的文件名与 AppleScript 布局项名同步更新，`.doc` 保留为可编辑源文件。
- 🌐 浏览器「⋯」菜单移除「检查更新 / 下载最新版」「软件介绍」两项（桌面壳侧栏与手机 App 设置页入口保留）。
- 📚 README 按开源项目标准重写（中英文），详细设计/历史保留在 `docs/`。
- ✅ 已通过 `scripts/release.sh` 发布 **v1.3.1.1**（2026-12-01；tag 与 main 已推送；未签名/未公证，Release 标记 prerelease，含 macOS x64/aarch64 DMG、Windows x64 安装包、Android arm64 APK）。

### 2026-11-30（已发版 v1.3.1，含 v1.3.0.1–1.3.0.6 中间版本）

- 🎨 品牌 Logo 全端替换：透明底橙色双向箭头 + 闪电 + Wi-Fi 弧线；macOS/Windows/Android/iOS/Web/PWA/favicon/DMG 卷图标统一，去掉黑底与侧栏蓝色光晕。
- 🏷 应用显示名修复：DMG 安装窗应用目录改为 `CC Flash.app`（macOS 程序坞标题取 `.app` 文件名，仅设置 `CFBundleDisplayName` 不生效）；可执行文件/`CFBundleExecutable` 同步改为 `CC Flash` 并重新签名，权限弹窗与活动监视器也显示新名；旧用户升级后请删除旧 `CC-Flash.app`。
- 🔄 开机自启修复：旧的 `~/Library/LaunchAgents/CC-Flash.plist` 指向 debug 二进制，已更新为 `/Applications/CC Flash.app/Contents/MacOS/CC Flash --hidden` 并重新加载。
- 🌐 浏览器标签 favicon 缓存修复：`logo/icon` 改为 `-v20261130` 版本化 URL，Service Worker 缓存升到 v6；旧标签页需刷新/重开一次。
- 🖼 安装窗资源修复：卷根自定义图标位 `SetFile -a C` 改设到挂载后的卷根（只在 staging 设置不会继承）；`verify-dmg.sh` 新增卷/文档 C 位断言；截图核对无裁切。
- 🌐 浏览器顶栏文字 “CC” 改为 `logo.png`，与桌面侧栏/应用图标/安装窗统一；八档视口（1280–320）无横向溢出、输入栏可见、触屏 16px。
- 🧪 最新代码三轮全功能自测（p1 22/22、p2 13/13、p3 24/24 ×3，共 177 项）与八档 UX 19/19 通过；Rust 单测 56 项串行 ×3 通过。
- 🛠 测试脚本改为真实「＋ → 文件」上传入口（原直接 `set_input_files` 绕过目标绑定误报失败）；`npm test`/CI 改串行，避免并行测试打满上传闸拿到 503。
- 📦 三遍产物瘦身：icns 230,588→106,719 B、卷图标 44,659→31,581 B、icon.png 32,259→13,142 B；最终 DMG 2,610,792 B、应用 4,313,176 B（应用比换 logo 前小 36,596 B）。
- 📚 开源准备：`.gitignore` 三遍审计、社区资料（贡献/行为/安全/支持/治理/作者/品牌/素材/隐私/安全模型）、开发文档（架构/API/构建/测试/发版/路线图/FAQ/代码风格）、CI/Dependabot/CODEOWNERS、第三方依赖与字体许可、品牌母版与截图 Logo 更新。
- 📣 桌面主页面顶栏新增「问题反馈」入口（复制链接 / 二维码 / 浏览器同排），点击在系统浏览器打开第三方收集表单；链接集中在 `src/config.js` 的 `FEEDBACK_URL`，当前为问卷星反馈表。
- ✅ 已通过 `scripts/release.sh` 发布 **v1.3.1**（2026-11-30；tag 与 main 已推送，Release 为未签名 prerelease）；v1.3.0.1–1.3.0.6 中间 tag 与 Release 已清理，仅保留 v1.3.0 与 v1.3.1。仓库已公开。

### 2026-11-29 收尾复查（同一工作树，第 6 次全量三遍法）

- 🔁 全文通读约 2.4 万行（后端/前端/平台/发版链路）+ 逐条亲验 + 功能点×六端对抗裁决：**未发现新的 P0/P1**；此前两轮 20 项修复逐条回归核验全部通过
- 🔒 修复聊天 id 高水位落盘窄竞态（写盘确认后才放行 pending，磁盘值保证 ≥ 最新 id，杜绝重启后 id 复用）
- 🛡 浏览器静态 CSP 收紧：`connect-src` 去掉 `ws: wss:` 任意主机放行，同源 WebSocket 由 CSP3 http→ws 升级规则覆盖（能运行页面的内核均已支持）
- 🚦 断点查询/上传状态/取消接口增加单来源并发限额（全局 8 之外按来源限 2，单设备不再挤占全局闸）
- 🎫 已消费票据满额时改为回收"最早过期"记录（与分享票据同策略，续传会话不再被任意驱逐）
- 🖱 前端可执行黑名单与后端对齐（补宏文档/镜像/CHM/RTF 等 21 个扩展名，点「打开」改走"定位到文件夹"）

### 2026-11-29（随 v1.3.1 发布）

- 🛠 二次三遍复审：修复 v4-mapped 地址被折成 `::`、所有 IPv4 客户端共用 32 连接配额的 P0 回归
- 💬 20 万字符消息气泡限高 60vh 内部滚动；引用快照截断 200 字，直发引用标记“外部引用”，删除消息级联清引用
- 📁 上传增加 sender_id，文件卡片与文本消息统一归属；`/api/files` 重启后仍可按上传者搜索
- 🎫 已消费票据复用预算 min(4MB, 文件/4)，阻止分块拼回整包（已于同日三次审查改为按文件大小并支持断点续传）
- 🌐 浏览器更新检查 CSP 放行 `api.github.com`；sender_id 改 Rust pref；传输历史 300ms 合并写
- 📱 移动设置新增“本机服务”停止/启动/重启；触屏 16px 输入与 40px 热区；iPad 发送面板跟随 visualViewport
- 🖥 Windows 偏好/传输历史原子写改为 `.bak` 回滚；安装窗补卷图标；应用目录保持 `CC-Flash.app` 避免升级双应用
- 🚀 api-push 大文件改临时 JSON + `--input`；先建 tag object 再 PATCH ref；CI 增加 Android test 门禁与 aapt 落盘

### 2026-11-29 三次全量审查（同一工作树）

- 🔐 访问令牌增加局域网主机级焦油坑：累计失败 60/200/600 次后 PIN 尝试延迟 1/2/5s，抵消轮换源地址绕过单 IP/单 /64 退避
- 💾 聊天/文件/剪贴板“快照+保存序号”进同一临界区，`stop()`/`ExitRequested` 同步 flush；修复并发时旧快照后落盘导致丢最后一条/已删消息复活
- 💬 删除消息同时清前端引用 HTML 缓存；`loadChat` 签名包含引用状态
- 🎫 分享票据整页预取改为打开面板/翻页/排序 5s 节流、上传期间暂停；每来源 256 张、全局满额回收最早过期；开 PIN 时 `bytes=N-` 可断点续传（预算=文件大小，拒绝从 0 重放）
- 📤 上传长文件名预检提前到建目录前，早退剪空目录；完整性标记“冲突检查+创建+fsync”合并为一个阻塞任务，future 被丢弃不再留无标记 0 字节成品；切换访问令牌不再中止在途上传
- ⬇️ 下载总时长上限 2h→24h；下载许可 watchdog 先查存活，结束即归还（缩略图不再多占 5s）
- 🗂 文件列表 >5000 条在面板顶部明确提示；文件名/上传者搜索与分页不再静默隐藏既有文件
- 📱 Android 外链/下载改用官方 opener 的 ACTION_VIEW Intent（不再 spawn `am`）；前台服务 `stopWithTask`，划掉任务即停并释放锁；通知文案保持中性
- 🪟 Windows IPv6 发现改用 if-addrs 的接口索引；上传 MAX_PATH 预检计入 `.ccup` 标记路径；导出日志/诊断的 Windows rename 回滚改用 `.bak`
- 🧭 TOFU 换 IP 迁移窗口 600s→90s；IPv4 公网接口不再广播发现报文；`bind_dualstack` 用 accept 校验探针端口，避免本机其他进程占用 127.0.0.1 时误判
- 🧾 文件卡按 `sender_id` 归属；手动发送文本带幂等键；手动发送取消后不再发出首个文件；聊天 id 高水位持久化到 `chat-next-id`，删除最大 id 后重启也不复用
- 🎨 README / README.en / docs/spec / docs/guides / docs/history / 软件内介绍页同步到本轮代码

### 2026-11-28（随 v1.3.1 发布）

- 🎨 品牌统一：应用界面/托盘/通知/文档/安装窗全部使用 **CC Flash**；安装窗应用目录保持 `CC-Flash.app`（显示名 CC Flash），卷名与拖拽文案统一为 CC Flash
- 🖼 DMG 安装窗按参考图重做：560×380 内容区、图标 104、Finder 标签 16pt、说明文字 22pt；doc 图标按用户参考图描摹（#2196F3 圆盘 + 浅蓝问号），体积 2,545,512 B（低于无图标基线）
- 🛠 三遍全量深查（后端/前端/平台/功能四路 + 逐条复核 + 对抗裁决）：修复 CI 自定义 DMG 的 `--target` 产物路径、Android 四段 tag versionName 断言、`build-all.sh` 失败不中断
- 🔒 安全/正确性：跨站页面禁止直接投递、空 `?pin=` 不再计失败、已消费分享票据拒绝整包 Range 重放、引用快照改为服务端按 id 解析、跨源读接口补 `no-store`、连接配额按 IPv6 /64 聚合
- 💬 功能：单条消息上限恢复 **200000**；消息归属改用稳定发送方 id（同昵称/改昵称不再错位）；传输历史落盘 `transfer-history.json`；断网恢复不再把历史误计未读；粘贴图片加像素上限；文件行隐藏按钮不再可误触
- 📱 移动端：iPad 全宽度输入框 16px 防自动放大；iPhone 下载改为手势内直接触发；文件抽屉/发送面板跟随 visualViewport；Android 移除未使用的 FileProvider
- 🚀 发版：CI 最小权限（顶层只读）、APK 增加 `apksigner` 证书与 ABI 断言、NSIS 增加中英文、CSP 收紧、上传同名变体上限降到 999
- 📦 三遍产物瘦身：应用 icon.icns 230,588→106,317 B、doc 图标 7,161→4,355 B，DMG 2,622,251→2,545,512 B（−2.9%，含补 44,659 B 卷图标），未改代码逻辑
- 🎛 全端交互检查：iPad/Pro 输入 16px、触屏点击区域 40px、短文本预览铺满左上排版；桌面/平板/手机/WebKit 无横向溢出
- 📝 README / 需求设计 / 技术实现 / 保姆级使用说明（含 PixPin/UU/SkillPay 版）/ 软件内介绍页全部同步到 v1.3.0

### v1.3.0（2026-11-27）

第二轮「三遍法」全量深查与拍板项落地：

- 💠 设备重启后秒级恢复发现（同 IP 令牌轮换放行）；直发体验三连修（单败不中断、失败目标收窄、草稿保护）
- 🔒 悬浮球导入补完整性标记；上传 size=0 绕检封口；诊断包脱敏兑现"不含文件名"；单来源连接上限 32；关闭剪贴板同步自动清槽
- 🛠 CI：test 门禁（39 单测 + 前端构建）、工具链钉 1.99.1、版本/产物断言、资产白名单清理
- 📝 CFBundleVersion 三段映射；33+ 份文档同步；新增竞品调研与深查记录

### v1.2.9.2（2026-11-27）

- 首轮三遍全量深查修复（聊天幂等按来源去重、刷新早退清理、减弱动态效果、Release 文案对齐等）
- 桌面增强六项与两轮产物瘦身后的正式补丁版

### v1.2.9.1 / v1.2.9（2026-11-26）

- 全量自测、六皮肤对比度收口、安装包瘦身、二次全量审查修复（TOFU 绑定、直发失败恢复、幂等重试、并发配额）

## 更早

- 2026-10-23 → 11-25 的完整逐日记录：[docs/历史改动记录索引见 README](./README.md)
- 版本明细与下载：[Releases](https://github.com/bdpqlhk/CC-Flash/releases)
