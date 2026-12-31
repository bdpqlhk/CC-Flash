# 测试 · Testing

> 当前测试套件：Rust 单测（串行；数量随版本增长，以 `npm test` 输出为准）、桌面浏览器、手机/iPad 视口、API 边界、八档 UX 等脚本化套件，运行方式见下。

## 1. 快速命令

```bash
npm ci
npm run check                         # cargo check（workspace 两 crate）
cargo clippy -p wlan-flash-transfer-tauri --lib --features dist-full -- -D warnings  # 主程序零警告门禁（CI 同口径）
cargo clippy -p ccflash-engine --lib --bins -- -D warnings                           # 引擎 crate 零警告门禁
npm test                              # Rust 单测，串行（见下方原因）
cargo test -p ccflash-engine          # 引擎 crate 单测（35 项，1 忽略）
# 能力包/引擎桥端到端（网络依赖，手动跑；详见测试内注释）：
cargo test -p wlan-flash-transfer-tauri --lib -- --ignored engine_pack_downloads   # 引擎包下载→安装→执行全链路（内置默认 Gitee 仓库）
cargo test -p wlan-flash-transfer-tauri --lib -- --ignored mirror_bridge_         # 手机投屏视频桥（需 CCFLASH_ENGINE_PATH）
cargo test -p wlan-flash-transfer-tauri --lib -- --ignored builtin_repo_          # 组件仓库真实下载
npm run build                         # 前端生产构建
bash .selftest/run-selftest.sh         # 三轮 p1/p2/p3（需要 1688 服务）
python3 .selftest/cc-selftest-p4-ux.py # 八档视口截图/溢出检查
npm run slim                          # 三遍产物瘦身 + UX（会重建 aarch64 DMG）
```

`npm run selftest` 是总控：三轮功能自测 → 三遍瘦身 → 八档 UX；日志在 `/tmp/ccflash-selftest/ALL.log`。

## 2. 单测为什么串行

`npm test` 固定 `--test-threads=1`（主库 default 342 项 / dist-full 346 项全过 / 14 忽略，截至 2026-12-30；含云端语音/OCR 真转写回归，#[ignore] 手动跑）并行时，多个上传相关测试会同时打满服务端**全局上传闸（16）**，被测试命名为 `publication_http_preserves_existing_marker` 的用例可能先拿到 `503` 而不是期望的 `409`。这是测试隔离问题，不是业务回归；串行后三轮稳定通过。CI 同样使用串行参数。不要为了“跑得快”去掉它。

## 3. 三轮功能自测（浏览器/API）

`.selftest/run-selftest.sh` 会确保本机 `1688` 服务可用（必要时启动 `npm run tauri dev`），然后循环 3 轮：

- **p1 桌面浏览器**（1280×840，22 项）：上传、聊天/Markdown、引用/删除级联、同名顺延、文件抽屉/下载/分享（含 gzip 客户端下的下载完整性与内容比对）、html 不内联预览、WS 实时、清空水位、无 JS 错误。
- **p2 手机/iPad 视口**（13 项）：触屏标记、16px 输入、上传、发送、文件 sheet、40px 热区、无横向溢出、visualViewport。
- **p3 API 边界**（24 项）：整文件直传、同名顺延、谎报大小、Range/If-Range/416、路径穿越、聊天幂等/20 万上限、剪贴板、停服不可达。

> 2026-12-05 复跑时 p1 的“下载触发并落盘”抓到一个真实回归：12-04 引入的 gzip 压缩会让流式下载体产出空响应，浏览器因此取消下载。修复方式是压缩谓词排除带 `Content-Disposition` 的响应（见 [API](API.md) 与 [ARCHITECTURE](ARCHITECTURE.md)）。这条断言现在同时是“下载不被压缩层破坏”的回归门禁。

注意：

