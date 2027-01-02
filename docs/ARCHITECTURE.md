# 架构 · Architecture

> 高层概览；完整的实现细节见 [技术实现文档](spec/技术实现文档.html) 与 [需求设计文档](spec/需求设计文档.html)。

## 1. 形态

```mermaid
flowchart LR
  B[电脑/手机浏览器] -->|HTTP + WS| S[Rust axum 本机服务]
  A[Tauri 桌面/移动壳] -->|HTTP + WS / Tauri IPC| S
  S -->|读写| F[(共享目录)]
  S -->|读写| P[(偏好/聊天/历史/令牌)]
  S <-->|UDP 多播/广播| N[同网段其他 CC Flash 节点]
  A --> T[托盘 / 悬浮码 / 原生目录框]
  S <-->|stdio JSON 行协议<br/>+ 127.0.0.1 TCP 帧通道| E[ccflash-engine 子进程<br/>采集/编码/WebRTC/输入注入]
  E -.->|投屏页组件区手动下载<br/>内置组件仓库| D[(Gitee 组件仓库)]
```

- **桌面壳**：Tauri 2 + WKWebView（macOS）/ WebView2（Windows）；侧栏、托盘、悬浮码、原生目录选择、开机自启。
- **移动 App**：Tauri Android 壳；本机也运行文件服务与聊天，可被同网段设备发现。
- **浏览器端**：直接访问本机 HTTP 服务；电脑浏览器为顶部栏 + 文件抽屉，手机浏览器为单列时间线。
- **服务端**：Rust + axum（HTTP/1.1）+ WebSocket + UDP 发现；无云依赖。
- **能力引擎（2026-12-22 能力包懒加载）**：桌面共享（屏幕采集 → H.264 编码 → WebRTC 推流 → 输入注入）与手机投屏的视频推流在独立子进程 `ccflash-engine`（独立 crate `engine/`，不链 Tauri/axum）；主程序经仓库根 `protocol/` 共享线协议驱动（stdio 控制行 + 127.0.0.1 TCP 帧）；引擎二进制首用按功能提示从内置组件仓库下载（sha256 校验 + 原子落盘），主包保持精简（macOS DMG 约 3.1 MB）。进程隔离：引擎崩溃不影响主程序与会话状态机。

## 2. 代码地图

```
src/
  App.vue              # 界面骨架与编排（<script setup>；约 7,200 行）
  Intro.vue            # 软件内介绍页（章节导航/FAQ）
  composables/         # 13 个领域 composable（从 App.vue 拆出）
                       #   useTheme/useLogs/useClipboardSync/useManualSend/
                       #   useTransferHistory/useNick/useMarkdown/usePeerPins/
                       #   useWakeLock/useQrShare/useIntro/useToasts/useUpdater
  config.js            # 前端可调参数（与 config.rs 成对）
  style.css            # 入口：@import 十个样式模块
  style/01–10          # 基础 token/主题预设/侧栏/主区/WebView 兼容/预览层/
                       # 服务配置/主题外观/介绍页/亮色模式
  update.js            # GitHub Releases 更新检查
  acquisition.js       # 拖拽/粘贴/目录收集与设备排序
  peer-send.js         # 周边设备直发（身份/接收端校验）
  browser-download.js  # 浏览器下载（XHR 进度/空闲看门狗）
  cancellation.js      # 上传中断后的回执核对
  timeline.js          # 时间线合并纯函数（水位/去重/分组）
  diag.js              # 诊断打点
  service-control.js   # 服务控制
  share-ticket-cache.js# 分享票据预取/缓存
  pet-activity.js      # 悬浮球新消息/新文件提示
  ws-bus.js            # WS 事件总线（注册制分发, 单 handler 异常互不阻断）
  capabilities.js      # 端能力命名表(剪贴板/插件/发现等, 功能查表不散写布尔)
  contracts/           # 前端边界契约(runtime.js: 讯飞/控制面返回归一化)
  contracts-sync.test.js # 契约防漂移: contracts.rs 字段快照强相等
  app/                 # 组合式新模块: useViewRouter/createLifecycle/
                       #   useFiles/useChat/useSeenWatermark/useXfyunVoice/layers
  modules/             # 页面模块注册表(视图 id/别名/环境可用性)
  Intro.vue            # 软件内介绍页（章节导航/FAQ）
src-tauri/
  src/server.rs        # 服务壳: 路由组装、子模块声明与重导出(原单文件 12,824 行已拆分)
  src/server/          # 功能域子模块:
                       #   transfer(上传/下载/文件列表) chat(聊天持久化+REST+WS)
                       #   discovery(发现/TOFU/地址簿) pin(访问码爆破防护)
                       #   ws(事件总线) runtime(启停) paths(路径安全/工具)
                       #   clipboard(共享剪贴板) diagnostics(诊断包)
                       #   commands(Tauri 命令) assets(静态资源) tests(自检)
                       #   contracts(类型化契约) voice(语音转写云端代理) cloud_proxy(云端 Key 代理客户端)
  src/logs.rs          # 日志子系统(warn/err/普通三条 FIFO 环、写入家族、来源限流、滚动文件日志、引擎 stderr 采集、清空)
  src/config.rs        # 服务端常量（与 config.js 成对）
  src/lib.rs           # Tauri 装配、托盘、窗口、命令注册
  assets/              # 内嵌 favicon 等
  icons/               # 平台图标
  dmg-assets/          # macOS 自定义安装窗资源
  gen/android/         # Android 工程（Tauri 生成，签名读 CI 环境变量）
protocol/              # 主程序与引擎共享线协议(model/worker_protocol/video_protocol)
                       #   两侧 #[path] 引用同一文件(单一事实来源, 只允许 serde/std)
engine/                # ccflash-engine 引擎 crate(独立二进制, 能力包懒加载):
                       #   src/share/  桌面共享重能力(采集/编码/编码VT/输入门/平台适配/
                       #               媒体管线/WebRTC传输/worker host 主循环)
                       #   src/media/  手机投屏 WebRTC 视频推流(本机+remote 扇出)
                       #   src/video_host.rs  --video-host 进程外壳(视频桥)
                       #   三种模式: --share-host / --video-host / --list-sources
src-tauri/src/engine_pack.rs   # 引擎能力包管理(路径解析/按需安装/安装标记/dev 覆盖)
src-tauri/src/share/worker.rs   # 桌面共享控制面+worker 客户端(spawn 引擎/事件桥)
src-tauri/src/media/webrtc_video.rs # 手机投屏视频桥(同名 API 驱动引擎)
scripts/               # 发版/构建/DMG/站点/许可证生成/engine-pack 打包
docs/                   # 需求、技术、使用说明、设计、规划、历史
.selftest/              # 三轮功能自测 + 八档 UX + 瘦身脚本
```

