# CC Flash 文档总览

> 应用版本：v1.3.3.8（已发布 2026-12-29；最近发布 tag v1.3.3.8，上一发布 2026-12-28）。上一发布主题：<b>填码直连/可信连接补引擎能力包前置门控（连接前检测并下载共享能力包后自动续连）+ 发版脚本加固</b>。本版主题：<b>连接码直连/可信连接「共享能力包」改由被控端（宿主）在批准连接前按需自愈安装</b>——共享 worker 只在被控端拉起，发起端移除本地引擎包门控/下载，旧版宿主（此前版本）的 `worker-start-failed` 报错翻成可操作指引，连接码请求超时放宽（宿主 60s / 前端 IPC 75s）；准备失败回滚待批并返回可读原因；移除 `RUSTSEC-2026-0724` 临时忽略（advisory-db#3841 已合并）。工作树最新批（2026-12-31/2027-01-01，待发版）：服务日志全面可读化——失败请求整行红色（4xx/5xx 升 ERROR 级）、来源列改为功能模块名并支持按模块下拉筛选（图标+文字，与侧栏导航同款）、请求行改人话动词、级别中文化、回环来源显示「本机」；日志环改 warn/err/普通三条 FIFO（err 预留区 200 条）；新增滚动文件日志（`<数据目录>/logs/ccflash.log`，1MB 双世代轮转）；投屏/共享引擎 stderr 采集进日志环；新增 `POST /api/ui-log` 前端关键异常上报（仅回环+限流）。远程设备：设备卡卡片化、操作图标化（连接/重命名/移除）、新增本地备注改名（`local_name` 独立持久化，重连不丢）；删除永远渲染不到的「设备」死页。深检修复（2027-01-01 三遍六端深检，22 项发现修 17）：鸿蒙桥 stdout 双重封装（P0，12-23 后鸿蒙投屏数据错乱的根因）、帧通道上限 4MB→17MB（超限关键帧静默丢弃可致画面永久冻结）、鸿蒙解码→编码通道无界（VT 停滞致引擎 OOM）、自动重连 running 槽覆盖竞态、上传回执账本与三张表持久化补 seq+保存锁仲裁、is_local_source 网卡枚举 3s 缓存、引擎挂死时 Drop 永等、iPhone 操控 8s 超时即永久失效等多处。运行状态三点呼吸去光边（纯尺寸+透明度律动）。当前测试：`cargo test` 主库 348 项（dist-full 351）、引擎 35 项（1 忽略）、`node --test` 161 项；能力包/视频桥端到端测试（#[ignore]，网络依赖手动跑）。详见台账 `.deep-check-2027-01-01-ledger.md`。
> 历史记录按日期连续存放于 `history/`，文档内互链均已按新目录校正。

## 规范（spec）

- [需求设计文档](spec/需求设计文档.html)
- [技术实现文档](spec/技术实现文档.html)

## 开发与开源（development）

- [架构](ARCHITECTURE.md) · [API](API.md) · [构建](BUILDING.md) · [测试](TESTING.md) · [发版](RELEASING.md) · [代码风格](CODE_STYLE.md)
- [路线图](ROADMAP.md) · [FAQ](FAQ.md) · [安全模型](SECURITY-MODEL.md) · [开源发布检查清单](OPEN-SOURCE-CHECKLIST.md)
- 根目录：[贡献指南](../CONTRIBUTING.md) · [行为准则](../CODE_OF_CONDUCT.md) · [安全政策](../SECURITY.md) · [支持](../SUPPORT.md) · [治理](../GOVERNANCE.md) · [维护者](../MAINTAINERS.md) · [作者](../AUTHORS.md)
- 许可与素材：[隐私](../PRIVACY.md) · [第三方依赖许可](../THIRD_PARTY_LICENSES.md) · [品牌/商标](../TRADEMARK.md) · [素材](../ASSETS.md) · [字体许可](assets/fonts/FONT-LICENSES.md)

## 使用指南（guides）

- [保姆级使用说明](guides/保姆级使用说明.html)
- [保姆级使用说明 · PixPin 版](guides/保姆级使用说明-PixPin版.html)
- [保姆级使用说明 · UU 版](guides/保姆级使用说明-UU版.html)
- [保姆级使用说明 · SkillPay 版](guides/保姆级使用说明-SkillPay版.html)

## 站点（site）

- [官网页面](site/官网页面.html)
- [软件使用说明](site/软件使用说明.html)

## 设计（design）

