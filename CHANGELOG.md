# 更新日志 · Changelog

本项目的所有正式版本都会在 [GitHub Releases](https://github.com/bdpqlhk/CC-Flash/releases) 发布完整说明；
逐日的开发过程记录见 [docs/整个过程历史改动记录_*](./docs/) 系列文档。

本文件只保留**最近版本的摘要索引**，便于快速了解演进节奏。

## 最近版本

### 2026-12-03（已发版 v1.3.1.3，prerelease/未签名）

- 🔒 全仓六轮深度审查与健壮性修复：确认 7 项 P1、约 20 项 P2，全部代码级修复。TOFU 跨 IP 迁移要求持久化 token；回拨探测原子占位 + 8 路配额 + 端口抖动不重置；下载 canonical 名 + nosniff 修复符号链接 inline XSS；IPv6 `%zone` 直发与分享地址；上传队列 401 暂停/恢复；iOS Safari 令牌下载保留用户激活。
- 🛰 **默认自动 /16 全量扫描**：移除「CC设置 → 跨网段扫描」与 CIDR 配置，自动扫描本机所在 /16（覆盖同 LAN 不同 VLAN）与历史设备 /24；单飞，200 台/批、批间 100ms。单轮 /16 实测约 **5 分钟**（约 6.5 万主机 × 4 个发现端口，逐地址 `sendto` 的内核路由/邻居开销），因此大网段自动扫描间隔设为 **30 分钟** 控制占空比，手动刷新不受该间隔限制；实测自动发现本机 /22 之外的 `10.161.18.46` 并回拨成功。
- 🖥 平台：Windows socket2 双栈、macOS 双栈自检修复；Android 停止/启动同步保活服务；pet 窗 capability 最小化；退出先 stop 再 flush，补 peer-bindings/cache/favorites；过期 `.ccimport` staging 清理；分享票据 generation 锁内校验；`devices:changed` 真正广播（修复误写成自我递归导致每秒空转线程且事件永不发出）；发现日志不再被已绑定设备 3s 心跳的伪「换址」刷屏；`/16` 探测 socket 改非阻塞，避免 ARP 队列满时整轮卡死。
- 🧹 工程：api-push 增加 main 分支与二进制密钥扫描；Gradle SHA-256；LaunchAgent 迁移；DMG 图标失败即失败；iOS 实验 ATS 收窄；移除含本机路径的 diagram 元数据；CI 增加 macOS/Windows 编译与前端单测门禁。
- ✅ 全功能自测 3 遍（run-selftest 各 3 轮 p1/p2/p3 全 0，共 177 项）+ 发现专项 3 轮 40/40（地址簿、单播/短代码探测、WS `devices:changed`/`presence`、bye 清理）+ 产物瘦身 3 遍（DMG UDBZ 2,598,104 B < UDZO 3,193,927 B；卷图标原版 9,606 B 最优；安装窗 background 7,294 B / doc-icon 4,355 B；应用二进制 4,234,752 B）+ p4 八档视口 3 遍 19/19。`cargo test` 72/72、clippy 0、`node --test` 全通过；真实网络手动 /16 扫描实测约 294s、服务全程可用，符号链接 PoC 由 inline 变 attachment，正常预览不回归。

### 2026-12-02 晚（开发中，未发版）

> 2026-12-03 已移除手动 CIDR 设置，改为默认自动 /16 扫描；以下为当时的实现记录。

- 🛰 **自定义跨网段扫描**：桌面「CC设置 → 跨网段扫描」与手机 App 设置页可手动填写内网 IPv4 CIDR（每行一个，最多 8 段、单段 ≤/16；重叠/相邻网段合并后合计 ≤131068 个地址；公网/回环/169.254 拒绝）。自动推断不到的 VLAN 也能找到设备：保存即扫一轮，之后上一轮结束后间隔 300 秒复扫，也可点「立即扫描」；50 台/批、批间 1.5 秒，停止服务、端口变化或改配置会尽快中止当前轮。
- 🔒 配置读写只走应用内 Tauri 命令，不注册 HTTP 配置端点；本机手动刷新可触发一轮扫描，非回环来源降级。发现日志只写「N 个自定义网段」，不把用户配置的内网 CIDR 下发给局域网设备。服务未启动/发现未就绪/socket/线程失败会返回明确原因，不再谎称已开始；相同配置再次保存不会打断正在跑的长扫描。
- 🩹 **健壮性修复**：配置读取前检查大小（>64KB 按损坏处理）、区分读取/解析失败；保存改为同步写盘并回传 `persisted`；列表/范围/代次一次快照，避免「旧范围 + 新代次」跑满整轮；pending 补扫不再被并发启动吞掉；启动前同步预检并创建 socket/probe，`Started` 才代表真的开始发；本机地址跳过并在进度中扣除；回包节流表超限时保留最新 128 条。
- 🖥 前端：读取未完成时禁用保存（防止空文本框清空已存配置）；有未保存修改时禁用「立即扫描」；每 5 秒轮询按值比较、不覆盖草稿、旧响应不覆盖新状态；移动壳输入框 16px（iOS 聚焦不缩放），禁用态有视觉反馈。
- ✅ 门禁（3 轮）：`cargo check` 通过；`cargo test` **73/73**（新增 4 条）；`cargo clippy --lib -- -D warnings` 0 警告；`npm run build` 通过；Playwright 桌面/移动/预览 **32/32**。真实环境验证：重叠配置合并 254 个地址、尾部空斜杠/超大字面被拒、发现日志脱敏、含本机地址时按「255 计划 − 1 本机 = 254」计数、损坏/超大/1000 条无效配置分别给出明确告警。

### 2026-12-02（已发版 v1.3.1.2，prerelease/未签名）

- 🖥 **附近设备名称完整展示**：桌面设备栏名称由单行省略改为最多 3 行、手机设备页 2 行，20 字符昵称不再被截断。
- 🤖 **Android 本地网络权限误报修复**：仅在 Android 17+（API 37）申请 `ACCESS_LOCAL_NETWORK`，Android 16 及以下不再申请（此前会被系统直接判 DENIED，装完即误报“未授予本地网络权限”）；与通知权限分开申请，真实拒绝时改为可“去设置”的弹窗。
- 🏷 **自动昵称后缀改为 A-Z**：`设备名-随机字母`（如 `Xiaomi 17 Pro Max-O`），设备名上限 15→18 字；旧数字后缀自动迁移，手动昵称优先不变。
- 📦 **安装包继续瘦身**：`icon.icns` 349,479→114,316 B（−67.3%）、卷图标 26,112→9,606 B（−63.2%），最终 DMG 约 2.59 MB（UDBZ）。
- 🔎 附近设备发现增强（参考 LocalSend 1.19 设计）：**默认自动网段扫描**——不加设置项，后端自动推断本机网卡真实子网 + peer-cache/地址簿历史设备所在 /24（最多 8 段、每段 ≤1024 地址、排除 169.254），**分级发现**只在组播/广播/单播心跳 1s 零确认时才扫（自动扫描 60s 最小间隔），解决企业多 VLAN 下电脑与手机互相看不到的问题；真实环境实测启动后扫到另一 /24 的 Xiaomi 17 Pro。
- 📡 **宣告三连发**（0/500/2000ms）在启动、手动刷新、新网卡入组时触发；**确认制回拨**：新设备首次登记时本机向对方 `/api/devices` 发轻量 HTTP 探测，失败标为「无法连接」（橙色空心点），点卡片直接拦截并提示原因；**发现日志**（环形 200 条，随 `/api/devices` 下发最近 50 条）记录首次发现/换址/可达/不可达/扫描/探测/刷新/地址簿，诊断弹窗第 6 项按类型着色展示。
- ⭐ **手动地址簿**（`favorites.json`，≤32 条，`/api/control/favorites` 仅本机）：收藏设备 = 置顶 + 写入地址簿，之后永久参与单播探测；**`#短代码`**：诊断弹窗输入 `#251` 对本机每个 /24 前缀拼末段数字各探一次。
- 🛠 自测中修复 1 个 bug：大网段（/22）截 /24 时误用网段起始地址，推断出扫 `10.161.116.0/24` 而漏掉本机所在的 118 段；改为以本机/历史 IP 为锚点，加单测锁住。
- ✅ 门禁：`cargo check` 零警告；`cargo test` 63/63（新增 7 条）；`npm run build` 通过，前端产物 328.48 kB（低于改前 328.96 kB）；`node --test` 32/32。真实环境（macOS dev 版 + Playwright）验证 11 项通过，详见历史改动记录。
- 🔍 **第 8 轮全量三遍深查**（五路并行全读 ~28,000 行 → 逐条亲验 → 跨边界/六端矩阵/对抗裁决）：无 P0；**P1 ×2、P2 ×4、P3 ×23**，修复 27 条，6 条为设计决策不改（`panic=abort`、电池优化权限、浏览器端剪贴板默认关、`run_blocking` 超时语义、PIN 设置锁内落盘、Android `onDestroy` 停 Rust 服务需架构调整）。
- 🐛 **P1-2（本轮引入）** 移动壳收藏设备调 `POST /api/control/favorites` 必 403（`mobile_client_only()` 对移动构建的 `/api/control/*` 一律拒绝），地址簿在 Android/iOS 完全不可用——中间件对 `favorites` 三条路由豁免，保留回环 + 跨站门控。**P1-1** 昵称/手动发送地址/诊断 IP 三处输入框 Enter 无 IME 守卫，中文用户按回车选词会提交半截拼音——统一走 `onEnterKey(e, fn)`。**P2** Esc 关配对框绕过 `snoozePin` 改为同语义；网段扫描/短代码限本机来源 + 手动 5s 间隔（实测非回环 `scan:true` 两次间隔 2s 均 200 的放大面已关）；导出黑名单补 vimrc/emacs/fish/systemd/PowerShell profile 等 13 项；导入黑名单补 pgpass/Bitwarden/1Password/KeePassXC/浏览器 Login Data 与 Cookies。
- 🛠 **P3**：回拨验证仅对 TOFU 已绑定设备执行；绑定表/地址簿写盘失败加错误日志；IPv6 宣告侧过滤公网 GUA；`bind_dualstack` 自检 300ms 内循环等探针（真实客户端抢连不再误回落纯 IPv4）；删除接口的 `active_uploads` 死防线改为注释说明真实保护机制；票据消费补审计日志；`reveal_path_cmd` iOS 显式 Unsupported；日志入队 O(2000) 扫描改计数器；票据路径 Range 超界 end 与主路径同样 clamp；ZIP 打包字段加 debug_assert；`open_lan` 注释与"移动端始终开放"行为对齐；前端：PIN 走 `X-Access-Pin` 头不再拼 URL、上传 XHR 429 改读 `pinRequired` 字段不靠文案、`shareFile` 移动壳 `lanIp="--"` 守卫、`loadFiles` 1.5s 复核加 epoch、`chatHtml` 缓存 key 防御式取值、`app-toast`/`mq` 监听补 `setupDisposed`/`onUnmounted` 清理、剪贴板延迟启动加卸载守卫、手动发送空目标先判空、两处非按钮元素补 role/tabindex/键盘、`main.js` 全局 errorHandler（Vue errorHandler + unhandledrejection + error，3s 节流 toast）；平台：托盘失败兜底全平台、`env::args` → `args_os`、下载文件名按字节截断保留扩展名、qr-pet 重复 `CloseRequested` 删除、`file_paths.xml` 死配置删除。
- ✅ 门禁升级：`cargo clippy --lib -- -D warnings` 本地 0 警告并加入 CI；`cargo test` **69/69**（+6）；`node --test` 32/32。真实验证：dev 版 P2-1 四项（非回环降级/403、回环 5s 间隔、候选排除 169.254）通过；Playwright P1-1（IME Enter 不提交、普通 Enter 提交）与 P2-4（Esc 后 60s 免打扰 + toast）通过；P1-2 门控组合五项（回环 200/非回环 403/其他控制接口 403/WebView 放行/跨站 403）通过，Android 真机未验。

### 2026-12-01（已发版 v1.3.1.1，prerelease/未签名）

- 🔍 第 7 轮三遍全量深度检查（后端 11,367 行 + 壳/Android/CI/脚本 + 前端关键路径）：未发现 P0/P1，修复 12 条 P2。
- 🖥 服务端：`stop()` 不再持 `running_slot` 全局锁做 UDP bye 网络 IO；IPv4 组播 join 补 VPN/虚拟网卡过滤（与 v6/发送侧一致）；发现限流表加 4,096 条硬上限（防伪造多源洪泛撑爆内存）；`/api/info` 与 `/api/control/status` 的偏好读盘移入 `spawn_blocking`；删除 `upload_cancel` 从未生效的"在途取消"死分支；分享票据表加代际校验，`put_ticket` 不再复活已作废票据；Windows「在文件夹中显示」剥 `\\?\` 前缀且进程拉起失败不再误报成功；悬浮球导入改异步查盘。
- 🛡 纵深防御：`save_text_file_cmd` / `export_diagnostics_cmd` 路径守卫改为 canonical + 原始路径双匹配，补齐 `.zshenv/.zprofile/.bash_profile/.gitconfig/.cargo/config/.npmrc/.netrc` 等；悬浮球导入拒绝 `~/.ssh`、`~/.aws`、`~/.kube`、Keychains、Windows Credentials 等敏感目录。
- 📦 发版链路：`release.sh` 二进制守卫循环后恢复 `pipefail`；远端 tag 删除复核改为不走管道（网络失败不再误判为"已删除"）；`api-push.sh` 私钥文件名守卫与 `release.sh` 完全同源（补 `.env`、`key.properties`、`id_dsa`、`.cer/.der/.p7b/.p7c` 等）；`sw.js` 预缓存失败不再 `skipWaiting`（避免旧缓存被删后离线壳静默退化）；Pet 关闭 pref 改原子写。
- 🖼 安装窗：窗口 560×420，说明文字上移到图标标签下方，帮助文档移至说明文字下方右侧；图标 `icon.icns` 补全 128/256/512 档位（pngquant 限色后转回 RGBA，446 KB），Finder 104pt 显示清晰。
- 📄 安装窗帮助文档由 `应用程序打不开怎么办.doc` 改为 `.rtf`（`textutil` 转换，TextEdit 原生打开，文本与排版逐字节核对一致）；`rebuild-dmg.sh` / `verify-dmg.sh` / `slim-pass3.sh` 中的文件名与 AppleScript 布局项名同步更新，`.doc` 保留为可编辑源文件。
- 🌐 浏览器「⋯」菜单移除「检查更新 / 下载最新版」「软件介绍」两项（桌面壳侧栏与手机 App 设置页入口保留）。
- 📚 README 按开源项目标准重写（中英文），详细设计/历史保留在 `docs/`。
- ✅ 已通过 `scripts/release.sh` 发布 **v1.3.1.1**（2026-12-01；tag 与 main 已推送；未签名/未公证，Release 标记 prerelease，含 macOS x64/aarch64 DMG、Windows x64 安装包、Android arm64 APK）。

### 2026-11-30（已发版 v1.3.1，含 v1.3.0.1–1.3.0.6 中间版本）

- 🎨 品牌 Logo 全端替换：透明底橙色双向箭头 + 闪电 + Wi-Fi 弧线；macOS/Windows/Android/iOS/Web/PWA/favicon/DMG 卷图标统一，去掉黑底与侧栏蓝色光晕。
- 🏷 应用显示名修复：DMG 安装窗应用目录改为 `CC Flash.app`（macOS 程序坞标题取 `.app` 文件名，仅设置 `CFBundleDisplayName` 不生效）；可执行文件/`CFBundleExecutable` 同步改为 `CC Flash` 并重新签名，权限弹窗与活动监视器也显示新名；旧用户升级后请删除旧 `CC-Flash.app`。
- 🔄 开机自启修复：旧的 `~/Library/LaunchAgents/CC-Flash.plist` 指向 debug 二进制，已更新为 `/Applications/CC Flash.app/Contents/MacOS/CC Flash --hidden` 并重新加载。
- 🌐 浏览器标签 favicon 缓存修复：`logo/icon` 改为 `-v20261130` 版本化 URL，Service Worker 缓存升到 v6；旧标签页需刷新/重开一次。
- 🖼 安装窗资源修复：卷根自定义图标位 `SetFile -a C` 改设到挂载后的卷根（只在 staging 设置不会继承）；`verify-dmg.sh` 新增卷/文档 C 位断言；截图核对无裁切。
- 🌐 浏览器顶栏文字 “CC” 改为 `logo.png`，与桌面侧栏/应用图标/安装窗统一；八档视口（1280–320）无横向溢出、输入栏可见、触屏 16px。
- 🧪 最新代码三轮全功能自测（p1 22/22、p2 13/13、p3 24/24 ×3，共 177 项）与八档 UX 19/19 通过；Rust 单测 56 项串行 ×3 通过。
- 🛠 测试脚本改为真实「＋ → 文件」上传入口（原直接 `set_input_files` 绕过目标绑定误报失败）；`npm test`/CI 改串行，避免并行测试打满上传闸拿到 503。
- 📦 三遍产物瘦身：icns 230,588→106,719 B、卷图标 44,659→31,581 B、icon.png 32,259→13,142 B；最终 DMG 2,610,792 B、应用 4,313,176 B（应用比换 logo 前小 36,596 B）。
- 📚 开源准备：`.gitignore` 三遍审计、社区资料（贡献/行为/安全/支持/治理/作者/品牌/素材/隐私/安全模型）、开发文档（架构/API/构建/测试/发版/路线图/FAQ/代码风格）、CI/Dependabot/CODEOWNERS、第三方依赖与字体许可、品牌母版与截图 Logo 更新。
- 📣 桌面主页面顶栏新增「问题反馈」入口（复制链接 / 二维码 / 浏览器同排），点击在系统浏览器打开第三方收集表单；链接集中在 `src/config.js` 的 `FEEDBACK_URL`，当前为问卷星反馈表。
- ✅ 已通过 `scripts/release.sh` 发布 **v1.3.1**（2026-11-30；tag 与 main 已推送，Release 为未签名 prerelease）；v1.3.0.1–1.3.0.6 中间 tag 与 Release 已清理，仅保留 v1.3.0 与 v1.3.1。仓库已公开。

### 2026-11-29 收尾复查（同一工作树，第 6 次全量三遍法）

- 🔁 全文通读约 2.4 万行（后端/前端/平台/发版链路）+ 逐条亲验 + 功能点×六端对抗裁决：**未发现新的 P0/P1**；此前两轮 20 项修复逐条回归核验全部通过
- 🔒 修复聊天 id 高水位落盘窄竞态（写盘确认后才放行 pending，磁盘值保证 ≥ 最新 id，杜绝重启后 id 复用）
- 🛡 浏览器静态 CSP 收紧：`connect-src` 去掉 `ws: wss:` 任意主机放行，同源 WebSocket 由 CSP3 http→ws 升级规则覆盖（能运行页面的内核均已支持）
- 🚦 断点查询/上传状态/取消接口增加单来源并发限额（全局 8 之外按来源限 2，单设备不再挤占全局闸）
- 🎫 已消费票据满额时改为回收"最早过期"记录（与分享票据同策略，续传会话不再被任意驱逐）
- 🖱 前端可执行黑名单与后端对齐（补宏文档/镜像/CHM/RTF 等 21 个扩展名，点「打开」改走"定位到文件夹"）

### 2026-11-29（随 v1.3.1 发布）

- 🛠 二次三遍复审：修复 v4-mapped 地址被折成 `::`、所有 IPv4 客户端共用 32 连接配额的 P0 回归
- 💬 20 万字符消息气泡限高 60vh 内部滚动；引用快照截断 200 字，直发引用标记“外部引用”，删除消息级联清引用
- 📁 上传增加 sender_id，文件卡片与文本消息统一归属；`/api/files` 重启后仍可按上传者搜索
- 🎫 已消费票据复用预算 min(4MB, 文件/4)，阻止分块拼回整包（已于同日三次审查改为按文件大小并支持断点续传）
- 🌐 浏览器更新检查 CSP 放行 `api.github.com`；sender_id 改 Rust pref；传输历史 300ms 合并写
- 📱 移动设置新增“本机服务”停止/启动/重启；触屏 16px 输入与 40px 热区；iPad 发送面板跟随 visualViewport
- 🖥 Windows 偏好/传输历史原子写改为 `.bak` 回滚；安装窗补卷图标；应用目录保持 `CC-Flash.app` 避免升级双应用
- 🚀 api-push 大文件改临时 JSON + `--input`；先建 tag object 再 PATCH ref；CI 增加 Android test 门禁与 aapt 落盘

### 2026-11-29 三次全量审查（同一工作树）

- 🔐 访问令牌增加局域网主机级焦油坑：累计失败 60/200/600 次后 PIN 尝试延迟 1/2/5s，抵消轮换源地址绕过单 IP/单 /64 退避
- 💾 聊天/文件/剪贴板“快照+保存序号”进同一临界区，`stop()`/`ExitRequested` 同步 flush；修复并发时旧快照后落盘导致丢最后一条/已删消息复活
- 💬 删除消息同时清前端引用 HTML 缓存；`loadChat` 签名包含引用状态
- 🎫 分享票据整页预取改为打开面板/翻页/排序 5s 节流、上传期间暂停；每来源 256 张、全局满额回收最早过期；开 PIN 时 `bytes=N-` 可断点续传（预算=文件大小，拒绝从 0 重放）
- 📤 上传长文件名预检提前到建目录前，早退剪空目录；完整性标记“冲突检查+创建+fsync”合并为一个阻塞任务，future 被丢弃不再留无标记 0 字节成品；切换访问令牌不再中止在途上传
- ⬇️ 下载总时长上限 2h→24h；下载许可 watchdog 先查存活，结束即归还（缩略图不再多占 5s）
- 🗂 文件列表 >5000 条在面板顶部明确提示；文件名/上传者搜索与分页不再静默隐藏既有文件
- 📱 Android 外链/下载改用官方 opener 的 ACTION_VIEW Intent（不再 spawn `am`）；前台服务 `stopWithTask`，划掉任务即停并释放锁；通知文案保持中性
- 🪟 Windows IPv6 发现改用 if-addrs 的接口索引；上传 MAX_PATH 预检计入 `.ccup` 标记路径；导出日志/诊断的 Windows rename 回滚改用 `.bak`
- 🧭 TOFU 换 IP 迁移窗口 600s→90s；IPv4 公网接口不再广播发现报文；`bind_dualstack` 用 accept 校验探针端口，避免本机其他进程占用 127.0.0.1 时误判
- 🧾 文件卡按 `sender_id` 归属；手动发送文本带幂等键；手动发送取消后不再发出首个文件；聊天 id 高水位持久化到 `chat-next-id`，删除最大 id 后重启也不复用
- 🎨 README / README.en / docs/spec / docs/guides / docs/history / 软件内介绍页同步到本轮代码

### 2026-11-28（随 v1.3.1 发布）

- 🎨 品牌统一：应用界面/托盘/通知/文档/安装窗全部使用 **CC Flash**；安装窗应用目录保持 `CC-Flash.app`（显示名 CC Flash），卷名与拖拽文案统一为 CC Flash
- 🖼 DMG 安装窗按参考图重做：560×380 内容区、图标 104、Finder 标签 16pt、说明文字 22pt；doc 图标按用户参考图描摹（#2196F3 圆盘 + 浅蓝问号），体积 2,545,512 B（低于无图标基线）
- 🛠 三遍全量深查（后端/前端/平台/功能四路 + 逐条复核 + 对抗裁决）：修复 CI 自定义 DMG 的 `--target` 产物路径、Android 四段 tag versionName 断言、`build-all.sh` 失败不中断
- 🔒 安全/正确性：跨站页面禁止直接投递、空 `?pin=` 不再计失败、已消费分享票据拒绝整包 Range 重放、引用快照改为服务端按 id 解析、跨源读接口补 `no-store`、连接配额按 IPv6 /64 聚合
- 💬 功能：单条消息上限恢复 **200000**；消息归属改用稳定发送方 id（同昵称/改昵称不再错位）；传输历史落盘 `transfer-history.json`；断网恢复不再把历史误计未读；粘贴图片加像素上限；文件行隐藏按钮不再可误触
- 📱 移动端：iPad 全宽度输入框 16px 防自动放大；iPhone 下载改为手势内直接触发；文件抽屉/发送面板跟随 visualViewport；Android 移除未使用的 FileProvider
- 🚀 发版：CI 最小权限（顶层只读）、APK 增加 `apksigner` 证书与 ABI 断言、NSIS 增加中英文、CSP 收紧、上传同名变体上限降到 999
- 📦 三遍产物瘦身：应用 icon.icns 230,588→106,317 B、doc 图标 7,161→4,355 B，DMG 2,622,251→2,545,512 B（−2.9%，含补 44,659 B 卷图标），未改代码逻辑
- 🎛 全端交互检查：iPad/Pro 输入 16px、触屏点击区域 40px、短文本预览铺满左上排版；桌面/平板/手机/WebKit 无横向溢出
- 📝 README / 需求设计 / 技术实现 / 保姆级使用说明（含 PixPin/UU/SkillPay 版）/ 软件内介绍页全部同步到 v1.3.0

### v1.3.0（2026-11-27）

第二轮「三遍法」全量深查与拍板项落地：

- 💠 设备重启后秒级恢复发现（同 IP 令牌轮换放行）；直发体验三连修（单败不中断、失败目标收窄、草稿保护）
- 🔒 悬浮球导入补完整性标记；上传 size=0 绕检封口；诊断包脱敏兑现"不含文件名"；单来源连接上限 32；关闭剪贴板同步自动清槽
- 🛠 CI：test 门禁（39 单测 + 前端构建）、工具链钉 1.99.1、版本/产物断言、资产白名单清理
- 📝 CFBundleVersion 三段映射；33+ 份文档同步；新增竞品调研与深查记录

### v1.2.9.2（2026-11-27）

- 首轮三遍全量深查修复（聊天幂等按来源去重、刷新早退清理、减弱动态效果、Release 文案对齐等）
- 桌面增强六项与两轮产物瘦身后的正式补丁版

### v1.2.9.1 / v1.2.9（2026-11-26）

- 全量自测、六皮肤对比度收口、安装包瘦身、二次全量审查修复（TOFU 绑定、直发失败恢复、幂等重试、并发配额）

## 更早

- 2026-10-23 → 11-25 的完整逐日记录：[docs/历史改动记录索引见 README](./README.md)
- 版本明细与下载：[Releases](https://github.com/bdpqlhk/CC-Flash/releases)
