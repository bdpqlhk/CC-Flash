# 安全模型 · Security Model

> 面向贡献者与安全研究者的实现说明。漏洞报告流程见 [SECURITY.md](../SECURITY.md)；隐私说明见 [PRIVACY.md](../PRIVACY.md)。

## 1. 设计前提

CC Flash 是**局域网内、本地优先**的工具：一台设备启动本地 HTTP/WebSocket 服务，同一局域网内的其他设备通过浏览器或 App 访问。默认假设局域网是受信任的；需要访问控制时开启可选的访问令牌（PIN）。

- 不经过云端、不需要账号、默认不暴露公网。
- 服务端只监听本机所有网卡（含局域网 IP）；公网地址需要访问令牌（见中间件）。
- 桌面壳与移动 App 是 Tauri WebView；浏览器端是同一套前端 + 本机服务。

## 2. 资产

| 资产 | 说明 |
| --- | --- |
| 共享目录中的文件 | 用户上传/共享/下载的文件；可能包含敏感内容 |
| 聊天消息、文件历史、传输历史 | 局域网内可见的消息与文件元数据 |
| 访问令牌 / 配对码 | 可选的访问控制秘密 |
| 设备 id / 昵称 / 发现报文 | 局域网设备身份 |
| 分享票据 / 媒体会话令牌 | 短时、绑定文件/来源的下载与预览凭据 |
| 日志 / 诊断包 | 排障信息，可能含 IP、文件名、聊天预览 |

## 3. 威胁模型（简化）

| 攻击者 | 能力 | 主要风险 | 缓解 |
| --- | --- | --- | --- |
| 同网段其他设备 | 可访问 HTTP/WS、可发 UDP | 未授权读写、爆破 PIN、DoS | 可选 PIN、按来源退避/焦油坑、并发闸、路径校验 |
| 恶意网页（借受害者浏览器） | 跨源请求、`<a ping>`、`sendBeacon` | CSRF、读文件、停服、清日志 | Host/Origin/Sec-Fetch-Site 校验、CORS、CSP、控制接口仅回环 |
| 同机其他 App（尤其 Android） | 可访问 127.0.0.1 | 绕过“本机豁免” | 移动端启用令牌后对 loopback 也强制校验；控制接口仅 Tauri 命令 |
| 网络嗅探者 | 同一局域网（同网段）抓包 | 明文 HTTP 内容泄露 | 设计限制；建议受信任网络 + 访问令牌；不承诺 E2E |
| 恶意上传内容 | 上传任意文件 | 路径穿越、覆盖、执行 | canonical 路径校验、同名顺延、可执行文件不内联打开、大小/深度限制 |
| 供应链 | 依赖/构建产物 | 依赖漏洞、产物篡改 | 锁文件、CI 固定工具链、依赖清单、签名/公证按发布环境 |

## 4. 关键控制
- **前端异常上报**：`POST /api/ui-log` 仅接受回环来源（局域网设备 403），全局 60 条/分钟限流，消息经 CR/LF 剥除与长度截断后进服务日志——局域网设备无法借道注入伪造日志条目。
- **服务启停审计**：`server-audit-v1.jsonl`（数据目录）记录 service-start/stop 事件（JSONL 轮转，256 条 × 3 世代），仅本机可读（0600），不含敏感内容。

