# CC Flash · Blazing-Fast LAN File Transfer

**English** | [简体中文](./README.md)

[![CI](https://github.com/bdpqlhk/CC-Flash/actions/workflows/ci.yml/badge.svg)](https://github.com/bdpqlhk/CC-Flash/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/bdpqlhk/CC-Flash?include_prereleases&label=release)](https://github.com/bdpqlhk/CC-Flash/releases)
[![Downloads](https://img.shields.io/github/downloads/bdpqlhk/CC-Flash/total.svg)](https://github.com/bdpqlhk/CC-Flash/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-yellow.svg)](LICENSE)

**CC Flash** is an open-source LAN file transfer tool: start the local service on your computer, then open the address or scan the QR code from a phone, tablet, or another computer. **No login, no cloud, no receiver install required** — speed is whatever your local network can do.

Tech stack: **Tauri 2 + Rust (axum) + Vue 3 + Vite**.

![CC Flash desktop](docs/assets/screenshot-desktop.png)

## Highlights

- **Conversational transfer** — files and messages share one timeline. Uploads appear as file cards with live progress, cancel, retry, batch groups, Markdown messages, and unread state.
- **File handling** — drag & drop / click / paste / whole-folder upload, large-file streaming, never overwrite same-name files, Range-resume downloads; downloads grey out the file card once clicked, and shared/copied links are bare URLs (one-time ticket links when the access token is on).
- **Nearby devices** — automatically discover other CC Flash nodes on the same LAN; across subnets it scans the local and previously-seen networks, and it automatically scans the local /16 (covering different VLANs on the same LAN) and previously-seen /24s — no CIDR configuration needed. Favorited devices join an address book that keeps probing after a network change. Tap to send directly, multi-select, or use manual `IP:port` / `#shortcode` sending. Devices that can be heard but not reached are marked "unreachable" and blocked from sending; the diagnostics dialog shows a per-device discovery log.
- **Remote desktop (desktop app only)** — two CC Flash desktops act as either end of a session: one shares its screen, the other joins via a connect code or LAN discovery to watch it live; keyboard/mouse control requires explicit authorization and only lasts for the session, and can be paused, resumed, or ended at any time. Trusted devices can be renamed locally (a note kept across reconnects) so you always know which is which. WebRTC end-to-end encryption; direct connections within the same LAN only — no public relay fallback. The capture/encode/streaming engine ships as a separate capability pack: when you use a feature that needs it, a confirmation dialog lists exactly what is missing and installs it from the built-in component repository (about 1.4 MB, offline afterwards).
- **Phone mirroring (desktop app only)** — Android phones mirror over USB or Wi-Fi (wireless debugging pairing on Android 11+); HarmonyOS uses its native mirroring component with wireless `IP:port` connections; iPhone / iPad mirror wirelessly (AirPlay receiver with a custom name and optional 4-digit PIN). Note: the AirPlay receiver ships for Apple Silicon only and is absent on Intel Macs; HarmonyOS mirroring is currently macOS-only as well (Windows plumbing is in place, pending the HDC tool component). Components download on demand: the installer stays small (macOS DMG around 3 MB) and clicking a feature that needs the HarmonyOS / iPhone wireless components opens a confirmation dialog listing exactly what is missing and installs it from the built-in component repository (Gitee, overridable in Settings) — after that they work offline. adb/hdc debugging tools always use the components downloaded by the app, never the local SDK. Android mirroring is unaffected.
- **Desktop floating QR** — an edge-docked QR dot for instant browser access, with multi-monitor support, edge snapping, and service-state hints.
- **Shared clipboard** — optionally sync the system clipboard, or send text to a specific device from the Send panel.
- **Voice input**: Tap the mic in the input box for live speech-to-text (iFlytek realtime transcription, Chinese/English mixed) — works out of the box with zero configuration: audio is relayed through the official cloud proxy and upstream keys never leave the cloud. Rate-limited per source IP on the cloud side.
- **In-image QR recognition**: Right-click / long-press an image file to auto-detect QR codes and copy the content; phone browsers also get a scan entry in the input box that supports both QR codes and text OCR (Chinese/English) via Baidu Cloud OCR — also zero-configuration through the cloud proxy (keys stay cloud-side, rate-limited per IP).
- **Consistent everywhere** — macOS / Windows / Android apps plus desktop and mobile browsers, all sharing the same timeline and interaction model.
- **Unified look** — six low-saturation themes × light / dark / follow-system; browsers and the mobile app follow the desktop's theme. 16px inputs and 40px touch targets, tuned for 320–1280px viewports.
- **Secure by default** — optional 6-digit access token, one-time share links, public-source rejection, a full CSP, concurrency quotas, and independent path guards on the Tauri command surface.
- **Updates & feedback** — built-in update checks; the desktop top bar opens the feedback form directly.

## Platform Support

| Platform | Support |
|---|---|
| macOS 11+ | App, Apple Silicon / Intel builds |
| Windows 10/11 | App, x64 NSIS installer |
| Android 7.0+ | App, single arm64-v8a APK |
| iOS / iPadOS | Open the desktop address in Safari; no app package |
| Linux | Build from source |
| Desktop / mobile browser | Open the desktop address; no install required |

## Quick Start

### Install

Download the latest build from [Releases](https://github.com/bdpqlhk/CC-Flash/releases):

- **macOS**: choose `_aarch64.dmg` for Apple Silicon or `_x64.dmg` for Intel, then drag it into Applications.
- **Windows**: download `_x64-setup.exe`.
- **Android**: download the `arm64-v8a` APK (Android 7.0+, mainstream 64-bit devices).
- **iOS**: open the desktop address in Safari.
- **Linux**: build from source with the [build guide](docs/BUILDING.md).

> macOS / Windows builds are currently unsigned: on macOS, right-click → Open the first time; on Windows, choose “More info → Run anyway” if SmartScreen appears.

### Three steps

1. Open CC Flash; the local service starts automatically (default port `1688`, auto-increments if taken).
2. Scan the QR code, or enter the address shown in the window on your phone or tablet.
3. Drop files or type a message; the other device downloads or previews it directly in the browser.

Guides (Chinese): [step-by-step guide](docs/guides/保姆级使用说明.html) · [visual guide](docs/site/软件使用说明.html) · [FAQ](docs/FAQ.md)

## Build from Source

```bash
# Prerequisites: Rust 1.99+, Node.js 20+; macOS needs Xcode CLT, Windows needs MSVC Build Tools + WebView2
npm ci
npm run tauri dev      # dev mode: frontend HMR + incremental Rust builds
npm run tauri build    # release build: .app / .dmg / .exe, etc. (slim form by default)
npx tauri build --features dist-full   # offline full bundle (optional): embeds HarmonyOS / iPhone wireless mirroring components
```

Tests and releases:

```bash
npm test               # Rust unit tests (same as CI)
npm run check          # cargo check
cargo clippy -p wlan-flash-transfer-tauri --lib --features dist-full -- -D warnings  # app zero-warning gate (same as CI)
cargo clippy -p ccflash-engine --lib --bins -- -D warnings                           # engine crate zero-warning gate
./scripts/release.sh X.Y.Z.W "release notes"   # maintainers
```

More: [Building](docs/BUILDING.md) · [Testing](docs/TESTING.md) · [Releasing](docs/RELEASING.md) · [Code Style](docs/CODE_STYLE.md)

## Documentation

- [Documentation index](docs/README.md)
- Usage: [step-by-step guide](docs/guides/保姆级使用说明.html) · [visual guide](docs/site/软件使用说明.html) · [FAQ](docs/FAQ.md)
- Design: [requirements](docs/spec/需求设计文档.html) · [technical design](docs/spec/技术实现文档.html) · [architecture](docs/ARCHITECTURE.md) · [API](docs/API.md)
- Maintenance: [building](docs/BUILDING.md) · [testing](docs/TESTING.md) · [releasing](docs/RELEASING.md) · [roadmap](docs/ROADMAP.md)
- History: [changelog](CHANGELOG.md) · [development history](docs/history/)
- More: [website](docs/site/官网页面.html) · [privacy](PRIVACY.md) · [security model](docs/SECURITY-MODEL.md)

Most linked documents are currently in Chinese.

## Security & Privacy

CC Flash is designed for **trusted LANs** (home or a trusted office). The desktop exposes the shared directory to the same network by default; on semi-trusted networks (dorm, office, public Wi-Fi), enable the **access token** in CC Settings. Other devices must enter the 6-digit pairing code on first open.

- Share links use **one-time tickets**: one file only, valid for 10 minutes, burned on first download.
- Without an access token, **public sources are rejected by default**; never expose the service address to the internet.
- System clipboard auto-sync is **off by default on desktop** (on by default in the mobile app and browsers); when enabled, all text (including tokens and verification codes) is synced. Leave it off on public networks.
- VPNs and overlay networks such as Tailscale are treated as LAN. Stop the service or enable the token on untrusted networks.
- On Windows, allow “Private network” when the firewall prompt appears; nearby-device discovery also needs UDP `53318-53321`.

See [Privacy](PRIVACY.md) · [Security Model](docs/SECURITY-MODEL.md) · [Security Policy](SECURITY.md).

## Contributing

CC Flash is open source under the [MIT license](LICENSE). Issues, pull requests, and documentation improvements are welcome:

- Report bugs / request features: [GitHub Issues](https://github.com/bdpqlhk/CC-Flash/issues/new/choose) (the desktop top bar also has a Feedback entry)
- Code contributions: read the [Contributing Guide](CONTRIBUTING.md) first; the PR template walks through the checks
- Security vulnerabilities: report privately via [Security Advisories](https://github.com/bdpqlhk/CC-Flash/security/advisories/new) — **never** a public issue
- Please follow the [Code of Conduct](CODE_OF_CONDUCT.md)

More: [Support](SUPPORT.md) · [Governance](GOVERNANCE.md) · [Maintainers](MAINTAINERS.md) · [Authors](AUTHORS.md) · [Roadmap](docs/ROADMAP.md)

## Acknowledgements

Thanks to [Tauri](https://tauri.app), [Vue](https://vuejs.org), [axum](https://github.com/tokio-rs/axum), [qrcode](https://github.com/soldair/node-qrcode), and everyone who filed issues, sent feedback, or contributed code.

## License

Released under the [MIT License](LICENSE). Third-party licenses are listed in [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md); brand and trademark usage is covered by [TRADEMARK.md](TRADEMARK.md).

---

Copyright © 2026-Present 李航坤.
