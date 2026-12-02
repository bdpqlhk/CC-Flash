# 美术与素材 · Assets

本文件说明仓库内非代码素材的来源与许可。代码许可见 [LICENSE](LICENSE)；品牌使用规则见 [TRADEMARK.md](TRADEMARK.md)。

## 品牌 Logo 与应用图标

- `assets/brand/ccflash-logo-1024.png`：透明底品牌母版（项目所有者提供的 Logo，1024×1024，供切图/文档使用）。
- `public/logo-v20261130.png`、`public/icon-192-v20261130.png`、`public/icon-512-v20261130.png`、`src-tauri/assets/favicon.png`：Web/PWA/favicon 资源（版本化文件名用于规避 Service Worker/浏览器缓存旧图）。
- `src-tauri/icons/`：macOS `.icns`、Windows `.ico`、Android/iOS 图标与 Windows Tile 资源；由母版生成并做透明/限色压缩。
- 品牌资产由项目所有者确认用于本项目；**不属于 MIT 代码许可**，Fork 请更换，见 [TRADEMARK.md](TRADEMARK.md)。

## 安装窗资源

- `src-tauri/dmg-assets/background.png`：自定义 DMG 安装窗背景（含箭头、猫插画与说明文字）。
- `src-tauri/dmg-assets/doc-icon*.png` / `doc-icon.icns`：帮助文档问号图标；形状参考 Material Icons `help`（Apache License 2.0），由项目重新着色/描摹。
- `src-tauri/dmg-assets/volume-icon.icns`：DMG 卷图标。
- `src-tauri/dmg-assets/应用程序打不开怎么办.rtf`：安装帮助文档正文（随 DMG 分发的版本，TextEdit 原生打开）。
- `src-tauri/dmg-assets/应用程序打不开怎么办.doc`：帮助文档的可编辑源文件（不随 DMG 分发）。
- 安装窗美术为项目品牌资产，不属于 MIT 代码许可。

## 文档截图

- `docs/assets/screenshot-*.png` / `.webp`：应用界面截图，使用演示昵称/文件；不含真实用户数据。
- `docs/assets/ccflash-demo-qr.png`：演示用二维码。
- 截图仅用于介绍 CC Flash；Fork 请替换为自己的界面截图，见 [TRADEMARK.md](TRADEMARK.md)。

## 文档字体（SIL Open Font License 1.1）

`docs/assets/fonts/` 包含：

- **Cubic 11**（`cubic-11.woff2`）— OFL 1.1
- **Silkscreen**（`silkscreen-*.woff2`）— OFL 1.1
- **ZCOOL QingKe HuangYou**（`zcool-qingke-huangyou-400-latin.woff2`）— OFL 1.1

完整 OFL 文本见 [`docs/assets/fonts/OFL.txt`](docs/assets/fonts/OFL.txt)，字体来源与版权见 [`docs/assets/fonts/FONT-LICENSES.md`](docs/assets/fonts/FONT-LICENSES.md)。字体仅用于文档站点，不随应用安装包分发。

## 重新生成图标

```bash
# 平台图标（macOS/Windows/Android/iOS）
npx tauri icon assets/brand/ccflash-logo-1024.png

# 自定义安装窗 DMG（macOS，需 Xcode CLT 的 SetFile/Rez；会设置卷/文档自定义图标位）
bash scripts/rebuild-dmg.sh
bash scripts/verify-dmg.sh src-tauri/target/aarch64-apple-darwin/release/bundle/dmg/CC-Flash_1.3.0_aarch64.dmg
```

> 注意：`.icns` 内的 PNG 必须是 RGBA（color type 6）；不要在 icns 中塞 pngquant 调色板 PNG，否则 IconServices 可能显示彩色噪声。详细原因见 [docs/history/整个过程历史改动记录_2026-11-30.html](docs/history/整个过程历史改动记录_2026-11-30.html)。

## 不包含的素材

- 不包含 Apple、Microsoft、Google、Tauri、Vue 等第三方 Logo。
- 不包含旧版 emoji 品牌图标；截图中的旧版图标仅作为历史界面记录，若用于宣传请替换为当前 Logo。
