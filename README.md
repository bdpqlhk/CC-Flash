# CC Flash · 局域网高速文件互传

[English](./README.en.md) | **简体中文**

[![Downloads](https://img.shields.io/github/downloads/bdpqlhk/CC-Flash/total?style=flat-square&logo=github)](https://github.com/bdpqlhk/CC-Flash/releases)
[![Latest Release](https://img.shields.io/github/v/release/bdpqlhk/CC-Flash?style=flat-square&logo=git)](https://github.com/bdpqlhk/CC-Flash/releases/latest)
[![License](https://img.shields.io/github/license/bdpqlhk/CC-Flash?style=flat-square)](LICENSE)
[![Platform](https://img.shields.io/badge/platform-macOS%20%7C%20Windows%20%7C%20Android-blue?style=flat-square)](https://github.com/bdpqlhk/CC-Flash/releases/latest)

**CC Flash（曹操是快）** 是一个开源的局域网文件互传工具：电脑启动本地服务，手机、平板或其他电脑用浏览器扫码或输入地址即可加入。**不登录、不上云、接收端无需安装**，传输速度取决于你的局域网。

技术栈：**Tauri 2 + Rust (axum) + Vue 3 + Vite**。

![CC Flash 桌面端](docs/assets/screenshot-desktop.png)

## 核心特性

- **对话式传输**：文件与消息共用一条时间线，上传即出现文件卡片，支持实时进度、取消、重试、批量文件组、Markdown 消息与未读状态。
- **文件能力**：拖拽 / 点击 / 粘贴 / 整个文件夹上传；大文件流式直传；同名文件自动顺延不覆盖；下载支持 Range 断点续传；浏览器端文件下载后卡片置灰，分享/复制出来的链接只有纯地址（开启访问令牌时为一次性票据链接）。
- **附近设备**：同一局域网内自动发现 CC Flash 节点；跨网段时自动扫描本机与历史设备所在网段，默认自动扫描本机所在 /16（覆盖同 LAN 不同 VLAN/网段）与历史设备所在 /24，无需填写任何网段；收藏设备写入地址簿后换网段也能找到；点设备即可直发，支持多选、手动 `IP:端口` 与 `#短代码` 发送；能听到但连不上的设备标为「无法连接」并禁止误发，故障诊断里有按设备的发现日志。
- **远程设备（仅桌面 App）**：两台装了 CC Flash 的电脑互为远近端——一端发起共享桌面，另一端凭连接码或局域网发现接入，实时观看对方画面；授权后可远程键鼠控制，输入权限只在本次会话有效期内生效，可随时暂停、恢复或安全结束。WebRTC 端到端加密；仅支持同一局域网内直连，不提供公网中继。采集/编码/推流引擎与手机投屏共用，首次使用时按功能提示从内置组件仓库下载（约 1.4 MB，一次下载后离线可用）。
- **手机投屏（仅桌面 App）**：Android 手机 USB / 无线投屏（支持 Android 11+ 无线配对）；鸿蒙走原生投屏组件，支持无线调试 IP 直连；iPhone / iPad 无线投送（AirPlay 接收，可自定义接收名并开启四位 PIN）。注意：AirPlay 接收组件仅提供 Apple Silicon 版本，Intel Mac 不含该功能。投屏组件按需下载：主包保持轻量（macOS DMG 约 3 MB），首次点击鸿蒙/iPhone 无线投屏等功能时弹确认框列出所需组件，一键下载（内置组件仓库 Gitee 源，可在设置覆盖；联网一次后离线可用）；adb/hdc 调试工具严格使用应用下载的组件，不依赖本机环境；Android 投屏不受影响。
- **桌面悬浮码**：屏幕边缘常驻二维码圆点，扫码即开；支持多显示器、贴边吸附和服务状态提示。
- **语音输入（仅桌面 App）**：输入框麦克风点击开始/再点结束，按讯飞语音识别（流式）边说边出字，中英混说；服务端持密钥代理，密钥不进前端；本机无凭证时可改走自部署云端 Key 代理（`CCFLASH_RELAY_URL` + `CCFLASH_RELAY_HOST_TOKEN`，本地凭据始终优先）；两者都未配置时尝试浏览器自带识别（多数环境不可用）。
- **图中二维码识别**：对图片文件右键 / 长按，自动检测二维码并提取内容一键复制；手机浏览器输入框扫码入口支持**二维码 + 文字 OCR（中英混合）**双路识别，内容填入输入框——HTTPS / localhost 环境为实时取景扫码，局域网 HTTP 下自动降级为调系统相机拍照识别；文字 OCR 走**百度智能云通用文字识别**（在电脑端统一配置 `~/.ccflash-cloud.json` 的 `baidu_ocr` 段或环境变量 `BAIDU_OCR_API_KEY/SECRET_KEY` 即启用，凭证只存电脑端、不经前端；本机无凭证且配置了云端代理 `CCFLASH_RELAY_URL`/`CCFLASH_RELAY_HOST_TOKEN` 时自动转发到云端代理，百度 Key 只存云端；旧 `~/.ccflash-baidu-ocr.json` 兼容；两者都未配置时仅识别二维码）。
- **共享剪贴板**：可选开启系统剪贴板同步，或通过发送面板把文本投递到指定设备。
- **多端一致**：macOS / Windows / Android App，以及电脑和手机浏览器，共用同一套时间线与交互。
- **外观统一**：六套低饱和配色 × 亮色 / 暗色 / 跟随系统，浏览器与手机 App 跟随桌面端的配色选择；触屏 16px 输入、40px 热区、320–1280px 视口适配。
- **安全可控**：可选 6 位访问令牌、一次性分享链接、公网来源默认拒绝、完整 CSP 与并发配额；Tauri 命令面有独立路径守卫。
- **更新与反馈**：内置版本更新检查；桌面顶栏可直接打开问题反馈表单。

## 平台支持

| 平台 | 支持情况 |
|---|---|
| macOS 11+ | App，Apple Silicon / Intel 双包 |
| Windows 10/11 | App，x64 NSIS 安装包 |
| Android 7.0+ | App，arm64-v8a 单包 |
| iOS / iPadOS | 用 Safari 打开电脑地址，不提供安装包 |
| Linux | 从源码构建 |
| 电脑 / 手机浏览器 | 打开电脑地址即可使用，无需安装 |

## 快速开始

### 📥 下载

| 平台 | 文件 | 下载量 | 说明 |
| :--- | :--- | :--- | :--- |
| **macOS (Apple Silicon)** | `CC-Flash_1.3.3.2_aarch64.dmg` | ![](https://img.shields.io/github/downloads/bdpqlhk/CC-Flash/v1.3.3.2/CC-Flash_1.3.3.2_aarch64.dmg?style=flat-square&label=%E4%B8%8B%E8%BD%BD) | M1 / M2 / M3 / M4 芯片 |
| **macOS (Intel)** | `CC-Flash_1.3.3.2_x64.dmg` | ![](https://img.shields.io/github/downloads/bdpqlhk/CC-Flash/v1.3.3.2/CC-Flash_1.3.3.2_x64.dmg?style=flat-square&label=%E4%B8%8B%E8%BD%BD) | Intel 芯片机型 |
| **Windows** | `CC-Flash_1.3.3.2_x64-setup.exe` | ![](https://img.shields.io/github/downloads/bdpqlhk/CC-Flash/v1.3.3.2/CC-Flash_1.3.3.2_x64-setup.exe?style=flat-square&label=%E4%B8%8B%E8%BD%BD) | Windows 10 / 11 64 位 |
| **Android** | `CC-Flash-v1.3.3.2-android-arm64-v8a.apk` | ![](https://img.shields.io/github/downloads/bdpqlhk/CC-Flash/v1.3.3.2/CC-Flash-v1.3.3.2-android-arm64-v8a.apk?style=flat-square&label=%E4%B8%8B%E8%BD%BD) | ARM64 设备（Android 7.0+） |

前往 [Releases 页面](https://github.com/bdpqlhk/CC-Flash/releases/latest) 下载最新版本；iOS / iPadOS 用 Safari 打开电脑地址即可，无需安装包；Linux 参考[构建文档](docs/BUILDING.md)从源码构建。

### 一键安装（macOS）

```bash
# 自动检测芯片架构并从最新 Release 下载对应 dmg。
# 不走 api.github.com(未认证仅 60 次/小时/IP, 限流后失败), 而是让 releases/latest
# 的重定向终点告诉我们最新 tag —— 纯 github.com, 无配额, 发新版本无需改此脚本。
ARCH=$(uname -m)
if [ "$ARCH" = "arm64" ]; then
  PAT="aarch64"
else
  PAT="x64"
fi
TAG=$(curl -sIL -o /dev/null -w '%{url_effective}' https://github.com/bdpqlhk/CC-Flash/releases/latest \
  | grep -o 'tag/v[0-9.]*' | head -1 | cut -d/ -f2)
[ -n "$TAG" ] || { echo "无法解析最新版本号(检查网络后重试)"; exit 1; }
FILE="CC-Flash_${TAG#v}_${PAT}.dmg"
curl -L -o "$FILE" "https://github.com/bdpqlhk/CC-Flash/releases/download/$TAG/$FILE" || exit 1
hdiutil attach "$FILE"
```

### ⚠️ 首次打开提示

当前构建**未签名、未公证**，首次打开需要手动放行：

- **macOS**：右键点击 App → **打开** → 再次点击「打开」（若仍被拦截：系统设置 → 隐私与安全性 → 「仍要打开」）
- **Windows**：出现 SmartScreen 提示时，点击 **更多信息 → 仍要运行**
- **Android**：需在设置中允许「安装未知来源应用」

### 📋 更新日志

完整变更记录见 [CHANGELOG.md](CHANGELOG.md)。

### 三步上手

1. 打开 CC Flash，本地服务会自动启动（默认端口 `1688`，被占用时自动顺延）。
2. 手机或平板扫码，或在浏览器输入窗口显示的地址。
3. 拖入文件或输入消息，接收端直接在浏览器里下载或查看。

详细教程：[保姆级使用说明](docs/guides/保姆级使用说明.html) · [图文使用说明](docs/site/软件使用说明.html) · [常见问题](docs/FAQ.md)

## 从源码构建

```bash
# 前置：Rust 1.99+、Node.js 20+；macOS 需 Xcode CLT，Windows 需 MSVC Build Tools + WebView2
npm ci
npm run tauri dev      # 开发模式：前端热更 + Rust 增量编译
npm run tauri build    # 发布构建：.app / .dmg / .exe 等（精简形态，重型能力按需下载）
npx tauri build --features dist-full   # 离线全量包（可选）：额外嵌入鸿蒙/iPhone 无线投屏组件，适合无网/私有分发
```

测试与发版：

```bash
npm test               # Rust 单测（与 CI 同口径）
npm run check          # cargo check
cargo clippy -p wlan-flash-transfer-tauri --lib --features dist-full -- -D warnings  # 主程序零警告门禁（与 CI 同口径）
cargo clippy -p ccflash-engine --lib --bins -- -D warnings                           # 引擎 crate 零警告门禁
./scripts/release.sh X.Y.Z.W "release notes"   # 维护者发版
```

更多：[构建](docs/BUILDING.md) · [测试](docs/TESTING.md) · [发版](docs/RELEASING.md) · [代码风格](docs/CODE_STYLE.md)

## 文档

- [文档总览](docs/README.md)
- 使用：[保姆级使用说明](docs/guides/保姆级使用说明.html) · [图文使用说明](docs/site/软件使用说明.html) · [FAQ](docs/FAQ.md)
- 设计：[需求设计](docs/spec/需求设计文档.html) · [技术实现](docs/spec/技术实现文档.html) · [架构](docs/ARCHITECTURE.md) · [API](docs/API.md)
- 维护：[构建](docs/BUILDING.md) · [测试](docs/TESTING.md) · [发版](docs/RELEASING.md) · [路线图](docs/ROADMAP.md)
- 记录：[更新日志](CHANGELOG.md) · [历史改动记录](docs/history/)
- 其他：[官网页面](docs/site/官网页面.html) · [隐私说明](PRIVACY.md) · [安全模型](docs/SECURITY-MODEL.md)

## 安全与隐私

CC Flash 面向**可信局域网**（家庭、可信办公网）。桌面端默认对同一网络开放共享目录；在宿舍、公司、公共 Wi-Fi 等半可信环境，请在 CC设置中开启**访问令牌**，其他设备首次打开需输入 6 位配对码。

- 分享链接使用**一次性票据**：只能下载指定文件，10 分钟有效，下载即焚。
- 未开启访问令牌时，**公网来源默认拒绝**；请勿把服务地址暴露到公网。
- 系统剪贴板自动同步：**桌面端默认关闭**（需在 CC设置 显式开启）、**手机 App 与浏览器默认开启**；同步所有文本（含令牌、验证码），公共网络请勿使用。
- VPN / Tailscale 等远程组网会被视为局域网；连接不可信网络时请停止服务或开启令牌。
- Windows 首次监听端口时请允许「专用网络」；附近设备发现还需要 UDP `53318-53321`。

详见 [隐私说明](PRIVACY.md) · [安全模型](docs/SECURITY-MODEL.md) · [安全政策](SECURITY.md)。

## 参与贡献

CC Flash 以 [MIT 协议](LICENSE) 开源，欢迎 Issue、PR 和文档改进：

- 报告 Bug / 提建议：[GitHub Issues](https://github.com/bdpqlhk/CC-Flash/issues/new/choose)（桌面端顶栏也有「问题反馈」入口）
- 提交代码：先读[贡献指南](CONTRIBUTING.md)，PR 模板会逐项检查
- 报告安全漏洞：请走 [Security Advisories](https://github.com/bdpqlhk/CC-Flash/security/advisories/new)，不要公开开 Issue
- 互动请遵守[行为准则](CODE_OF_CONDUCT.md)

其他资料：[支持](SUPPORT.md) · [治理](GOVERNANCE.md) · [维护者](MAINTAINERS.md) · [作者](AUTHORS.md) · [路线图](docs/ROADMAP.md)

## 致谢

感谢 [Tauri](https://tauri.app)、[Vue](https://vuejs.org)、[axum](https://github.com/tokio-rs/axum)、[qrcode](https://github.com/soldair/node-qrcode) 等开源项目，以及所有提交 Issue、反馈和代码的贡献者。

## 许可证

本项目使用 [MIT License](LICENSE)。第三方依赖许可见 [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)；品牌与商标使用见 [TRADEMARK.md](TRADEMARK.md)。

---

Copyright © 2026-Present 李航坤.
