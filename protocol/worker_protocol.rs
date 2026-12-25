#![allow(dead_code)]

use super::model::{MediaQuality, SHARE_PROTOCOL_VERSION};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// stdin 行上限(深检 P2-51): 主进程 SDP 上限 128KB, 64KB 行限会截断合法大 SDP
/// (候选极多的 answer), 两侧统一提到 256KB 留 JSON 信封余量。
pub(crate) const MAX_WORKER_LINE: usize = 256 * 1024;
pub(crate) const WORKER_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(2);
pub(crate) const WORKER_HEARTBEAT_MISS_LIMIT: u8 = 3;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
#[allow(dead_code)]
pub(crate) enum WorkerEvent {
    Capabilities {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        platform: String,
        capture: bool,
        encode: bool,
        webrtc: bool,
        input: bool,
        reason: String,
        #[serde(default = "unknown_permission", rename = "screenPermission")]
        screen_permission: String,
        #[serde(default = "unknown_permission", rename = "inputPermission")]
        input_permission: String,
    },
    Heartbeat {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        seq: u64,
        state: String,
    },
    FirstFrame {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        #[serde(rename = "sourceRevision")]
        source_revision: String,
        #[serde(rename = "elapsedMs")]
        elapsed_ms: u64,
        #[serde(default)]
        width: u32,
        #[serde(default)]
        height: u32,
    },
    Fault {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        code: String,
        message: String,
    },
    Released {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        epoch: u64,
        reason: String,
    },
    EncodeStats {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        frames: u64,
        bytes: u64,
        keyframes: u64,
        width: u32,
        height: u32,
        #[serde(rename = "lastEncodeUs")]
        last_encode_us: u64,
    },
    WebRtcOffer {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        sdp: String,
    },
    WebRtcConnected {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
    },
    WebRtcDisconnected {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        reason: String,
    },
    PlatformPause {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        reason: String,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
#[allow(dead_code)]
pub(crate) enum WorkerCommand {
    PrepareSession {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        source: String,
        #[serde(rename = "sourceLabel")]
        source_label: String,
        #[serde(default)]
        quality: MediaQuality,
    },
    SetQuality {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        quality: MediaQuality,
    },
    StartCapture {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        source: String,
        #[serde(rename = "sourceLabel")]
        source_label: String,
        #[serde(default, rename = "sourceTarget")]
        source_target: Option<String>,
    },
    StopCapture {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
    },
    StartWebRtc {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
    },
    BrowserAnswer {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        sdp: String,
    },
    StopWebRtc {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
    },
    ReleaseAll {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        epoch: u64,
        reason: String,
    },
    EnableInput {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
        epoch: u64,
    },
    Stop {
        v: u8,
        #[serde(rename = "sessionId")]
        session_id: String,
    },
}

pub(crate) fn parse_worker_event(line: &[u8]) -> Result<WorkerEvent, &'static str> {
    if line.is_empty() {
        return Err("empty");
    }
    if line.len() > MAX_WORKER_LINE {
        return Err("too-large");
    }
    let event: WorkerEvent = serde_json::from_slice(line).map_err(|_| "共享引擎控制指令无法解析，请重启共享或升级应用")?;
    let (version, session_id) = match &event {
        WorkerEvent::Capabilities { v, session_id, .. }
        | WorkerEvent::Heartbeat { v, session_id, .. }
        | WorkerEvent::FirstFrame { v, session_id, .. }
        | WorkerEvent::Fault { v, session_id, .. }
        | WorkerEvent::Released { v, session_id, .. }
        | WorkerEvent::EncodeStats { v, session_id, .. }
        | WorkerEvent::WebRtcOffer { v, session_id, .. }
        | WorkerEvent::WebRtcConnected { v, session_id, .. }
        | WorkerEvent::WebRtcDisconnected { v, session_id, .. } => (*v, session_id),
        WorkerEvent::PlatformPause { v, session_id, .. } => (*v, session_id),
    };
    if version != SHARE_PROTOCOL_VERSION {
        return Err("共享引擎协议版本不匹配，请升级应用到最新版");
    }
    if session_id.is_empty() || session_id.len() > 96 {
        return Err("session-invalid");
    }
    Ok(event)
}

pub(crate) fn parse_worker_command(line: &[u8]) -> Result<WorkerCommand, &'static str> {
    if line.is_empty() {
        return Err("empty");
    }
    if line.len() > MAX_WORKER_LINE {
        return Err("too-large");
    }
    let command: WorkerCommand = serde_json::from_slice(line).map_err(|_| "共享引擎控制指令无法解析，请重启共享或升级应用")?;
    let (version, session_id) = match &command {
        WorkerCommand::PrepareSession { v, session_id, .. }
        | WorkerCommand::SetQuality { v, session_id, .. }
        | WorkerCommand::StartCapture { v, session_id, .. }
        | WorkerCommand::StopCapture { v, session_id }
        | WorkerCommand::StartWebRtc { v, session_id }
        | WorkerCommand::BrowserAnswer { v, session_id, .. }
        | WorkerCommand::StopWebRtc { v, session_id }
        | WorkerCommand::ReleaseAll { v, session_id, .. }
        | WorkerCommand::EnableInput { v, session_id, .. }
        | WorkerCommand::Stop { v, session_id } => (*v, session_id),
    };
    if version != SHARE_PROTOCOL_VERSION {
        return Err("共享引擎协议版本不匹配，请升级应用到最新版");
    }
    if session_id.is_empty() || session_id.len() > 96 {
        return Err("session-invalid");
    }
    match &command {
        WorkerCommand::PrepareSession { quality, .. }
        | WorkerCommand::SetQuality { quality, .. }
            if !quality.is_supported() =>
        {
            return Err("quality-invalid");
        }
        _ => {}
    }
    Ok(command)
}

pub(crate) fn encode_line<T: Serialize>(value: &T) -> Result<Vec<u8>, serde_json::Error> {
    let mut data = serde_json::to_vec(value)?;
    data.push(b'\n');
    Ok(data)
}

fn unknown_permission() -> String {
    "unknown".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_commands_roundtrip_and_legacy_prepare_defaults_to_saver() {
        let prepare = br#"{"v":5,"type":"prepare-session","sessionId":"sh_quality","source":"screen","sourceLabel":"test","quality":{"profile":"hd","width":2560,"height":1440,"fps":60,"bitrateBps":16000000}}"#;
        match parse_worker_command(prepare).expect("prepare") {
            WorkerCommand::PrepareSession { quality, .. } => {
                assert_eq!(quality, MediaQuality::hd());
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let legacy = br#"{"v":5,"type":"prepare-session","sessionId":"sh_legacy","source":"screen","sourceLabel":"test"}"#;
        match parse_worker_command(legacy).expect("legacy prepare") {
            WorkerCommand::PrepareSession { quality, .. } => {
                assert_eq!(quality, MediaQuality::saver());
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let set_quality = br#"{"v":5,"type":"set-quality","sessionId":"sh_quality","quality":{"profile":"hd","width":2560,"height":1440,"fps":60,"bitrateBps":16000000}}"#;
        match parse_worker_command(set_quality).expect("set quality") {
            WorkerCommand::SetQuality { quality, .. } => {
                assert_eq!(quality.fps, 60);
                assert_eq!(quality.bitrate_bps, 16_000_000);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let invalid_quality = br#"{"v":5,"type":"set-quality","sessionId":"sh_quality","quality":{"profile":"hd","width":2560,"height":1440,"fps":0,"bitrateBps":16000000}}"#;
        assert_eq!(
            parse_worker_command(invalid_quality).unwrap_err(),
            "quality-invalid"
        );
    }
}
