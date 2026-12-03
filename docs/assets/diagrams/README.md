# CC Flash 架构图集

基于当前工作树代码事实生成（2026-12-01），使用 fireworks-tech-graph skill 的 Style 1（Flat Icon）。每张图均通过 XML、marker、箭头碰撞、几何、构图校验，并用 `rsvg-convert` 渲染为 2× 高清 PNG。

## 静态图

| 文件 | 内容 | 分辨率 |
|---|---|---|
| `ccflash-architecture.svg` / `.png` | 系统架构：访问层 → 前端层 → 接口层 → Rust 核心层 → 系统与存储层 | 2560 × 2080 |
| `ccflash-data-flow.svg` / `.png` | 数据流：输入源 → 前端加工 → Rust 处理 → 输出/持久化，箭头标注数据载荷 | 2560 × 1800 |
| `ccflash-sequence.svg` / `.png` | 直发文件到附近设备时序：身份双校验、流式上传、事件广播、回执确认 | 3000 × 2240 |

## 动画 GIF

| 文件 | 内容 | 规格 |
|---|---|---|
| `ccflash-architecture.gif` | 架构请求链路：请求 → 路由 → 事件 → 落盘 → 回执 | 960 × 600 · 5.75s · 115 帧循环 |
| `ccflash-data-flow.gif` | 数据流转：文件 → 入队 → 上传 → 落盘 → 事件 → 回执 | 960 × 600 · 5.75s · 115 帧循环 |
| `ccflash-sequence-flow.gif` | 直发时序流转：选设备 → 校验 → 上传 → 广播 → 落盘 → 回执 | 960 × 600 · 5.75s · 115 帧循环 |

动画版由 fireworks-tech-graph 的 Style 1 动效契约生成：箭头逐段绘入，随后保持数据流粒子。颜色语义为请求蓝、数据橙、事件紫、回执红。每张 GIF 均通过 SVG 六项校验和 `animate --dry-run` 动效契约校验。动画源文件为 `ccflash-*-motion.svg`（含节点/边动效元数据），校验/审批元数据（同名 `.motion.json`，含本机绝对路径）只在本地生成、不入库；可用 `fireworks.py animate` 重新生成。

> 动效契约要求固定的 8 节点 / 8 条角色边拓扑，因此 GIF 采用精简流式布局表达同一批节点职责与数据标签，不是静态图的逐帧复制；完整层级与真实端口、协议细节以静态 SVG / PNG 为准。

事实来源：`docs/ARCHITECTURE.md`、`docs/API.md`、`src/App.vue`、`src-tauri/src/lib.rs`、`src-tauri/src/server.rs`、`src-tauri/src/config.rs`、`src/peer-send.js` 等。

注意：图中未画 ADB、mDNS、SQLite、Wi-Fi AP/STA 切换——代码中没有这些实现；设备发现是自定 UDP JSON 组播（239.255.42.99 / ff02::ccf1，端口 53318–53321），持久化是 JSON 文件与共享目录实体文件。时序图为代码静态推导的典型顺序，实际消息交错可能略有差异。
