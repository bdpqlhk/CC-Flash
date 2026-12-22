# 代码风格 · Code Style

> 目标：小而清晰、跨端一致、默认安全。格式不是目的，可读性与正确性优先。

## Rust / 服务端

- 使用 `cargo fmt` 统一格式（CI 建议在本地先跑；仓库不强制格式化历史文件）。
- async 上下文不做阻塞 IO：文件/磁盘/压缩走 `spawn_blocking`；锁不跨 await 持有过久。
- 所有来自局域网的输入视为不可信：路径、长度、控制字符、文件名、Header、IP 都要校验/限额。
- 新增限流/上限复用现有 `*_admit` / Semaphore / 并发闸模式；不要新建另一套。
- 前端 `src/config.js` 与服务端 `src-tauri/src/config.rs` 标注 `[同步]` 的常量必须一起改。
- 新功能放进 `src-tauri/src/server/` 对应功能域模块（transfer/chat/discovery/pin/ws/runtime/paths/clipboard/diagnostics/commands/assets/contracts/voice/cloud_creds/baidu_ocr/meta_evict_tests）；桌面共享控制面在 `src-tauri/src/share/`、手机投屏在 `src-tauri/src/phone_mirror/`；**重能力实现（采集/编码/WebRTC/输入注入/视频推流）在 `engine/` crate**，主程序只留桥与控制面——新能力先问"该不该进引擎"再动手；`server.rs` 只保留路由装配、子模块声明与 `pub(crate) use` 重导出，不再堆业务逻辑。主程序与引擎共享的线协议类型放仓库根 `protocol/`（只允许 serde/std，两侧 #[path] 引用）。
- 错误信息面向用户说清原因；安全相关注释写明威胁模型与“为什么”。
- 新依赖要评估体积/许可证/供应链；优先标准库/现有依赖。

## Vue / 前端

- Vue 3 `<script setup>`；新可调参数进 `src/config.js`。
- 有状态的领域逻辑优先抽成 `src/composables/`（壳/平台适配层）或 `src/app/`（页面域层：useChat/useFiles/useUploads/usePetWindow/useSeenWatermark/useViewRouter 等，宿主所有 + 依赖注入，事件分发走 `src/ws-bus.js`，弹层登记进 `src/app/layers.js`）；纯函数放 `src/*.js` 并配 `node --test` 单测。
- 样式使用现有 token（`--accent` / `--text` / `--card-*` / `--bg`）与六套主题；亮暗/对比度 ≥4.5:1；新样式放进 `src/style/` 对应模块，不往入口 `style.css` 堆。
- 触屏输入 16px、热区 ≥40px；窄窗/手机不得横向溢出；输入栏不被遮挡。
- 交互控件带 `aria-label`/`title`；尊重“减弱动态效果”。
- 不覆盖浏览器原生右键菜单；需要扩展时在原生菜单上增项。
- 时间显示具体“月日时分”，不用相对时间。
- 图标用线性 SVG，语义准确；用户提供的素材直接使用，不近似重绘。

## 测试与文档

- 修 bug 先写可复现测试；PR 写明命令与结果。
- 涉及 UI 的改动实际打开桌面窄窗/手机视口看一遍并截图。
- 功能口径变化时同步 README/README.en、docs、软件内介绍页与 CHANGELOG。
- 历史改动记录按日期追加，不只在顶部加横幅。

## 提交与 PR

- 分支：`feat/xxx`、`fix/xxx`、`docs/xxx`、`ci/xxx`。
- 提交前缀：`feat:` / `fix:` / `docs:` / `ci:` / `refactor:`；中文说明“为什么”。
- PR 写清“改了什么、为什么、怎么验证”；关联 Issue。
- 不要夹带密钥、证书、个人路径、测试上传文件或无关格式化。

## 安全与素材

- 不提交 `.env`、`*.pem`、`*.p12`、`*.jks`、`*.mobileprovision`、`local.properties`、`google-services.json` 等；见 [.gitignore](../.gitignore)。
- 新增第三方字体/图标/截图时更新 [THIRD_PARTY_LICENSES.md](../THIRD_PARTY_LICENSES.md) 与 [ASSETS.md](../ASSETS.md)。