- 文件上传测试必须走真实「＋ → 文件」入口（`openPinnedChooser` 先绑定目标），不要直接 `set_input_files("#fileInput")`。
- 测试会在共享目录写入唯一名文件；测试结束后清理自己的文件，不要删用户文件。
- p1 的“清空消息”是客户端水位，不是服务端删除；测试消息可能仍留在服务端。
- 需要 Playwright（Chromium）；`npm ci` 不安装浏览器时执行 `python3 -m playwright install chromium`。

## 4. 八档 UX

`cc-selftest-p4-ux.py` 覆盖：1280/1180/1000/900/768/560/393/320；检查无横向溢出、输入栏在视口内、触屏输入 16px；截图在 `/tmp/ccflash-selftest/ux-*.png`。默认深色主题；主题切换与浅色可另行截图。

## 5. 三遍瘦身 / 安装窗

`npm run slim` 执行：

1. `slim-pass1.sh`：aarch64 release 构建 + 自定义 DMG 基线。
2. `slim-pass2.sh`：卷图标限色/RGBA 回转候选；只有严格更小才替换。
3. `slim-pass3.sh`：压缩格式对比（现用 ULMO/LZMA，实测比 UDBZ 小约 15%）、终验、release 冒烟。

安装窗验收：`scripts/verify-dmg.sh` 会检查文件齐全、版本一致，以及**卷根与帮助文档（`应用程序打不开怎么办.rtf`）的自定义图标位（C）**；`rebuild-dmg.sh` 必须在挂载后的卷根上 `SetFile -a C`，只在 staging 上设置不会继承。手工截图核对 560×420 窗口背景/箭头/文字/图标：`CC Flash.app` 左、`Applications` 右、说明文字紧贴图标标签下方、帮助文档在说明文字下方右侧，无遮挡/裁切/滚动条。Finder 开启"显示隐藏文件"时会多出 `.background/` 与 `.VolumeIcon.icns`，属正常（点文件，默认隐藏）。

## 6. 手工/六端矩阵

自动化覆盖 macOS 壳服务 + Chromium 桌面/iPhone/iPad 视口 + API。提交前建议按影响面手工补：

- macOS 桌面壳：托盘、悬浮码、原生目录框、单实例、关窗收托盘。
- Windows：WebView2、混合 DPI、NSIS 安装/卸载、SmartScreen。
- Android：真机安装、前台服务保活、局域网权限、返回键。
- iOS Safari：16px 输入、下载手势、添加到主屏幕、软键盘。
- 浏览器：Chrome/Edge/Firefox/Safari 各自的文件选择/剪贴板差异。
- 大文件（>1GB）、断网/停服/重试、同名并发、PIN 爆破退避。

本仓库 CI 没有 Windows/Android/iOS 真机；这些端需要维护者在对应设备上补测。

## 7. 新增测试

