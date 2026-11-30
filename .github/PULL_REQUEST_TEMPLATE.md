## 改了什么

<!-- 一句话概括；涉及 Issue 请关联：Closes #123 -->

## 为什么改

<!-- 问题背景 / 用户场景；只写"改了什么"的 PR 会被打回补充 -->

## 怎么验证的

<!-- 例如：npm test（56 串行）通过；npm run build 通过；桌面 1280 + 手机 390 各过一遍 XX 流程 -->

## 自查清单

- [ ] `npm run check`、`npm test`（56 项，串行）、`npm run build` 通过
- [ ] 前后端成对常量（`src/config.js` ↔ `src-tauri/src/config.rs`）已同步
- [ ] UI 改动在桌面窄窗（≤980）与手机 390 宽下无溢出/遮挡，六套皮肤亮暗可读
- [ ] 涉及功能口径变化时，README / README.en / docs / CHANGELOG 已同步
- [ ] 没有夹带密钥、证书、个人路径、测试上传文件或无关文件
- [ ] 新增素材/依赖已更新 `ASSETS.md` / `THIRD_PARTY_LICENSES.md`（如适用）

## 影响范围

<!-- 哪些端 / 哪些功能会受影响（六端：mac、Windows、Android、iOS-Safari、电脑浏览器、手机浏览器） -->
