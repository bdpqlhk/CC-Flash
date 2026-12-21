//! CC Flash desktop sharing v5.
//!
//! This module implements the high-privilege control plane only. Capture,
//! encoding, WebRTC and platform input injection remain behind the worker
//! boundary and report as unavailable until a real worker is attached.
#![cfg_attr(target_os = "linux", allow(dead_code))] // Linux 目标: 消费端在其他平台门控内, 允许跨平台死代码(2026-12-21 CI)

#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
#[cfg(feature = "share-desktop")]
pub(crate) mod api;
#[cfg(all(feature = "share-desktop", not(target_os = "android")))]
mod audit;
#[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
mod active_connect;
#[cfg(all(
    not(any(target_os = "android", target_os = "ios")),
    feature = "share-capture"
))]
mod capture;
pub(crate) mod commands;
pub(crate) mod device_commands;
#[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
mod device_identity;
#[cfg(feature = "share-desktop")]
pub(crate) mod controller_window;
#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
#[cfg(feature = "share-encode")]
mod encode;
#[cfg(all(feature = "share-encode", target_os = "macos"))]
mod encode_vt;
#[cfg(feature = "share-desktop")]
mod input_gate;
#[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
mod local_connect;
#[cfg(all(feature = "share-desktop", not(target_os = "android")))]
mod media_pipeline;
#[cfg(feature = "share-desktop")]
mod model;
#[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
mod pairing;
#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
#[cfg(feature = "share-desktop")]
mod permission;
#[cfg(all(feature = "share-desktop", not(target_os = "android")))]
mod platform;
#[cfg(all(feature = "share-input", target_os = "windows"))]
mod platform_guard;
#[cfg(all(feature = "share-desktop", not(target_os = "android")))]
mod supervisor;
#[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
mod token;
#[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
mod trust;
#[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
mod trust_store;
#[cfg(feature = "share-desktop")]
mod webrtc_signaling;
#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
#[cfg(feature = "share-webrtc")]
mod webrtc_transport;
#[cfg(all(feature = "share-desktop", not(target_os = "android")))]
mod worker;
#[cfg(feature = "share-desktop")]
mod worker_protocol;

#[cfg(all(test, feature = "share-desktop"))]
mod tests;

#[cfg(feature = "share-desktop")]
pub(crate) use supervisor::supervisor;
#[cfg(feature = "share-desktop")]
pub(crate) use worker::run_share_host_worker;

#[cfg(feature = "share-desktop")]
pub(crate) fn end_for_service_stop() {
    #[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
    active_connect::end_for_service_stop();
    supervisor().end_for_service_stop();
    worker::stop_all();
}

#[cfg(feature = "share-desktop")]
pub(crate) fn emergency_stop_from_local() -> bool {
    let Some(session) = supervisor().status() else {
        return false;
    };
    if session.state == model::ShareState::Ended {
        return false;
    }
    let ended = supervisor()
        .control(&session.session_id, supervisor::ControlAction::End)
        .is_ok();
    ended
}

#[cfg(not(feature = "share-desktop"))]
pub(crate) fn emergency_stop_from_local() -> bool {
    false
}
