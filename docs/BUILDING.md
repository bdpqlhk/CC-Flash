# 构建 · Building

## 1. 环境

| 工具 | 版本 |
| --- | --- |
| Node.js | 20+（CI 使用 20；`.nvmrc` 固定 20） |
| Rust | 1.99.1（`rust-toolchain.toml` 固定；本地更新的 stable 通常也可） |
| Tauri CLI | 由 `@tauri-apps/cli` 提供，`npm ci` 安装 |
| macOS | Xcode Command Line Tools（`xcode-select --install`） |
| Windows | MSVC Build Tools + WebView2 Runtime（Win10/11 通常自带） |
| Linux | GTK3/WebKit2GTK 4.1/libayatana-appindicator/librsvg/libxdo/libssl（见 `.github/workflows/release.yml` 的 apt 行） |
| Android | Android SDK/NDK + JDK；Tauri Android 工程在 `src-tauri/gen/android` |

iOS 原生包当前不交付；Safari 访问电脑端即可。

## 2. 开发

```bash
git clone https://github.com/bdpqlhk/CC-Flash.git
cd CC-Flash
npm ci                 # 锁定依赖；不要用 npm install 改 lockfile
npm run tauri dev      # 前端热更 + Rust 增量编译
npm run dev            # 仅前端 dev server（默认代理到本机 1688）
```

> 本机已安装正式版时，`tauri dev` 可能被单实例守卫直接退出：先退出正式版。

## 3. 构建

```bash
npm run build                    # 前端 dist
npm run check                    # cargo check
npm test                         # Rust 单测（串行，精简组合 273 过 / 12 忽略，2026-12-22）
node --test src/*.test.js scripts/*.test.mjs  # 前端+脚本单测（当前 133 项，2026-12-22）
npx tauri build                  # 当前平台安装包（macOS: .app/.dmg；Windows: NSIS）
```

**能力包懒加载发行（2026-12-22 起，取代方案A双形态）**：主包默认精简——桌面共享引擎（采集/编码/WebRTC/输入注入）物理拆入独立 crate `engine/`（`ccflash-engine` 二进制），鸿蒙 hosscrcpy（≈4.3 MB）与 AirPlay 接收器（≈1.7 MB）组件不再嵌入；用户点击对应功能入口时弹确认框列出所需组件，确认后从内置组件仓库（Gitee 源 `component_store::DEFAULT_COMPONENT_REPO`，可被环境变量 `CCFLASH_COMPONENT_REPO_URL` 或设置覆盖）下载，sha256 校验 + 原子落盘，一次下载离线可用（2026-12-24 起改为功能触发按需下载，不再首用自动拉取）。macOS 精简 DMG 实测约 3.1 MB。

| 形态 | 命令 | 行为 |
|---|---|---|
| 精简（default，发版形态） | `npx tauri build` | 全功能可用：引擎/ADB/HDC/鸿蒙/iPhone 无线组件按功能触发下载（2026-12-24 起：点功能入口弹确认框只装该功能缺的组件；缺组件的功能不可用；adb/hdc 严格只用下载组件，不探测本机环境） |
| 离线全量（可选） | `npx tauri build --features dist-full` | 额外嵌入鸿蒙/AirPlay 组件（合计 +5.75 MiB），适合无网/私有分发；AirPlay 接收仅 Apple Silicon |
| 开发调试 | `--features mirror-harmony` / `--features mirror-airplay` | 只嵌单个组件调试；引擎调试用 `CCFLASH_ENGINE_PATH=<本地 ccflash-engine>` 跳过下载 |

**Workspace 结构（2026-12-22）**：仓库根 `Cargo.toml` 为 workspace（release profile 统一在根），成员 = `src-tauri/`（主程序）+ `engine/`（ccflash-engine）；`protocol/` 目录是主程序与引擎共享的线协议（`#[path]` 引用同一文件，单一事实来源）。**cargo/tauri 的 `target/` 目录在仓库根**（非 `src-tauri/` 下）。旧的 `share-*` feature 名仍可传参但已是空壳（名义兼容历史脚本）。

CI（`release.yml`）门禁覆盖两个 crate：主程序 `clippy/test --features dist-full` + 引擎 `clippy/test -p ccflash-engine`；发版脚本（`ci-build-dmg.sh`）显式传 `phone-mirror,mirror-harmony,mirror-airplay`。

macOS 自定义安装窗（需要 Xcode CLT 的 `SetFile`/`Rez`）：

```bash
bash scripts/rebuild-dmg.sh
bash scripts/verify-dmg.sh target/aarch64-apple-darwin/release/bundle/dmg/CC-Flash_<版本>_aarch64.dmg
```

安装窗为 640×480 内容区：`CC Flash.app` 左、`Applications` 右、说明文字居中、帮助文档在说明文字下方右侧。`.background/` 与 `.VolumeIcon.icns` 是必需的点文件，Finder 默认隐藏。布局由构建期直接写 `.DS_Store` 完成（macOS 15 的 Finder 不再持久化磁盘映像视图设置）：依赖 `scripts/vendor` 内置的 `ds_store`/`mac_alias`（MIT）与模板 `src-tauri/dmg-assets/ds-store-template`，`verify-dmg.sh` 会校验 `.DS_Store` 大小。`hdiutil attach/detach` 带重试；卷被 Finder 提前卸载按已卸载处理，不中止构建。

