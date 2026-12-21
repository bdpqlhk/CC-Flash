// 端能力命名表: 环境判别(isDesktop/isRealDesktop/...)的"能力语义"单源。
// 背景: 判别变量本身只有布尔语义(是否桌面壳/iPad 伪装等), 同一变量在不同处
// 承担"插件可用""布局形态""剪贴板可用"等不同能力含义 —— 新功能直接组合布尔
// 会把语义散写回 217 处分支的老路。约定: 能力判断在此命名一次, 功能代码查表。
// 迁移策略(增量): 复合表达式(出现 ≥2 次)优先迁入; 单变量布局类判断保留原样。
// 半成品状态: 当前仅 clipboardSync 被功能代码消费, 其余键为增量迁移占位 ——
// 查询方仍走原布尔分支, 勿据此认为对应行为已收口到本表。
// 不依赖 Vue, 便于单测。

export function deriveCapabilities({ isDesktop, isRealDesktop, isQrPetWindow } = {}) {
  const desktopShell = isDesktop === true && isQrPetWindow !== true;   // 主窗桌面壳(非悬浮球窗)
  return {
    desktopShell,
    // 双向剪贴板同步: App 壳(桌面主窗+移动壳)双向; 悬浮球窗/浏览器不参与
    clipboardSync: desktopShell,
    // 桌面专属插件(autostart/托盘等 #[cfg(desktop)] 注册项): 真实桌面 OS 才有
    desktopPlugins: isRealDesktop === true,
    // 局域网发现/主动探测: 仅桌面壳(浏览器与悬浮球窗不做发现)
    discovery: desktopShell,
    // 悬浮球窗本体
    qrPetWindow: isQrPetWindow === true,
  };
}
