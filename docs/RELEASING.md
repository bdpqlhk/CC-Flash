# 发版 · Releasing

> 仅供维护者。贡献者不需要 tag、签名证书或 CI Secrets。

## 1. 版本来源（必须一致）

- `package.json` version
- `src-tauri/Cargo.toml` version
- `src-tauri/tauri.conf.json` `bundle.macOS.bundleVersion` / `android.versionCode`
- `src/config.js` 中版本/构建号（如有）
- Git tag：`vX.Y.Z`（四段 `vX.Y.Z.W` 时第四段为构建号，前三段对应应用版本）

CI 的 `prepare` job 会校验 tag 与上述版本；四段 tag 前三位必须等于应用版本。

## 2. 发版脚本

```bash
# 项目脚本；不要自造 git/gh 流程
bash scripts/release.sh 1.3.2 "本次变更摘要"
```

脚本会同步版本与文档、校验、提交、推送 tag 并触发 CI（产物构建在 CI 完成），触发 `.github/workflows/release.yml`；发版后后台监控 CI（只监控不发布——发布唯一入口是 workflow 的 publish 作业）。注意：`README.md`、`docs/README.md`、`docs/site/官网页面.html` 三个文件必须先处理完未暂存修改，否则脚本拒绝执行（版本串/下载链接会被脚本机械改写并随发版提交）。脚本失败回滚按运行前快照恢复被改写文件，保留未提交的文档修改，也不动 index 里的暂存内容。

### 2.1 引擎包分相发版（engine/ 或 protocol/ 有源码变更时必须）

能力包懒加载后，应用二进制在编译期钉住引擎包文件名与 sha256（`src-tauri/src/engine_pack.rs` 常量）。tag 树必须包含 engine-pack.yml 的指纹回填提交，否则发出去的桌面版首用共享/投屏时按新文件名下载 404、回填后 sha256 不符拒装（常量编译期钉死，发布后无法补救）。`release.sh` 对此有门禁：检测到引擎侧变更且未按分相执行时中止并给出相 1 命令。

```bash
# 相 1：升版本 + 提交 + 推 main，不打 tag
RELEASE_NO_TAG=1 bash scripts/release.sh <版本> "本次变更摘要"
# 等 engine-pack.yml 跑完（构建三平台引擎包 → 回填 engine_pack.rs 常量 → 推 Gitee）
# 相 2 打 tag 前先跑回填确认门禁（校验回填提交在 origin/main、指纹版本匹配、本地/远端一致）：
bash scripts/confirm-engine-backfill.sh
# 确认通过后手动执行相 2：
git tag v<版本> && git push origin v<版本>
```

纯文档/前端/主 crate 修复（engine/ 与 protocol/ 无变更）不受影响，单相直发即可。

网络异常时可使用项目兜底：

```bash
bash scripts/api-push.sh <标签名>
```

## 3. CI 产物

| 平台 | 产物 |
| --- | --- |
| macOS arm64 | `CC-Flash_<ver>_aarch64.dmg`（自定义安装窗，精简形态 ≈3.1MB） |
| macOS x64 | `CC-Flash_<ver>_x64.dmg` |
| Windows x64 | `CC-Flash_<ver>_x64-setup.exe`（NSIS，WebView2 引导器） |
| Android | `CC-Flash-v<ver>-android-arm64-v8a.apk` |
| iOS | 不交付（Safari 访问电脑端） |

**组件仓库（能力包懒加载）随版本同步**：引擎能力包（`ccflash-engine` zst，`scripts/engine-pack.sh` 产出）与鸿蒙/AirPlay 组件如有更新，必须先上传组件仓库（Gitee `ccflash-components`，引擎放 `desktop-engine/`）并把新指纹回填 `src-tauri/src/engine_pack.rs` / `component_store.rs` 的 spec 常量——file 名含版本号与内容指纹（`engine-<ver>-<平台>-<sha256 前 16 位>.zst`，2026-12-30 起内容寻址：组件仓库只追加不覆盖，已发布版本引用的旧包永不被同名重建覆盖），升版本或指纹变化自动触发重下；指纹不回填 = 用户下载校验失败。Windows/Linux 引擎包指纹发布后由 CI 产出回填（未回填平台下载前被 pending 哨兵拒绝）。

CI Secrets 只以名称出现：`APPLE_CERTIFICATE`、`APPLE_CERTIFICATE_PASSWORD`、`APPLE_SIGNING_IDENTITY`、`APPLE_ID`、`APPLE_APP_SPECIFIC_PASSWORD`、`APPLE_TEAM_ID`、`WINDOWS_CERTIFICATE`、`WINDOWS_CERTIFICATE_PASSWORD`、`ANDROID_KEYSTORE_BASE64`、`ANDROID_KEYSTORE_PASSWORD`、`ANDROID_KEY_ALIAS`、`ANDROID_KEY_PASSWORD`、`GITEE_TOKEN`。**不要把值写进仓库、脚本、日志或 Release 说明。**

