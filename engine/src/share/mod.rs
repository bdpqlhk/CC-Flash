//! 引擎侧桌面共享能力: 采集 → 编码 → WebRTC 推流 → 输入注入(worker host 进程内)。
//!
//! 本模块树是主 crate share 栈重能力部分的物理分离形态; 模块文件经 git mv 迁入,
//! cfg(feature = "share-*") 门控沿用主 crate 同名 feature(引擎侧 default 恒开)。
#![allow(dead_code)] // 部分 pub 项供主 crate 协议侧演化; 引擎内部按 cfg 组合存在死代码

pub mod capture;
// harmony 桥(纯 Rust 转码)与 media_pipeline 同为 crate 内消费者 → pub(crate)
pub(crate) mod encode;
#[cfg(target_os = "macos")]
pub(crate) mod encode_vt;
mod input_gate;
mod media_pipeline;
#[cfg(all(feature = "share-input", target_os = "windows"))]
mod platform_guard;
mod permission;
mod platform;
pub mod webrtc_transport;
pub mod worker_host;