> 仓库根 `Cargo.toml` 为 workspace（release profile 统一在根）；**`target/` 目录在仓库根**。

## 3. 数据与端口

- 默认端口 **1688**，被占用时顺延；发现端口 **53318–53321**。
- HTTP 响应压缩：`tower-http` gzip 只压缩文本类内存响应（JSON/HTML/CSS/JS）；带 `Content-Disposition` 的下载/预览（流式文件体）不压缩——压缩流式体会破坏客户端下载，且文件多为已压缩格式。
- 共享目录默认 `~/CC-Flash`（桌面，可在 CC设置修改）；偏好/聊天/历史/令牌在 Tauri 应用数据/配置目录。
- 局域网 HTTP 明文；访问令牌可选；分享票据/媒体会话短时有效。详见 [SECURITY-MODEL.md](SECURITY-MODEL.md)。
- CSP 说明(P3-6 评估结论)：`connect/img/frame-src` 的 `http:` 为局域网功能必需——前端源是 `tauri://localhost`，API/缩略图/预览帧都指向 `http://LAN-IP:1688`，无法按 CIDR 收窄；Android 明文流量同理(NSC 不支持 IP 段规则)。属有意保留，非遗漏。
- 上传：单请求整文件直传，流式落盘；`X-File-Size`/`Content-Length` 校验；失败回滚；同名顺延。下载：Range/ETag/If-Range。

## 4. 六端与裁剪

| 端 | 形态 | 说明 |
| --- | --- | --- |
| macOS | Tauri 桌面 | 托盘/悬浮码/原生目录框/自启；DMG 自定义安装窗 |
| Windows | Tauri 桌面 | WebView2 引导器；NSIS；混合 DPI |
| Linux | 源码构建 | 未发预编译包；依赖 GTK/WebKit |
| Android | Tauri App | arm64-v8a；本机节点；前台服务保活 |
| iOS | Safari 访问电脑 | 不提供原生安装包；iOS 源图标仅预留 |
| 浏览器 | 电脑/手机 | 同一前端；浏览器不做设备发现/直发 |

## 5. 构建与测试

见 [BUILDING.md](BUILDING.md)、[TESTING.md](TESTING.md)、[RELEASING.md](RELEASING.md)。

- Rust 自检 `cargo test --lib`：**精简组合 273 项全过 / 12 忽略**（2026-12-22）+ 引擎 crate `cargo test -p ccflash-engine` **29 项全过**；另有 `#[ignore]` 端到端测试（引擎包下载安装全链路 / 手机投屏视频桥 / 组件仓库真实下载，网络依赖手动跑）。其中发现报文有 18 个纯函数对抗单测（解析/TOFU 拒绝级联）与 2 个昵称缓存单测。
- 前端单测 `node --test src/*.test.js scripts/*.test.mjs`：**133 项（前端 + scripts，2026-12-22）**（时间线合并、票据缓存、直发身份、下载等）。
- 脚本化自测：三轮 p1/p2/p3（桌面浏览器 / 手机+iPad 视口 / API 边界）、八档视口 UX、三遍瘦身，见 [TESTING.md](TESTING.md)。
