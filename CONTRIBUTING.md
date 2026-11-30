# 贡献指南 · Contributing

感谢你对 CC Flash 的兴趣！本项目是一个局域网高速文件互传工具（Tauri 2 + Rust + Vue 3），目标是**零学习成本、全线轻量化**。贡献代码、报告问题、完善文档都欢迎。

## 目录

- [行为准则](#行为准则)
- [开发环境](#开发环境)
- [项目结构](#项目结构)
- [开发与自测](#开发与自测)
- [代码规范](#代码规范)
- [提交与 PR](#提交与-pr)
- [报告安全漏洞](#报告安全漏洞)

## 行为准则

参与本项目即表示你同意遵守 [行为准则](./CODE_OF_CONDUCT.md)：互相尊重、对事不对人、不接受骚扰行为。

## 开发环境

- **Node.js** 20+（npm）
- **Rust** 稳定版工具链（当前 CI 钉在 `1.99.1`，本地更新的稳定版通常也可以）
- macOS / Windows / Linux 桌面任一；移动端构建另需 Android SDK/NDK（见 `scripts/build-all.sh`）

```bash
git clone https://github.com/bdpqlhk/CC-Flash.git
cd CC-Flash
npm ci             # 使用 lockfile，避免无意改依赖
npm run dev        # 纯前端 dev server（默认代理到本机 1688 的 API）
npm run tauri dev  # 桌面壳联调（会先起 vite，再编译 Rust）
```

完整平台依赖、Android 构建、签名环境变量见 [docs/BUILDING.md](docs/BUILDING.md)。

> 提示：本机已安装正式版 CC Flash 时，`tauri dev` 会因**单实例守卫**直接退出——先退出正式版再启动 dev。

## 项目结构

```
src/                  # Vue 3 前端（几乎全部 UI 在 App.vue，<script setup>）
  config.js           # 前端可调参数（与 src-tauri/src/config.rs 成对，改一处必须同步另一处）
src-tauri/src/        # Rust 后端
  server.rs           # HTTP/WS/UDP 发现、上传下载、聊天、PIN、诊断包
  lib.rs              # Tauri 装配、托盘、窗口、命令注册
  config.rs           # 服务端常量（轮询/限流/上限）
scripts/              # release.sh 发版、build-all.sh 多平台构建、api-push.sh 网络兜底
docs/                 # 需求/技术/使用说明/历史改动记录（HTML）
.github/workflows/    # release.yml：prepare → test → desktop/android → publish
```

## 开发与自测

提交前至少跑通：

```bash
npm run check        # cargo check
npm test             # Rust 单测（56 项，串行 --test-threads=1）
npm run build        # 前端生产构建
bash -n scripts/release.sh   # 若改了 shell 脚本
```

测试细节、三轮自测、八档视口与瘦身流程见 [docs/TESTING.md](docs/TESTING.md)。涉及 UI 改动请实际打开页面看一眼（桌面窄窗 ≤980、手机 390 宽各过一遍）；涉及传输/鉴权链路的改动，建议按仓库惯例做一轮「本地双端互传」手工验证。不要直接 `set_input_files("#fileInput")` 绕过上传目标绑定——真实入口是「＋ → 文件」。

## 代码规范

- **前端**：Vue 3 `<script setup>`；新可调参数进 `src/config.js`；样式遵循现有 token（`--accent / --text / --card-…`），六套皮肤 × 亮暗都要能看（文字对比度 ≥ 4.5:1）。
- **后端**：async 上下文不做阻塞 IO（落 `spawn_blocking`）；所有来自局域网的输入视为不可信（路径、长度、控制字符都要消毒）；新增限流/上限走现有 `*_admit` / Semaphore 模式。
- **成对常量**：`src/config.js` 与 `src-tauri/src/config.rs` 标注了 `[同步]` 的项必须一起改。
- **注释**：中文、说清"为什么"而不是"做了什么"；安全相关改动请写明威胁模型。
- **范围红线**（详见 [docs/ROADMAP.md](docs/ROADMAP.md) 与 [docs/planning/后期规划.html](docs/planning/后期规划.html)）：不做分片上传、不做双向同步、全线轻量化（不随意引入重依赖）。
- 更细的 Rust/Vue/无障碍/文档规范见 [docs/CODE_STYLE.md](docs/CODE_STYLE.md)。

## 提交与 PR

1. 从 `main` 拉分支：`feat/xxx`、`fix/xxx`、`docs/xxx`、`ci/xxx`
2. 提交信息用中文，前缀 `feat:` / `fix:` / `docs:` / `ci:` / `refactor:`
3. PR 描述写清：**改了什么、为什么改、怎么验证的**；关联 Issue 编号
4. 自查清单（PR 模板里也有）：
   - [ ] `cargo check` / `cargo test --lib` / `npm run build` 通过
   - [ ] 前后端成对常量已同步
   - [ ] 涉及功能口径变化时，README / docs 已同步
   - [ ] 没有夹带私钥、密钥、个人路径等敏感内容（发版脚本有守卫，但请自律）

维护者负责合并与发版（`scripts/release.sh`），贡献者不需要关心 tag 与 CI。

## 贡献许可

提交 PR 即表示你同意以 [MIT License](LICENSE) 授权你的代码与文档贡献；本项目**不要求签署 CLA**。品牌名称、Logo、应用图标、截图、安装窗美术与第三方字体/图标不属于 MIT 代码许可，详见 [TRADEMARK.md](TRADEMARK.md)、[ASSETS.md](ASSETS.md)、[THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)。

## 更多资料

- [架构](docs/ARCHITECTURE.md) · [API](docs/API.md) · [构建](docs/BUILDING.md) · [测试](docs/TESTING.md) · [发版](docs/RELEASING.md)
- [路线图](docs/ROADMAP.md) · [FAQ](docs/FAQ.md) · [隐私](PRIVACY.md) · [安全模型](docs/SECURITY-MODEL.md)
- [支持渠道](SUPPORT.md) · [治理](GOVERNANCE.md) · [维护者](MAINTAINERS.md)

## 报告安全漏洞

请**不要**公开开 Issue，按 [SECURITY.md](./SECURITY.md) 私下报告（GitHub Security Advisories）。

---

再次感谢！哪怕只是修正一个错别字，也是宝贵贡献。
