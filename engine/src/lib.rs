//! ccflash-engine 库目标: 引擎进程的模块树(bin 入口在 main.rs)。

/// 主程序与引擎进程共享的线协议: 与主 crate #[path] 引用同一份源文件(单一事实来源)。
#[path = "../../protocol/mod.rs"]
pub mod protocol;

pub mod media;
pub mod share;
pub mod video_host;
/// 鸿蒙视频桥(纯 Rust 转码, 替代 harmony-video-bridge Swift 二进制)。
pub mod harmony_bridge;
