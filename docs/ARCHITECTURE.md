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
```

- **桌面壳**：Tauri 2 + WKWebView（macOS）/ WebView2（Windows）；侧栏、托盘、悬浮码、原生目录选择、开机自启。
- **移动 App**：Tauri Android 壳；本机也运行文件服务与聊天，可被同网段设备发现。
- **浏览器端**：直接访问本机 HTTP 服务；电脑浏览器为顶部栏 + 文件抽屉，手机浏览器为单列时间线。
- **服务端**：Rust + axum（HTTP/1.1）+ WebSocket + UDP 发现；无云依赖。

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
                       #   contracts(类型化契约) voice(讯飞语音转写代理)
  src/logs.rs          # 日志子系统(warn/普通双 FIFO 环、写入家族、来源限流、清空)
  src/config.rs        # 服务端常量（与 config.js 成对）
  src/lib.rs           # Tauri 装配、托盘、窗口、命令注册
  assets/              # 内嵌 favicon 等
  icons/               # 平台图标
  dmg-assets/          # macOS 自定义安装窗资源
  gen/android/         # Android 工程（Tauri 生成，签名读 CI 环境变量）
scripts/               # 发版/构建/DMG/站点/许可证生成
docs/                   # 需求、技术、使用说明、设计、规划、历史
.selftest/              # 三轮功能自测 + 八档 UX + 瘦身脚本
```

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

- Rust 自检 `cargo test --lib`：**精简组合 242 项（242 过 / 7 忽略）/ 全功能组合（`--features dist-full`）251 项（251 过 / 7 忽略）**——default 是精简发行形态，鸿蒙/AirPlay 门控模块的用例只在全功能组合出现（方案A，2026-12-16）；其中发现报文有 18 个纯函数对抗单测（解析/TOFU 拒绝级联）与 2 个昵称缓存单测。
- 前端单测 `node --test src/*.test.js scripts/*.test.mjs`：**101 项（86 前端 + 15 scripts）**（时间线合并、票据缓存、直发身份、下载等）。
- 脚本化自测：三轮 p1/p2/p3（桌面浏览器 / 手机+iPad 视口 / API 边界）、八档视口 UX、三遍瘦身，见 [TESTING.md](TESTING.md)。
