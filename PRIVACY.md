# 隐私说明 · Privacy

> 生效日期：2026-11-30。CC Flash 是本地优先的局域网工具；**项目不运营云端服务，不收集遥测，不需要账号**。

## 1. 我们不收集什么

- 没有账号、注册、登录、手机号/邮箱采集。
- 没有分析 SDK、埋点、广告、崩溃上报或使用统计。
- 文件、聊天、剪贴板内容不会上传到项目维护者的服务器。
- 诊断包/日志只保存在本机，只有你主动导出并发送时才会离开设备。

## 2. 本机处理的数据

| 数据 | 用途 | 默认位置 |
| --- | --- | --- |
| 共享文件 | 局域网内上传/下载/分享 | 桌面默认 `~/CC-Flash`（可在 CC设置修改） |
| 聊天消息、文件历史、传输历史 | 时间线与刷新恢复 | 应用数据目录（由 Tauri `app_data_dir` / `app_config_dir` 决定） |
| 昵称、头像、主题、偏好 | 界面与身份显示 | 应用偏好目录 / 浏览器 localStorage |
| 访问令牌、配对码、设备 id | 可选的局域网访问控制 | 应用偏好目录；不会上传 |
| 访问日志 | 服务中心排障 | 内存/本机日志；可清空/导出 |
| 诊断包 | 你主动导出时打包版本、脱敏配置、日志 | 你选择的导出位置 |

应用数据目录示例：macOS `~/Library/Application Support/com.ccflash.app`；Windows `%APPDATA%\com.ccflash.app`；Linux `~/.local/share/com.ccflash.app`；Android 为应用私有目录。共享目录默认是用户主目录下的 `CC-Flash`。

## 3. 网络请求

- **局域网**：HTTP/WebSocket 文件与聊天、UDP 多播/广播设备发现，仅在同一网络内。
- **更新检查**：应用会请求 GitHub Releases API（`api.github.com`）检查新版本；该请求会向 GitHub 暴露你的 IP 与常规 HTTP 头。可在不需要时忽略更新，或通过防火墙阻止该域名。
- 不调用广告、分析、云存储或第三方登录服务。

## 4. 剪贴板

“系统剪贴板自动同步”：**桌面端默认关闭**（CC设置 开启）；**手机 App 与浏览器默认开启**（在聊天输入框粘贴即回传；手机 App 另会把对端改动写入系统剪贴板，浏览器不会自动写系统剪贴板，可在输入栏点「粘贴」取用）。应用会把系统剪贴板文本写进本机服务的共享槽，并把共享槽变化写回本机剪贴板。所有文本（含令牌/验证码）都会同步，公共网络请勿使用。

## 5. 保留与删除

- 共享文件：由你删除；卸载应用不会自动删除共享目录。
- 聊天/历史/偏好/令牌：位于应用数据目录；卸载时按平台选择是否一并删除，或手动删除该目录。
- 日志/诊断包：可清空；导出的文件由你保管。
- 浏览器端：清除站点数据会删除 localStorage/PWA 缓存。

## 6. 安全提示

局域网 HTTP 默认是**明文**；同一 Wi-Fi 下的嗅探者可能看到传输内容。需要访问控制时请开启访问令牌，详见 [SECURITY.md](SECURITY.md) 与 [docs/SECURITY-MODEL.md](docs/SECURITY-MODEL.md)。本项目不提供端到端加密承诺。

## 7. 儿童与敏感数据

CC Flash 不是面向儿童的服务，也不要求年龄信息。请勿通过共享目录传输你不希望同网段设备看到的敏感文件。

## 8. 变更与联系

本说明随代码更新；重大变化会在 [CHANGELOG.md](CHANGELOG.md) 与 Release 说明中标注。隐私问题请通过 GitHub Issue（不要公开敏感信息）或 [Security Advisories](https://github.com/bdpqlhk/CC-Flash/security/advisories/new) 联系维护者。

---

**English summary:** CC Flash is a local-first LAN tool. The project operates no cloud service, collects no telemetry, and requires no account. Files, chat, clipboard, tokens, logs and diagnostics remain on your devices unless you explicitly export/share them. The app talks to your LAN and, for update checks, to `api.github.com`. Clipboard sync is off by default on desktop; on by default in the mobile app and browsers. LAN HTTP is plaintext unless you add your own transport security; use the optional access token on untrusted networks. See `SECURITY.md` and `docs/SECURITY-MODEL.md`.
