//! CC Flash desktop sharing v5.
//!
//! This module implements the high-privilege control plane only.
//! 重能力(采集/编码/WebRTC 推流/输入注入)已物理拆入引擎 crate(ccflash-engine),
//! 主程序经引擎二进制 + stdio 协议使用; 引擎缺失时命令报"能力包未安装"引导下载。
#![cfg_attr(target_os = "linux", allow(dead_code))] // Linux 目标: 消费端在其他平台门控内, 允许跨平台死代码(2026-12-21 CI)

#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
#[cfg(feature = "share-desktop")]
pub(crate) mod api;
// 审计是平台无关的纯本地落盘(JSONL 轮转 + 后台线程, 仅依赖 model): 服务启停审计在
// 移动壳(独立本机节点)同样发生 —— 不能挂 share-desktop/排除 Android, 否则 ws.rs 的
// service_audit 引用在安卓精简构建直接 E0433(2026-12-31 v1.3.3.7 CI 实锤)。
#[cfg(not(target_os = "ios"))]
pub(crate) mod audit;
#[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
mod auto_reconnect;
#[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
mod active_connect;
pub(crate) mod commands;
pub(crate) mod device_commands;
#[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
mod device_identity;
// 命令面必须在任何构建下注册(mod.rs 头部约定): 本模块命令 share_open_controller_cmd
// 函数体自带 #[cfg(desktop)] 分支与 desktop-only 兜底, 模块实现段也全部 desktop 门控,
// 安卓精简构建可直接编译 —— 不再按 feature 剔除(2026-12-22 android-check 实锤 E0433)。
pub(crate) mod controller_window;
#[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
mod local_connect;
#[cfg(all(feature = "share-desktop", not(target_os = "android")))]
pub(crate) use crate::protocol::model;
// worker_protocol 只被非安卓路径消费(2026-12-22 android-check: 安卓 unused import)
#[cfg(all(feature = "share-desktop", not(target_os = "android")))]
pub(crate) use crate::protocol::worker_protocol;
#[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
mod pairing;
#[cfg(all(feature = "share-desktop", not(target_os = "android")))]
mod supervisor;
#[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
mod token;
#[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
pub(crate) mod trust;
#[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
mod trust_store;
#[cfg(feature = "share-desktop")]
mod webrtc_signaling;
#[cfg(all(feature = "share-desktop", not(target_os = "android")))]
mod worker;

#[cfg(all(test, feature = "share-desktop"))]
mod tests;

// 与 supervisor 模块同参(安卓上模块缺席, 2026-12-22 android-check 实锤 E0432)
#[cfg(all(feature = "share-desktop", not(target_os = "android")))]
pub(crate) use supervisor::supervisor;

#[cfg(feature = "share-desktop")]
pub(crate) fn end_for_service_stop() {
    #[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
    active_connect::end_for_service_stop();
    // supervisor/worker 模块在安卓缺席(2026-12-22 android-check 实锤 E0433)
    #[cfg(all(feature = "share-desktop", not(target_os = "android")))]
    {
        worker::stop_all();
        supervisor().end_for_service_stop();
    }
}

#[cfg(all(feature = "share-desktop", not(target_os = "android")))]
pub(crate) fn emergency_stop_from_local() -> bool {
    let Some(session) = supervisor().status() else {
        return false;
    };
    if session.state == model::ShareState::Ended {
        return false;
    }
    supervisor()
        .control(&session.session_id, supervisor::ControlAction::End)
        .is_ok()
}

#[cfg(any(not(feature = "share-desktop"), target_os = "android"))]
pub(crate) fn emergency_stop_from_local() -> bool {
    false
}