- **访问令牌（可选）**：HTTP `X-Access-Pin` 或 `?pin=`；WS 握手用查询参数。非本机来源、跨局域网 Origin、移动端启用后 loopback 均校验。失败按来源退避；局域网主机级焦油坑（累计失败后延迟 1/2/5s）；公网失败预算。
- **TOFU 设备绑定**：设备 id 持久化；换 IP 迁移窗口有限；拒绝空令牌 `bye`，降低抢注驱逐。
- **分享票据**：12 位十六进制、绑定文件大小/ETag、10 分钟、下载即焚；文件删除/同名重传失效；每来源配额与全局回收；已消费票据不能拼回整包（预算按文件大小/分块扣减）。票据表带代际：轮换/关闭令牌或切换共享目录后，失败回插不会复活已作废票据。
- **媒体会话**：短时、绑定来源 IP，用于缩略图/预览；长期 PIN 不进入 `<img>/<video>/<iframe>` URL。
- **路径与上传**：`safe_rel_path`、canonical 路径、Windows 尾随点/空格/ADS 校验、深度 ≤8、大小/磁盘预检、流式落盘、失败回滚、同名顺延。
- **浏览器边界**：Host 仅认 IP/localhost；CORS 只允许同源/局域网来源；CSP `script-src 'self'`、`object-src 'none'`、`frame-ancestors 'self'`；静态页面也走 CSP/安全头；跨源页面只允许投递类 POST，不允许读/删/开票。Tauri 壳 CSP 的 `connect-src`/`img-src` 保留 `http:`：页面源是 `tauri://localhost`，API 与预览指向 `127.0.0.1`/局域网 IP，CSP 无法按 CIDR 收窄 IP 段；`script-src 'self'` 是缓解核心。
- **2026-12-03 全仓审查修复**：TOFU 发现令牌持久化（`discovery-token`），跨 IP 迁移必须 token 一致，静默 90s 不再允许任意 token 接管；回拨探测全局最多 8 路并发、起线程前原子占点、端口抖动不重置 60s 节流、只回拨私网；下载的 MIME/inline 判定使用 canonical 真实相对名并加 `nosniff`，阻断符号链接 `photo.png -> real.html` 的同源脚本执行；分享目录高风险判定覆盖 `.ssh/.gnupg/.aws/.kube/.config/*`、Keychains、LaunchAgents 与系统目录；票据撤销 generation 在同一锁内校验，`RecentTicket` 带 generation；pet 窗 capability 与主窗拆分（无剪贴板/dialog/autostart）；退出先 `stop()` 再落盘，过期 `.ccimport` staging 会清理。
- **2026-12-04/05 加固**：发现报文的解析（来源/端口/字段清洗）与拒绝级联（TOFU 跨 IP、令牌降级、同 IP 防驱逐）抽成纯函数并配 18 个对抗单测，行为可回归；设备昵称缓存改为按“最近宣告”LRU 淘汰，伪造多源宣告挤不掉持续宣告的真实设备；HTTP 压缩只作用于文本内存响应，下载/预览（流式文件体）不压缩，避免压缩层破坏客户端下载链路；429 统一附 `Retry-After`；日志环拆为 warn/普通双 FIFO 并记录丢弃计数，普通日志洪水挤不掉 PIN 锁定等安全事件；并发闸值与日志/表容量常量收敛到 `config.rs` 单一出处；文件抽屉与二维码浮层的 Esc 关闭顺序按视觉层级排列。
- **2026-12-15 深检与健壮性批**：诊断导出/导入黑名单改无尾斜杠子串匹配，覆盖 debug 构建的 `com.ccflash.app.debug` 配置目录（原带尾斜杠写法漏掉该目录，debug 包内凭据可被 webview XSS 借 IPC 写出/写入）；Pet 窗关闭写偏好改走 `ui_pref_dir` 同源目录（消除 debug 包偏好目录分裂）；share/worker.rs stderr 读端改持续排空到 EOF（仅限制记录前 120 行），避免子进程写 stderr 触发 EPIPE。
- **设备发现**：UDP 宣告按来源限流且限流表有硬上限（4,096 条），伪造多源洪泛不会撑爆内存；IPv4/IPv6 组播 join 均跳过 VPN/虚拟网卡，v6 宣告侧同样不从公网 GUA 接口发出。**网段扫描与短代码探测是放大面**（一次请求数千 UDP 包）：只接受本机（回环）来源触发，局域网其他设备的 `scan:true` 降级为普通探测、`code` 直接 403；手动刷新 5s、自动扫描小网段 60s / 大网段 1800s 最小间隔（单轮 /16 实测约 5 分钟、约 294s，逐地址 `sendto` 的内核路由/邻居开销；探测 socket 非阻塞，缓冲满即丢弃，最坏情况也不会卡死，服务全程可用）；扫描范围自动推断为本机 /16 ∪ 历史设备 /24，合计 ≤131068 个地址，排除 169.254，自动扫描单飞。**回拨验证**（确认设备「能连上」）只对已通过 TOFU 绑定的设备执行，首见设备不回拨——伪造源 IP 的 UDP 无法借本机探测内网端口。**自动 /16 扫描**没有用户 CIDR 配置或 HTTP 配置端点：本机手动刷新 `{scan:true}` 可触发一轮，非回环来源仍降级；停止服务会尽快中止当前轮。发现日志会记录自动扫描的网段（不含用户隐私配置）。
- **控制面**：`/api/control/*` 仅回环（桌面 HTTP 日志面板）；移动端改走 Tauri 命令（**唯一例外** `favorites` 地址簿三条路由：无启停副作用且移动壳收藏设备需要它，仍受回环 + 跨站门控）；拒绝跨站 `Sec-Fetch-Site` 且无 Origin 的请求。
- **日志/诊断**：日志限长/限条；诊断包脱敏配置、日志，不含聊天/令牌；导出由用户主动触发。导出/保存目标路径按 canonical 与原始路径双匹配，拒绝 shell 启动文件（`.zshenv/.zprofile/.bashrc/.bash_profile` 等）、编辑器/终端「登录即执行」配置（`.vimrc/.gvimrc/.exrc/.emacs/.emacs.d/.config/emacs/.config/nvim/.config/fish/.config/systemd/user/.tmux.conf/.bash_aliases/.xprofile/.xinitrc`）、Windows PowerShell 两处 `Documents\WindowsPowerShell\`、`Documents\PowerShell\`、`.ssh/.gnupg`、Keychains、LaunchAgents/Startup、`/etc/profile.d/`、常见凭据/工具配置（`.gitconfig/.curlrc/.netrc/.npmrc/.cargo/config`、`.docker` 等）与应用自身配置目录前缀（`com.ccflash.app`，含 debug 构建的 `com.ccflash.app.debug`）。
- **Tauri 命令面（纵深防御）**：webview 内 IPC 参数由调用方控制，拖放 API 不是安全边界。悬浮球导入拒绝 `~/.ssh`、`~/.aws`、`~/.kube`、`~/.azure`、Keychains、Windows Crypto/Credentials、`~/.pgpass`、Bitwarden/1Password/KeePassXC 数据目录、Firefox profile 等敏感来源，并按文件名拦截 `.kdbx/.kdb`、浏览器 `Login Data`/`Cookies`/`logins.json`/`key4.db`；`open_path_cmd` 独立拦截可执行/脚本（前端黑名单只是第一层）。
- **更新检查**：只请求 GitHub Releases API；不执行远程代码；未签名/预发布明确提示风险。

## 5. 已知限制（设计取舍，不是漏洞）

- 局域网 HTTP 明文；同一局域网内的嗅探者可看到内容。需要强保密时使用受信任网络/访问令牌，或等待 HTTPS 规划落地。
- 默认无 PIN 时，同网段任何设备可读写共享目录；这是“零配置”的产品取舍，公共 Wi-Fi 请开启 PIN。
- 没有端到端加密、没有账号体系、没有服务端审计云存储。
- 浏览器在 `http://局域网IP` 下不是安全上下文，Service Worker/剪贴板 API 受限；这是浏览器策略。
- 文件预览依赖浏览器渲染；可执行/脚本文件不在应用内直接打开；用户仍需自行判断下载内容。
- 同一局域网内的恶意设备可伪造昵称/设备 id（无 PIN 时与伪造昵称同级）；PIN/TOFU 降低但不能完全消除。
- 原生 iOS 包未交付；Safari 行为受系统限制。

