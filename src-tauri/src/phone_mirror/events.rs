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
        "control": state.control.as_ref()
    }));
}
