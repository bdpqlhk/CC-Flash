pub(crate) mod commands;

#[cfg(all(feature = "phone-mirror", desktop))]
mod adb;
#[cfg(all(
    feature = "phone-mirror",
    desktop,
    target_os = "macos",
    target_arch = "aarch64"
))]
mod airplay;
#[cfg(all(feature = "phone-mirror", desktop))]
mod events;
#[cfg(all(feature = "phone-mirror", desktop))]
pub(crate) mod component_store;
// 鸿蒙投屏仅 macOS(2026-12-27 深检收回 Windows 开通: provider_for_platform 运行时
// 恒拒绝 Windows, 四处口径矛盾且发行包嵌 ≈4.3MB 永不可达组件 —— 诚实化为 mac-only,
// Windows hdc/java 候选与组件规格保留在 git 历史可随时恢复)
#[cfg(all(feature = "phone-mirror", desktop, target_os = "macos"))]
mod harmony;
// input 无 feature 门控是有意的: commands.rs 的 tauri 命令签名(phone_mirror_input_cmd
// 等)无条件依赖 InputEvent, 而命令面必须在任何构建下注册 —— 加 cfg 门控会让
// 无 feature 构建编译失败(2026-12-15 深检 A9 澄清, 勿与其它模块"统一")
mod input;
#[cfg(all(feature = "phone-mirror", desktop, target_os = "macos"))]
mod iphone;
#[cfg(all(feature = "phone-mirror", desktop, target_os = "macos"))]
mod iphone_control;
#[cfg(all(feature = "phone-mirror", desktop, target_os = "macos"))]
mod esp32_hid;
#[cfg(all(feature = "phone-mirror", desktop))]
pub(crate) mod manager;
#[cfg(all(feature = "phone-mirror", desktop))]
mod model;
#[cfg(all(feature = "phone-mirror", desktop))]
pub(crate) mod process;
#[cfg(all(feature = "phone-mirror", desktop))]
mod provider;
#[cfg(all(feature = "phone-mirror", desktop))]
mod scrcpy;

#[cfg(all(feature = "phone-mirror", desktop))]
pub(crate) fn shutdown() {
    manager::shutdown();
}

#[cfg(not(all(feature = "phone-mirror", desktop)))]
pub(crate) fn shutdown() {}
