# 开源发布检查清单 · Open-Source Checklist

> 维护者在上线/公开仓库前逐项检查。不要把本文件当作“已全部完成”的证明；每次公开/大改后重新跑一遍。

## 1. 仓库卫生（至少三遍）

- [ ] `git status --short` 只包含预期改动；没有未跟踪的构建产物/本地配置。
- [ ] `git ls-files -ci --exclude-standard` 为空（没有“被忽略但仍被跟踪”的文件）。
- [ ] `git check-ignore -v` 抽查：`.env*`、`*.pem/key/p12/jks/keystore`、`*.mobileprovision`、`local.properties`、`google-services.json`、`build/`、`target/`、`node_modules/`、`dist/`、日志/数据库/上传临时文件。
- [ ] 没有 `node_modules/`、`src-tauri/target/`、`dist/`、`.site-build/`、`.impeccable/`、`.DS_Store`、`.idea/`、`.vscode/` 被跟踪。
- [ ] 公开前确认 `.gitignore` 不会误伤 `docs/assets/`、`src-tauri/icons/`、`src-tauri/dmg-assets/`、`.selftest/`、`assets/brand/`。

## 2. 密钥与个人数据

- [ ] 扫描私钥/令牌/密码/证书：`BEGIN ... PRIVATE KEY`、`ghp_`、`github_pat_`、`AKIA`、`sk-`、硬编码 `password/secret/token`。
- [ ] 扫描个人路径/邮箱/内部地址：`/Users/...`、公司邮箱、内网 IP、真实设备名、真实聊天/文件内容。
- [ ] 检查 Android/iOS 生成工程：`local.properties`、`keystore.properties`、`google-services.json`、`*.jks`、`*.keystore`、`*.p12`、`*.mobileprovision`、`xcuserdata/` 均未入库。
- [ ] 检查 Git 历史：敏感文件名/大 blob/旧凭证；如曾提交过密钥，先轮换再考虑历史重写。
- [ ] 检查提交作者邮箱：如需隐藏个人/公司邮箱，在公开前决定是否用 `git filter-repo` 重写或接受公开。
- [ ] 截图/OG 图不含真实用户数据、真实 IP/QR、个人路径；演示数据已标注。
- [ ] CI Secrets、签名证书、keystore 只存在于 GitHub Secrets/本机钥匙串；仓库/日志/Release 说明中没有值。

## 3. 社区与许可文件

- [ ] `LICENSE`（MIT）存在；README/页脚不再写“All Rights Reserved”而误导许可。
- [ ] `README.md` / `README.en.md`：功能、平台、构建/测试入口、贡献/安全/许可/文档链接。
- [ ] `CONTRIBUTING.md`、`CODE_OF_CONDUCT.md`、`SECURITY.md`、`SUPPORT.md`、`GOVERNANCE.md`、`MAINTAINERS.md`、`AUTHORS.md`。
- [ ] `TRADEMARK.md`、`ASSETS.md`、`THIRD_PARTY_LICENSES.md`、字体 OFL 全文/清单。
- [ ] Issue 模板（Bug/Feature/Question）与 PR 模板；安全漏洞走 Security Advisories，不公开 Issue。
- [ ] `CHANGELOG.md` 与 `docs/history/` 最新日期连续；文档链接可达。

## 4. 工程配套

- [ ] CI（`.github/workflows/ci.yml`）在 PR/push 上跑前端构建 + Rust 单测（串行，精简组合）+ test-full 作业（`--features dist-full` 全功能 clippy 与单测，覆盖 mirror-* 门控模块）+ cargo-deny/npm audit + Android/Linux/Windows 编译检查。
- [ ] Dependabot（npm/cargo/actions/gradle）已开启；Actions 权限默认只读。
- [ ] CODEOWNERS 指向维护者。
- [ ] `.editorconfig`、`.gitattributes`、`.nvmrc`、`rust-toolchain.toml` 与 CI 版本一致。
- [ ] `npm test`、`npm run build`、`npm run selftest` 通过；`scripts/verify-dmg.sh` 通过。

## 5. GitHub 仓库设置

- [ ] 描述、Topics、Homepage、社交预览图与实际产品一致。
- [ ] License 检测为 MIT；Community Standards 无缺失项。
- [ ] Issues 开启；Discussions 是否开启由维护者决定。
- [ ] Private vulnerability reporting / Security Advisories 开启。
- [ ] Dependabot alerts、Secret scanning、Push protection 开启（如套餐支持）。
- [ ] Actions 允许的 Actions/权限收敛；分支保护要求 CI 通过、至少一名审核。
- [ ] Release 资产齐全（aarch64/x64 dmg、Windows exe、Android apk），未签名/预发布明确标注。
- [ ] 公开可见性切换由维护者最终确认；切换前再跑一遍第 1–2 节。

## 6. 公开后

- [ ] README 徽章/链接可用；Release/Issues/Security 入口可达。
- [ ] 监控 Dependabot/Secret scanning/Issue；及时响应安全报告。
- [ ] 新贡献者按 CONTRIBUTING/PR 模板提交；品牌/素材/许可问题按 TRADEMARK/ASSETS 处理。
