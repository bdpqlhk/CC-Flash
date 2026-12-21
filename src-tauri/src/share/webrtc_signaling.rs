use serde::Deserialize;

const MAX_SIGNAL_BYTES: usize = 160 * 1024;
const MAX_SDP_BYTES: usize = 128 * 1024;
const MAX_CANDIDATE_BYTES: usize = 2048;
const MAX_MID_BYTES: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum BrowserSignal {
    Answer {
        sdp: String,
    },
    Ice {
        candidate: String,
        sdp_mid: Option<String>,
        sdp_m_line_index: Option<u16>,
    },
    Telemetry(TelemetrySample),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TelemetrySample {
    pub(crate) frames_decoded: u64,
    pub(crate) frames_dropped: u64,
    pub(crate) queue_ms: u32,
    pub(crate) rtt_ms: u32,
    pub(crate) bitrate_bps: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SignalError {
    pub(crate) code: &'static str,
    pub(crate) message: &'static str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope {
    v: u8,
    #[serde(rename = "type")]
    kind: String,
    session_id: String,
    #[serde(default)]
    sdp: Option<String>,
    #[serde(default)]
    candidate: Option<String>,
    #[serde(default)]
    sdp_mid: Option<String>,
    #[serde(default)]
    sdp_m_line_index: Option<u16>,
    #[serde(default)]
    frames_decoded: Option<u64>,
    #[serde(default)]
    frames_dropped: Option<u64>,
    #[serde(default)]
    queue_ms: Option<u32>,
    #[serde(default)]
    rtt_ms: Option<u32>,
    #[serde(default)]
    bitrate_bps: Option<u64>,
}

pub(crate) fn parse_browser_signal(
    text: &str,
    expected_session: &str,
) -> Result<BrowserSignal, SignalError> {
    if text.len() > MAX_SIGNAL_BYTES {
        return Err(error("signal-too-large", "信令消息超过大小限制"));
    }
    let envelope: Envelope =
        serde_json::from_str(text).map_err(|_| error("signal-invalid", "WebRTC 信令格式无效"))?;
    if envelope.v != 5 {
        return Err(error("version-mismatch", "WebRTC 信令版本不匹配"));
    }
    if envelope.session_id != expected_session {
        return Err(error("session-mismatch", "WebRTC 信令 sessionId 不匹配"));
    }
    match envelope.kind.as_str() {
        "media-answer" => parse_answer(envelope),
        "ice" => parse_ice(envelope),
        "telemetry" => parse_telemetry(envelope),
        "media-offer" => Err(error(
            "offer-direction-invalid",
            "浏览器只能提交 answer，offer 必须由宿主生成",
        )),
        _ => Err(error("signal-unsupported", "不支持的 WebRTC 信令类型")),
    }
}

fn parse_answer(envelope: Envelope) -> Result<BrowserSignal, SignalError> {
    let sdp = envelope
        .sdp
        .ok_or_else(|| error("sdp-missing", "缺少 SDP answer"))?;
    if sdp.is_empty()
        || sdp.len() > MAX_SDP_BYTES
        || !sdp.starts_with("v=0")
        || sdp
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\r' | '\n' | '\t'))
    {
        return Err(error("sdp-invalid", "SDP answer 内容无效"));
    }
    Ok(BrowserSignal::Answer { sdp })
}

fn parse_ice(envelope: Envelope) -> Result<BrowserSignal, SignalError> {
    let candidate = envelope
        .candidate
        .ok_or_else(|| error("candidate-missing", "缺少 ICE candidate"))?;
    if candidate.is_empty()
        || candidate.len() > MAX_CANDIDATE_BYTES
        || candidate.chars().any(char::is_control)
    {
        return Err(error("candidate-invalid", "ICE candidate 内容无效"));
    }
    if envelope.sdp_mid.as_ref().is_some_and(|mid| {
        mid.is_empty() || mid.len() > MAX_MID_BYTES || mid.chars().any(char::is_control)
    }) {
        return Err(error("mid-invalid", "ICE sdpMid 无效"));
    }
    Ok(BrowserSignal::Ice {
        candidate,
        sdp_mid: envelope.sdp_mid,
        sdp_m_line_index: envelope.sdp_m_line_index,
    })
}

fn parse_telemetry(envelope: Envelope) -> Result<BrowserSignal, SignalError> {
    let frames_decoded = envelope
        .frames_decoded
        .ok_or_else(|| error("telemetry-invalid", "缺少 framesDecoded"))?;
    let frames_dropped = envelope
        .frames_dropped
        .ok_or_else(|| error("telemetry-invalid", "缺少 framesDropped"))?;
    let queue_ms = envelope
        .queue_ms
        .ok_or_else(|| error("telemetry-invalid", "缺少 queueMs"))?;
    let rtt_ms = envelope
        .rtt_ms
        .ok_or_else(|| error("telemetry-invalid", "缺少 rttMs"))?;
    let bitrate_bps = envelope
        .bitrate_bps
        .ok_or_else(|| error("telemetry-invalid", "缺少 bitrateBps"))?;
    if queue_ms > 10_000 || rtt_ms > 60_000 || bitrate_bps > 100_000_000 {
        return Err(error("telemetry-invalid", "WebRTC 遥测值超出范围"));
    }
    Ok(BrowserSignal::Telemetry(TelemetrySample {
        frames_decoded,
        frames_dropped,
        queue_ms,
        rtt_ms,
        bitrate_bps,
    }))
}

const fn error(code: &'static str, message: &'static str) -> SignalError {
    SignalError { code, message }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_cannot_offer_media() {
        let text = serde_json::json!({
            "v": 5,
            "type": "media-offer",
            "sessionId": "sh_test",
            "sdp": "v=0\r\n"
        })
        .to_string();
        assert_eq!(
            parse_browser_signal(&text, "sh_test").unwrap_err().code,
            "offer-direction-invalid"
        );
    }

    #[test]
    fn accepts_valid_answer_and_ice() {
        let answer = serde_json::json!({
            "v": 5,
            "type": "media-answer",
            "sessionId": "sh_test",
            "sdp": "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\n"
        })
        .to_string();
        assert!(matches!(
            parse_browser_signal(&answer, "sh_test").expect("answer"),
            BrowserSignal::Answer { .. }
        ));
        let ice = serde_json::json!({
            "v": 5,
            "type": "ice",
            "sessionId": "sh_test",
            "candidate": "candidate:1 1 UDP 2122260223 192.168.1.2 5000 typ host",
            "sdpMid": "0",
            "sdpMLineIndex": 0
        })
        .to_string();
        assert!(matches!(
            parse_browser_signal(&ice, "sh_test").expect("ice"),
            BrowserSignal::Ice { .. }
        ));
    }

    #[test]
    fn rejects_wrong_session_oversize_and_telemetry_abuse() {
        let wrong = serde_json::json!({
            "v": 5,
            "type": "ice",
            "sessionId": "sh_other",
            "candidate": "candidate:1 1 UDP 1 1.2.3.4 1 typ host"
        })
        .to_string();
        assert_eq!(
            parse_browser_signal(&wrong, "sh_test").unwrap_err().code,
            "session-mismatch"
        );
        let huge = format!(
            r#"{{"v":5,"type":"media-answer","sessionId":"sh_test","sdp":"v=0{}"}}"#,
            "x".repeat(MAX_SDP_BYTES)
        );
        assert_eq!(
            parse_browser_signal(&huge, "sh_test").unwrap_err().code,
            "sdp-invalid"
        );
        let telemetry = serde_json::json!({
            "v": 5,
            "type": "telemetry",
            "sessionId": "sh_test",
            "framesDecoded": 1,
            "framesDropped": 0,
            "queueMs": 50000,
            "rttMs": 20,
            "bitrateBps": 4000000
        })
        .to_string();
        assert_eq!(
            parse_browser_signal(&telemetry, "sh_test")
                .unwrap_err()
                .code,
            "telemetry-invalid"
        );
    }
}