另有仓库 **Variable**（Settings → Secrets and variables → Actions → Variables，非 Secret）：`ANDROID_RELEASE_CERT_SHA256` —— Android 发布门禁必需（缺失即 android leg 失败），值为 64 位十六进制（无冒号）的 Signer #1 证书 SHA-256 指纹；从历史可信安装包读取（`keytool -printcert -jarfile <apk>`），不要从本次构建取值；更换签名证书时必须同步更新。

Release 说明按安装包的实际校验结果自动标注：macOS Apple Silicon 和 Intel 分别报告最终 DMG/应用签名、公证与票据装订，Windows x64 报告 Authenticode。macOS 可选校验失败或结果缺失、以及 Windows 未配置证书时，仍可按正式版发布，但必须提示未验证项及 Gatekeeper / SmartScreen 风险；全部通过时移除旧提示。已配置 Windows 证书但签名校验失败，或 Windows 校验结果缺失，Release 保持草稿。最终 DMG 结构校验和资产清单仍是硬门禁。

Android 签名策略（2027-01-01 调整为"报警不阻塞"）：四个 `ANDROID_KEYSTORE_*` Secrets 配齐时走发布证书签名（可覆盖升级）；**任一缺失时不再拒绝构建**——CI 打 `::warning::` 显著警告并回退 debug 证书签 release 包（可安装可分发，但**无法与正式签名包覆盖升级，升级需卸载重装**），`verify-release-apk.py` 经 `ALLOW_DEBUG_SIGNED=1` 放宽证书断言（包名/版本/SDK/ABI/单签名者/v2v3 方案/非 debuggable 照验）。兜底包必须在 Release 说明显著标注。Secrets 补齐后重发即自动恢复发布签名。`ANDROID_RELEASE_CERT_SHA256` Variable 的要求不变。

## 4. 发版前

- `npm test`（串行）、`npm run build`、`npm run selftest` 全部通过。
- `npm run slim` 三遍；`scripts/verify-dmg.sh` 通过；安装窗截图核对；卷/doc 自定义图标位为 `C`。
- 实机安装/冷启动/大文件/断网重试；目标端单独验证（macOS、Windows、Android、Safari）。
- 更新 `CHANGELOG.md`、README/README.en、docs（含历史改动记录）到本次代码口径；涉及引擎/组件时同步组件仓库产物与指纹（见 §3）。
- **引擎能力包时序（2026-12-22 起，engine-pack.yml 全自动）**：版本号落定/引擎源码变更后，先让 `engine-pack.yml` 跑完——它构建三平台引擎包、把 sha256/体积自动回填进 `engine_pack.rs`（机器人提交进 main）、推送 `.zst` 到 Gitee 组件仓库 `desktop-engine/`（需仓库 Secret `GITEE_TOKEN`，未配置时跳过上传只出 artifact）。**tag 必须指向含回填提交的 main**，否则发布包里的常量与组件仓库产物不一致，下载侧 sha 校验会拒装。手动触发入口：Actions → 引擎能力包(engine-pack) → Run workflow。
- 检查 `git status`：没有密钥、证书、个人路径、未跟踪的敏感文件；`git grep` 私钥守卫通过。
- 版本号照抄用户/维护者给出的值；同版本重发先删旧 tag（本地+远端）再重打，不擅自递增。


## 发布红线与巡检
- 草稿→正式唯一入口是 release.yml 的 publish 作业（desktop+android 双绿门禁 + 资产 allowlist 断言），不手动改 Release 状态。
- Release 完整性巡检 workflow 在每次发版构建后与每日自动校验最新公开 Release 的资产 allowlist（只读告警）。
## 5. 发版后

- 跟进 CI 各平台构建、Release 是否草稿、资产是否齐全（aarch64/x64 dmg、exe、apk）。
- 失败要查明原因并重跑；不把“已推送”当作“已发版”。
- 核对 Release 说明基于该 tag 的实际 diff，首段突出最大变化；核对自动生成的各架构安装包验证提示。
- 确认本地与远端 `main` 一致（必要时 `git fetch` 后核对 SHA）。
- 不擅自删除 Release/tag；合并或撤销版本先询问。

## 6. 安全检查

- `scripts/release.sh` / `api-push.sh` 有私钥扫描守卫；仍需人工检查 `git status --ignored`。
- CI 顶层权限只读，只有 publish job 单独 `contents: write`。
- 不在 Issue/PR/Release 中贴访问令牌、配对码、真实文件内容或用户路径。
