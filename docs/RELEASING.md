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

脚本会同步版本与文档、校验、提交、推送 tag 并触发 CI（产物构建在 CI 完成），顺带部署官网，触发 `.github/workflows/release.yml`；发版后后台监控 CI（只监控不发布——发布唯一入口是 workflow 的 publish 作业）。注意：`README.md`、`docs/README.md`、`docs/site/官网页面.html` 三个文件必须先处理完未暂存修改，否则脚本拒绝执行（回滚机制会按整文件还原）。网络异常时可使用项目兜底：

```bash
bash scripts/api-push.sh <标签名>
```

## 3. CI 产物

| 平台 | 产物 |
| --- | --- |
| macOS arm64 | `CC-Flash_<ver>_aarch64.dmg`（自定义安装窗） |
| macOS x64 | `CC-Flash_<ver>_x64.dmg` |
| Windows x64 | `CC-Flash_<ver>_x64-setup.exe`（NSIS，WebView2 引导器） |
| Android | `CC-Flash-v<ver>-android-arm64-v8a.apk` |
| iOS | 不交付（Safari 访问电脑端） |

CI Secrets 只以名称出现：`APPLE_CERTIFICATE`、`APPLE_CERTIFICATE_PASSWORD`、`APPLE_SIGNING_IDENTITY`、`APPLE_ID`、`APPLE_APP_SPECIFIC_PASSWORD`、`APPLE_TEAM_ID`、`WINDOWS_CERTIFICATE`、`WINDOWS_CERTIFICATE_PASSWORD`、`ANDROID_KEYSTORE_BASE64`、`ANDROID_KEYSTORE_PASSWORD`、`ANDROID_KEY_ALIAS`、`ANDROID_KEY_PASSWORD`、`GITHUB_TOKEN`。**不要把值写进仓库、脚本、日志或 Release 说明。**

未签名 Release 会触发 macOS Gatekeeper / Windows SmartScreen；Release 说明必须明确提示，不要暗示已签名/公证。

## 4. 发版前

- `npm test`（串行）、`npm run build`、`npm run selftest` 全部通过。
- `npm run slim` 三遍；`scripts/verify-dmg.sh` 通过；安装窗截图核对；卷/doc 自定义图标位为 `C`。
- 实机安装/冷启动/大文件/断网重试；目标端单独验证（macOS、Windows、Android、Safari）。
- 更新 `CHANGELOG.md`、README/README.en、docs（含历史改动记录）到本次代码口径。
- 检查 `git status`：没有密钥、证书、个人路径、未跟踪的敏感文件；`git grep` 私钥守卫通过。
- 版本号照抄用户/维护者给出的值；同版本重发先删旧 tag（本地+远端）再重打，不擅自递增。


## 发布红线与巡检
- 草稿→正式唯一入口是 release.yml 的 publish 作业（desktop+android 双绿门禁 + 资产 allowlist 断言），不手动改 Release 状态。
- Release 完整性巡检 workflow 在每次发版构建后与每日自动校验最新公开 Release 的资产 allowlist（只读告警）。
## 5. 发版后

- 跟进 CI 各平台构建、Release 是否草稿、资产是否齐全（aarch64/x64 dmg、exe、apk）。
- 失败要查明原因并重跑；不把“已推送”当作“已发版”。
- 核对 Release 说明基于该 tag 的实际 diff，首段突出最大变化；补写未签名/预发布提示。
- 确认本地与远端 `main` 一致（必要时 `git fetch` 后核对 SHA）。
- 不擅自删除 Release/tag；合并或撤销版本先询问。

## 6. 安全检查

- `scripts/release.sh` / `api-push.sh` 有私钥扫描守卫；仍需人工检查 `git status --ignored`。
- CI 顶层权限只读，只有 publish job 单独 `contents: write`。
- 不在 Issue/PR/Release 中贴访问令牌、配对码、真实文件内容或用户路径。