## 6. 报告

请使用 [GitHub Security Advisories](https://github.com/bdpqlhk/CC-Flash/security/advisories/new)，不要公开开 Issue。报告请附版本/平台/复现/PoC/影响。响应预期见 [SECURITY.md](../SECURITY.md)。

## 语音识别与文字 OCR 代理（/api/voice/iat、/api/ocr/baidu）
  本机服务只做转发：语音 PCM 与 OCR 图片经内置云端代理（`{base}/cloud/iflytek`、`{base}/cloud/ocr`）
  到上游（讯飞/百度），上游 Key 只存云端代理容器。2026-12-26 起客户端零配置零凭证
  （不读本地凭证文件与环境变量）；云端按来源 IP 限流防滥用，语音并发会话有名额上限。
  公网入口建议以 TLS 终止（明文 HTTP 下语音内容可被嗅探；绑定域名后 Caddy 自动证书）。
即获得该会话的最高控制权（`trust.rs` 对已验证连接恒 allowed）——因此连接码等同凭据，只通过线下渠道传递。2026-12-27 起填码直连的解析响应强制携带码绑定证明（`CCFLASH-CODE-PROOF-V1` 签名：access_code+nonce），客户端以用户输入码验签——恶意局域网应答方无法再冒充解析结果截获授权码；旧版本对端（无该证明）不适用填码直连，请使用附近设备点选（带指纹人工核对）或配对邀请。
- **会话链**：ticket（一次性，10 分钟）→ claim → resume cookie（5 分钟滑动 TTL）→ WS hello；控制租约 30s 需 `start_input` 心跳续期，输入注入只在租约有效期内生效。
- **viewer 页面**：单内联脚本页面，CSP `script-src 'unsafe-inline'` 为单文件伺服所必需（已知取舍）；其余安全头与主站一致。
- **局域网直连**：桌面共享与手机投屏的 WebRTC 均不配置公网中继（ICE 服务器列表为空），只使用同一局域网内直连。
- **组件分发（2026-12-22 能力包懒加载）**：鸿蒙 hosscrcpy、AirPlay 接收器与桌面共享引擎（`ccflash-engine` 二进制）不再嵌入发行包，点击对应功能入口时弹确认框列出所需组件，确认后经 `component_store` 从组件仓库下载（2026-12-24 起功能触发按需，不再首用自动拉取）：下载源为内置默认仓库（Gitee 公开仓库，`DEFAULT_COMPONENT_REPO`），可被环境变量 `CCFLASH_COMPONENT_REPO_URL` 或设置持久化覆盖；下载经系统 curl（`-fSL --retry`），**sha256 与构建期 spec 常量强校验，不匹配即删除残留**，临时文件原子 rename 发布；引擎二进制另加 `chmod 755` 与版本安装标记（`installed-<版本>`，版本升级自动重下）。无网络时对应功能给出明确提示，主程序其余功能不受影响。Android USB/无线投屏（scrcpy server）不受影响，落盘 0600 + 原子发布。`--features dist-full` 可选离线全量嵌入形态（私有分发）。
- **引擎进程边界**：引擎二进制与主程序唯一交互面是共享线协议（`protocol/`，stdio JSON 行 + 127.0.0.1 回环 TCP 帧通道，动态端口由引擎监听后经事件告知）——不开放任何网络监听端口；引擎崩溃由主程序进程边界兜底（EOF → 会话状态机收敛），不会扩大权限面。
- 每连接 = 一个讯飞计费会话；配额归服务端账号所有，前端无法绕过服务端直接访问讯飞。
- 图片二维码识别（jsQR）完全在前端本地解码，图片不经过任何第三方。
