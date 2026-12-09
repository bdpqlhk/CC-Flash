# CC Flash 文档总览

> 应用版本：v1.3.2（最近发布 tag v1.3.2.5，2026-12-07，未签名正式版）。发布后工作树新增（2026-12-07，待发版）：**全量六遍深查修复批**（服务端安全/前端竞态/平台差异/发版链路 4 路专项 + 交叉复核，修复 P0×2/P1×3/P2×12/P3×16——OCR 资产 URL、剪贴板上行键名、官网下载文件名 404、发版竞态根治、语音代理资源边界、发版脚本调序与门禁断言；详见 CHANGELOG 当日条目）+ **OCR 引擎重构**（移除 tesseract 本地引擎，文字识别改走百度智能云通用文字识别：凭证只存电脑端、经本机服务代理调用，安装包 -17MB；详见 CHANGELOG 当日条目）；2026-12-08 追加：口径「同一局域网」统一（README/官网/Intro）、NSImage 双风味剪贴板复制（图片粘贴成功率）、删除三态交互、深查第二轮修复 14 项、Debug 共存包机制（本地不提交）。2026-12-09 六遍全量深检修复批（76 项，含安全/持久化/并发/体验/Android/文档；详见 CHANGELOG）。当前测试：`cargo test` 105 项（104 过 / 1 忽略，含讯飞真转写回归）、`node --test` 101 项（86 前端 + 15 scripts 首次入 CI）、clippy 0 告警。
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