### 语音识别（讯飞实时转写）配置

语音输入仅桌面 App 提供；要启用讯飞「实时语音转写（大模型版）」，在**运行 App 的机器**上配置凭证（推荐统一文件 `~/.ccflash-cloud.json` 的 `xfyun` 段；或环境变量）：

1. 环境变量：`XFYUN_APP_ID` / `XFYUN_API_KEY` / `XFYUN_API_SECRET`（console.xfyun.cn → 应用 → 实时语音转写大模型版）。
2. 凭证文件：`~/.ccflash-xfyun.json`（Windows 为 `%USERPROFILE%\.ccflash-xfyun.json`）：

```json
{ "app_id": "…", "api_key": "…", "api_secret": "…" }
```

建议 `chmod 600`。文件每次连接热读取，改完即生效，无需重启。密钥只存在服务端，不进前端分发物。
文字识别（百度通用文字识别）同样配置在统一文件 `baidu_ocr` 段（`{"api_key","secret_key"}`），或环境变量 `BAIDU_OCR_API_KEY`/`BAIDU_OCR_SECRET_KEY`。拍照或选图后先在本地识别二维码；未命中时，这张图片只有在用户确认后才会通过本机服务上传做文字识别。

#### 云端 Key 代理（可选回退）

没有本地百度/讯飞 Key 时，可改用自部署的云端 Key 代理（部署见 [cloud-proxy/README.md](../cloud-proxy/README.md)）：
在**运行 App 的环境**设置两个变量（沿用旧中继配置语义，不是百度/讯飞 Key）：

- `CCFLASH_RELAY_URL`：服务基址（http/https，可带路径前缀），例如 `https://cloud.example.com`；
- `CCFLASH_RELAY_HOST_TOKEN`：访问令牌（≥32 字符，与服务端 `CCFLASH_CLOUD_TOKEN` 同值）。

客户端即把文字 OCR 与语音转写转发到该服务的 `/cloud/ocr`、`/cloud/iflytek`，上游 Key 只存在云端代理。
**本地凭据始终优先**：任一上游配了本地凭证就直连官方接口。注意桌面 App 从 Finder/Dock 启动不继承 shell 环境变量，
macOS 用 `launchctl setenv CCFLASH_RELAY_URL …` 后重启 App（或从终端启动），Windows 配置用户级环境变量后重启。

Android（需 SDK/NDK；签名由环境变量注入，未设置时产出 unsigned 包）：

```bash
bash scripts/build-all.sh android
# 或按 Tauri 官方流程 npx tauri android build
```

验证 Android 停服：在应用内停止本机服务后，强制停止应用并重新打开；确认后台保活通知和本机监听都没有恢复。再从应用内启动本机服务，确认重新打开应用时两者会恢复。

Windows/Linux：在对应系统上 `npx tauri build`；Windows 安装包使用 WebView2 引导器。CI 的完整矩阵见 [.github/workflows/release.yml](../.github/workflows/release.yml)。

验证桌面退出：有上传在收尾时，从托盘退出或使用系统退出，确认界面仍然响应，上传收尾和数据保存完成后才退出。等待超过 15 秒时应显示提示；重复点击退出不应启动另一轮清理。

## 4. 签名与密钥（只在 CI/本机环境变量，绝不入库）

- macOS：`APPLE_CERTIFICATE`、`APPLE_CERTIFICATE_PASSWORD`、`APPLE_SIGNING_IDENTITY`、`APPLE_ID`、`APPLE_APP_SPECIFIC_PASSWORD`、`APPLE_TEAM_ID`
- Windows：`WINDOWS_CERTIFICATE`、`WINDOWS_CERTIFICATE_PASSWORD`
- Android：`ANDROID_KEYSTORE_BASE64`、`ANDROID_KEYSTORE_PASSWORD`、`ANDROID_KEY_ALIAS`、`ANDROID_KEY_PASSWORD`（工程内映射为 `CC_KEYSTORE_*`）

未签名构建会触发 Gatekeeper/SmartScreen 提示；本地/预发布包不应作为正式签名包分发。不要把证书、keystore、`.env`、`*.p12`、`*.jks`、`*.mobileprovision` 提交到仓库；[.gitignore](../.gitignore) 已覆盖常见形态。

## 5. 运行数据

- 共享目录默认 `~/CC-Flash`（可在 CC设置修改）。
- 偏好/聊天/历史/令牌在 Tauri app data/config dir；卸载不会自动删除共享目录。
- 构建产物在 `dist/`（前端）、`target/`（Rust，workspace 根目录）、`target/engine-pack/`（引擎能力包），均被忽略。

## 6. 常见问题

- Linux 编译失败：确认安装了 GTK/WebKit 开发包；CI apt 行可直接复制。
- `tauri dev` 被单实例守卫退出：先退出正式版/其他实例。
- `npm ci` 失败：确认 Node 20+ 与网络；不要删除 `package-lock.json`。
- Android 签名失败：确认四个 `CC_KEYSTORE_*` 环境变量齐全且路径存在；缺省时应产出 unsigned 包而不是报错。
- 更多见 [FAQ.md](FAQ.md)、[TESTING.md](TESTING.md)。