- [远程设备 · 需求设计方案 v6](design/CC-Flash-远程设备需求设计方案-v6.html) / [UI 设计稿 v6](design/CC-Flash-远程设备UI设计稿-v6.html) / [技术实现方案 v6](design/CC-Flash-远程设备技术实现方案-v6.html) / [v6 代码落实现状](design/CC-Flash-远程设备-v6代码落实现状.md)
- [手机投屏 · UI 设计方案 v1](design/CC-Flash-手机投屏UI设计方案-v1.html) / [技术实现方案 v1](design/CC-Flash-手机投屏技术实现方案-v1.html)
- [共享桌面 · 功能设计方案 v5](design/CC-Flash-共享桌面功能设计方案-v5.html)（历史 v1–v3 同目录）/ [技术实现方案 v5](design/CC-Flash-共享桌面技术实现方案-v5.html)（历史 v3 同目录）/ [桌面共享 UI 设计稿 v5](design/CC-Flash-桌面共享UI设计稿-v5.html)（历史 v2–v4 同目录）/ [v5 代码落实现状](design/CC-Flash-共享桌面-v5代码落实现状.md)
- [软件介绍页设计稿](design/软件介绍页设计稿.html)
- [桌面增强设计稿（2026-11-25）](design/2026-11-25-桌面增强设计稿.html)
- [悬浮二维码吊牌方案](design/设计方案-悬浮二维码吊牌.html)
- [文件与消息合并入口 · 全端整体方案](design/文件与消息合并入口-全端整体设计方案.html)
- [文件与消息合并入口 · 方案](design/文件与消息合并入口-设计方案.html)
- [文件与消息合并入口 · 微信版](design/文件与消息合并入口-微信版设计方案.html)
- [Snapdrop / LocalSend 借鉴与落地](design/CC-Flash-Snapdrop-LocalSend-设计方案与落地效果.html)
- [轻量化方案 · v1.2.2](design/CC-Flash-轻量化设计方案-基于v1.2.2.html)
- [轻量化方案 · v1.2.3](design/CC-Flash-轻量化设计方案-基于v1.2.3.html)
- [最小改动轻量化方案 · v1.2.3](design/CC-Flash-最小改动轻量化方案-基于v1.2.3.html)
- [最小改动借鉴落地方案](design/CC-Flash-最小改动借鉴落地方案.html)
- [消息发送与周边设备整合方案](design/CC-Flash-消息发送与周边设备整合方案.html)
- [DESIGN.md（设计系统）](design/DESIGN.md)
- [PRODUCT.md（产品定义）](design/PRODUCT.md)

## 规划 / 调研（planning）

- [竞品调研与扩展规划（2026-11-27）](planning/竞品调研与扩展规划_2026-11-27.html)
- [推广营销方案](planning/推广营销方案.html)
- [后期规划](planning/后期规划.html)

## 历史（history）

- [2026-12-21→12-22 主包瘦身专项：能力包懒加载（workspace 双 crate + 引擎进程化，DMG 9.53→3.09MB，工作树待发版）](history/整个过程历史改动记录_2026-12-21至2026-12-22.html)
- [2026-12-12 至 12-16 六遍深检、架构落地批（useUploads/usePetWindow/契约测试）与包体积双形态（方案A，工作树待发版）](history/整个过程历史改动记录_2026-12-12至2026-12-16.html)
- [2026-12-06 至 12-10 语音/扫码/云端识别与五连发版批（v1.3.2.1–v1.3.2.5）](history/整个过程历史改动记录_2026-12-06至2026-12-10.html)
- [2026-12-11 v1.3.2.6 直发回执崩溃修复与设备卡布局批（收藏/历史纵排、说明图标、键盘适配、Debug 数据隔离）](history/整个过程历史改动记录_2026-12-11.html)
- [2026-12-05 结构手术：server.rs 拆分 + 发现可测化 + App.vue composable 化；六遍深查修复与复跑（v1.3.2）](history/整个过程历史改动记录_2026-12-05.html)
- [2026-12-04 架构审计收尾与行为质量优化批（gzip/日志环/429/错误边界/CSS 模块化，提交于 12-05 凌晨）](history/整个过程历史改动记录_2026-12-04.html)
- [2026-12-03 全仓六轮深度审查 + 发现增强与 UI 修复批次（已发版 v1.3.1.3–v1.3.1.5）](history/整个过程历史改动记录_2026-12-03.html)
- [2026-12-02 附近设备发现增强 + 第 8 轮全量三遍深查（P1×2 / P2×4 / P3×23 修复 27 条，clippy 门禁）](history/整个过程历史改动记录_2026-12-02.html)
- [2026-12-01 第 7 轮三遍深查修复、安装窗布局与图标、README 重写](history/整个过程历史改动记录_2026-12-01.html)
- [2026-11-30 品牌 Logo 替换、三轮自测、三遍瘦身与开源准备](history/整个过程历史改动记录_2026-11-30.html)
- [2026-11-29 二次三遍复审 + 三次全量审查 + 收尾复查](history/整个过程历史改动记录_2026-11-29.html)
- [2026-11-28 安装窗还原、品牌统一与三遍全量深查](history/整个过程历史改动记录_2026-11-28.html)
- [2026-11-27 三遍全量深度审查](history/整个过程历史改动记录_2026-11-27.html)
- [2026-10-23 ~ 2026-11-26 历史记录索引](history/整个过程历史改动记录_2026-11-26.html)（更早日期见同目录）

## 资源（assets）

- 文档截图、站点字体、示例二维码：`assets/`
- 文档站样式：`site/ccflash-site.css` / `site/ccflash-site.js`
- 构建期 DMG 资源（背景/卷图标/帮助 doc）仍在 `src-tauri/dmg-assets/`，不随文档移动