- Rust 逻辑优先加 `#[test]` 到 `server/` 对应功能域模块内；涉及全局并发闸的测试避免并行互相打满，必要时用串行/独立 fixture。
- 前端交互加 Playwright 步骤到 `.selftest`，使用真实 UI 入口；不要只断言 DOM 存在而跳过网络结果。
- 测试不得依赖真实用户目录、真实 IP、密钥或外部网络；用临时目录/唯一名。
- 修 bug 时先写能复现的测试，再改代码；PR 写明验证命令与结果。
- 2026-12-31 日志可读性改造：`cargo test` → **347**（新增日志环 err 预留区 2、文件日志轮转/落盘 2、模块映射 1、level_en 1）、`node --test` → **161**；请求日志 4xx/5xx 升 err 级（5xx 同样纳入 log_admit 采样，防 500 循环刷环）；LogEntry 增加 `module` 字段（源文件→功能模块中文映射，面板按模块展示/筛选，`文件:行号` 移到悬浮提示）；日志环改 warn/err/普通三条 FIFO（ERR_LOG_RESERVE=200，失败洪水挤不掉安全事件）；引擎 stderr 采集统一 `push_engine_line`（video-host 此前排空即弃，share-host warn→err 与 video-host 同口径，每来源 120 行上限）；滚动文件日志（`<data_dir>/logs/ccflash.log` 1MB 双世代轮转，desktop 门控，写失败静默禁用）；`POST /api/ui-log` 前端异常上报（仅回环 + log_admit_key 限流，main.js 全局兜底与上传/列表/聊天 catch 接入，401 配对等待不上报）；面板中文化（信息/成功/警告/错误）、级别 chips + 模块下拉 + 截断提示 + 跨天日期分隔条、导出带版本头、回环来源显示"本机"。
- 2026-12-06 语音/识别批与六路深查修复：`cargo test` 99 → **104**（讯飞大模型版真转写往返回归，无凭证/无音频自动跳过）、`node --test` 40 → **86**（ws-bus 5、layers 8、contracts-sync 4、seen-watermark 6、capabilities 5）；CI 测试 glob 修正为显式列出 `src/*.test.js src/app/*.test.js`（子目录此前静默不跑）；语音功能全栈实测（假麦克风→讯飞→回填输入框）。
- 2026-12-05 结构手术：`cargo test` 79 → **99**（新增发现报文解析/TOFU 拒绝级联 18 个纯函数对抗单测、设备昵称缓存 LRU 与旧格式兼容 2 个单测）；前端拆出 13 个 composable 后补跑 `node --test` 86 项；修复后三轮自测 177 项、八档 UX 19/19、端上交互深审 28 项（手机壳/桌面壳/浏览器）、拖拽/粘贴上传 15 项。gzip 下载回归由 p1 的下载断言捕获。
- 2026-12-03 全仓六轮修复：`cargo test` **72/72**，新增 `peer_binding_stale_cross_ip_requires_token`（静默 90s 后不同 token 拒绝、同 token 允许）与 `devices_changed_broadcast_reaches_subscribers`（回归：`devices:changed` 必须真正广播，不能自我递归）；stage 清理测试改为断言过期 `.ccimport` 必删；`scan_range_*` 测试改为覆盖默认 /16；CI 增加 `node --test src/*.test.js` 与 macOS/Windows `cargo check` 平台矩阵；修复后 `run-all.sh` 全功能 3 轮 p1/p2/p3 全 0、p4 八档视口连续 3 遍 19/19；产物瘦身 3 遍（DMG UDBZ 约 2.60 MB，卷图标 9,606 B 原版最优，安装窗 background 7,294 B）。发现专项另跑 3 轮（地址簿/单播+短代码探测/WS devices:changed/bye 清理 40/40）；`/16` 扫描 socket 改非阻塞避免 ARP 队列满时无限期卡死，真实企业网单轮实测约 **294s**，故大网段自动扫描间隔设为 30 分钟（手动刷新不受限）。
- 2026-12-02 第 8 轮深查新增 6 条：`scan_range_uses_anchor_ip_for_large_networks`（/22 截 /24 以本机 IP 为锚点）、`export_blocklist_covers_login_exec_configs`（导出黑名单覆盖 vimrc/fish/systemd/PowerShell profile）、`pet_import_blocklist_covers_credential_stores`（导入黑名单覆盖 pgpass/kdbx/浏览器 Login Data/1Password）、`range_ticket_len` 超界 end clamp、`clamp_filename_bytes` ×3（下载落盘文件名按字节截断不切 UTF-8 字符、扩展名保留、超长扩展名整体截断）。
- 前端 IME/Esc 修复用 Playwright 经 Vue dev 实例注入验证：`new KeyboardEvent('keydown', {isComposing:true, keyCode:229})` 不触发提交、普通 Enter 触发；Esc 后 `pinSnoozeUntil` 距今 60s。
- **桌面通过 ≠ 端上通过**：涉及 `/api/control/*` 的前端调用必须在 Android/iOS 构建上单独验（`mobile_client_only()` 在移动构建恒真，第 8 轮 P1-2 就是桌面验证通过、移动端必 403）。
