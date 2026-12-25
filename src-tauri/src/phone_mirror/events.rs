use super::model::RuntimeStatus;
use super::process::lock_recover;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use tauri::Emitter;

pub(crate) trait MirrorEventSink: Send + Sync {
    fn emit_status(&self, payload: Value);
}

impl MirrorEventSink for tauri::AppHandle {
    fn emit_status(&self, payload: Value) {
        let _ = self.emit("phone-mirror://status", payload);
    }
}

pub(crate) fn update_and_emit(
    events: &Arc<dyn MirrorEventSink>,
    session_id: &str,
    serial: &str,
    status: &Arc<Mutex<RuntimeStatus>>,
    update: impl FnOnce(&mut RuntimeStatus),
) {
    update(&mut lock_recover(status));
    emit_status(events, session_id, serial, status);
}

/// 仅更新状态、不发射(逐帧路径专用): 采集循环每交付一帧调用一次, 若逐帧 emit
/// 会在 30-60fps 会话里产生每秒几十次全量 JSON 序列化 + 全窗口 IPC 广播; 帧计数
/// 类更新的发射由各循环既有的 ~1s 节流点统一负责。
/// (2026-12-22 深检 P2-9: 原四条链路逐帧点误用 update_and_emit, 节流被架空)
pub(crate) fn update_status(status: &Arc<Mutex<RuntimeStatus>>, update: impl FnOnce(&mut RuntimeStatus)) {
    update(&mut lock_recover(status));
}

pub(crate) fn emit_status(
    events: &Arc<dyn MirrorEventSink>,
    session_id: &str,
    serial: &str,
    status: &Arc<Mutex<RuntimeStatus>>,
) {
    let state = lock_recover(status);
    events.emit_status(serde_json::json!({
        "sessionId": session_id,
        "serial": serial,
        "state": state.state,
        "progressText": state.progress_text,
        "width": state.width,
        "height": state.height,
        "fps": state.fps,
        "decodedFrames": state.decoded_frames,
        "firstFrameMs": state.first_frame_ms,
        "error": state.error,
        "airplayPin": state.airplay_pin,
        "control": state.control.as_ref(),
        "bitrateBps": state.bitrate_bps,
        "frameIntervalMs": state.frame_interval_ms,
        "droppedFrames": state.dropped_frames,
        "link": state.link,
        "adaptive": state.adaptive
    }));
}
