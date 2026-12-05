# 常见问题 · FAQ

## 用户

**Q：需要联网/注册吗？**
不需要账号，也不经过云端。电脑启动本机服务，同一 Wi-Fi 下的设备用浏览器/App 访问；只有更新检查会请求 GitHub。

**Q：文件会上传到你们的服务器吗？**
不会。文件只在局域网设备与本机共享目录之间传输；项目没有云端服务。详见 [PRIVACY.md](../PRIVACY.md)。

**Q：设备显示「无法连接」（橙色空心点）是什么意思？**
本机能听到对方的发现宣告，但主动连接对方服务失败了——通常是对方开着防火墙、停在安全模式，或网络只允许单向通信。点该设备会直接提示原因，不会发起注定失败的发送。打开「故障诊断」第 6 项的发现日志可以看到回拨失败的具体地址与时间。

**Q：公司网络里电脑和手机在不同网段，附近设备互相看不到？**
组播不跨网段。CC Flash 现在会自动扫描本机所在网段和以前见过的设备所在网段（不需要配置）：点一次设备栏刷新即可触发；把对方加入地址簿（收藏设备）后，换网段也会自动探测到。仍找不到时用扫码/地址方式访问，或在「故障诊断」第 3 项输入对方 IP 做单播探测。

**Q：为什么浏览器看不到“周边设备”？**
浏览器端不做设备发现/直发（跨源与发现协议限制），请用桌面壳或 Android App 发现/直发；浏览器仍可上传/下载/聊天。

**Q：iOS 有 App 吗？**
当前不提供原生 iOS 安装包；用 Safari 打开电脑/另一台节点的地址即可。iOS 源图标仅预留。详见 README。

**Q：Linux 有安装包吗？**
当前从源码构建，CI 暂不发 Linux 预编译包；依赖 GTK/WebKit，见 [BUILDING.md](BUILDING.md)。

**Q：为什么 macOS/Windows 提示“无法验证开发者”？**
本地/未签名构建会触发 Gatekeeper/SmartScreen；正式签名/公证以 CI 产物为准。Release 说明会标注未签名风险。

**Q：访问令牌/PIN 是什么？默认安全吗？**
默认不开启，同网段设备可读写共享目录（零配置取舍）。公共 Wi-Fi 请在 CC设置开启访问令牌；开启后非本机来源需配对码。局域网 HTTP 是明文，不承诺端到端加密。详见 [SECURITY-MODEL.md](SECURITY-MODEL.md)。

**Q：文件存在哪里？卸载会删吗？**
默认共享目录 `~/CC-Flash`（可在 CC设置修改），卸载不会自动删除；聊天/偏好/令牌在应用数据目录。见 [PRIVACY.md](../PRIVACY.md)。

**Q：浏览器里能复制文件吗？**
能。文件卡片有「复制」按钮：图片（PNG/JPG/WebP 等）直接复制成图片，粘贴进聊天/文档即原图；其他类型复制一次性下载链接。桌面 App 的「复制」是把文件复制到系统剪贴板，在访达/资源管理器粘贴即得文件。

**Q：更新检查会上报什么？**
只请求 GitHub Releases API 获取版本列表；会向 GitHub 暴露 IP/常规 HTTP 头，不上报文件/聊天/使用统计。

**Q：剪贴板同步默认开吗？**
默认关闭；开启后任何文本（含令牌/验证码）都会在本机共享槽同步，请自行判断。见 PRIVACY。

## 贡献者

**Q：`npm test` 为什么串行？**
测试（当前 99 项）并行会同时打满全局上传闸（16），个别测试拿到 503 而非期望的 409；串行是测试隔离，不是业务回归。详见 [TESTING.md](TESTING.md)。

**Q：`tauri dev` 一启动就退出？**
本机正式版/其他实例占用了单实例守卫；先退出正式版。

**Q：可以加分片上传/双向同步/云同步吗？**
项目红线不做；见 [ROADMAP.md](ROADMAP.md)。欢迎讨论替代方案。

**Q：提交代码需要签 CLA 吗？**
不需要；提交即按 MIT 授权。见 [CONTRIBUTING.md](../CONTRIBUTING.md) 与 [AUTHORS.md](../AUTHORS.md)。

**Q：Logo/截图可以拿去用吗？**
代码 MIT；品牌资产（名称/Logo/图标/截图/安装窗美术）不属于 MIT，Fork 请更换并注明非官方。见 [TRADEMARK.md](../TRADEMARK.md) 与 [ASSETS.md](../ASSETS.md)。

**Q：发现安全漏洞怎么办？**
不要公开开 Issue；用 [Security Advisories](https://github.com/bdpqlhk/CC-Flash/security/advisories/new)，见 [SECURITY.md](../SECURITY.md)。

**Q：文档字体/第三方依赖许可？**
见 [THIRD_PARTY_LICENSES.md](../THIRD_PARTY_LICENSES.md) 与 [docs/assets/fonts/FONT-LICENSES.md](assets/fonts/FONT-LICENSES.md)。
