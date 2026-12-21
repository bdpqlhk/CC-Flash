use super::input::ControlCapabilities;
use serde::Serialize;
use std::net::{IpAddr, SocketAddr};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Quality {
    Speed,
    Balanced,
    Sharp,
}

impl Quality {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "speed" => Some(Self::Speed),
            "balanced" => Some(Self::Balanced),
            "sharp" => Some(Self::Sharp),
            _ => None,
        }
    }

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Speed => "speed",
            Self::Balanced => "balanced",
            Self::Sharp => "sharp",
        }
    }

    pub(crate) fn bitrate(self) -> u32 {
        match self {
            Self::Speed => 2_000_000,
            Self::Balanced => 8_000_000,
            Self::Sharp => 24_000_000,
        }
    }

    pub(crate) fn max_dimension(self) -> u32 {
        match self {
            Self::Speed => 720,
            Self::Balanced => 1080,
            // 0 = 不限制(scrcpy 语义): 安卓拿满设备原生分辨率, 不缩放
            Self::Sharp => 0,
        }
    }

    pub(crate) fn max_fps(self) -> u32 {
        match self {
            Self::Speed => 20,
            Self::Balanced => 30,
            // 清晰档 60fps: 滑动/滚动观感流畅度提升
            Self::Sharp => 60,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MirrorDevice {
    pub(crate) serial: String,
    pub(crate) name: String,
    pub(crate) model: String,
    pub(crate) system_version: Option<String>,
    pub(crate) platform: String,
    pub(crate) transport: String,
    pub(crate) status: String,
    pub(crate) detail: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirelessService {
    pub(crate) name: String,
    pub(crate) address: String,
    pub(crate) kind: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MirrorInventory {
    pub(crate) available: bool,
    pub(crate) adb_path: Option<String>,
    pub(crate) adb_error: Option<String>,
    pub(crate) scrcpy_available: bool,
    pub(crate) devices: Vec<MirrorDevice>,
    pub(crate) wireless_services: Vec<WirelessService>,
    pub(crate) providers: Vec<ProviderStatus>,
    pub(crate) scanning: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProviderStatus {
    pub(crate) platform: String,
    pub(crate) available: bool,
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionSnapshot {
    pub(crate) session_id: String,
    pub(crate) serial: String,
    pub(crate) device_name: String,
    pub(crate) quality: String,
    pub(crate) state: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) fps: u32,
    pub(crate) decoded_frames: u64,
    pub(crate) first_frame_ms: Option<u64>,
    pub(crate) error: Option<String>,
    pub(crate) control: ControlCapabilities,
    pub(crate) airplay_pin: Option<String>,
}

#[derive(Debug)]
pub(crate) struct RuntimeStatus {
    pub(crate) state: String,
    /// 组件下载等启动期进度文本（前端 startProgressText 优先显示）
    pub(crate) progress_text: Option<String>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) fps: u32,
    pub(crate) decoded_frames: u64,
    pub(crate) first_frame_ms: Option<u64>,
    pub(crate) error: Option<String>,
    pub(crate) airplay_pin: Option<String>,
    pub(crate) control: Option<ControlCapabilities>,
    pub(crate) started_at: Instant,
    pub(crate) fps_window_at: Instant,
    pub(crate) fps_window_frames: u64,
}

impl RuntimeStatus {
    pub(crate) fn new() -> Self {
        let now = Instant::now();
        Self {
            state: "starting".into(),
            progress_text: None,
            width: 0,
            height: 0,
            fps: 0,
            decoded_frames: 0,
            first_frame_ms: None,
            error: None,
            airplay_pin: None,
            control: None,
            started_at: now,
            fps_window_at: now,
            fps_window_frames: 0,
        }
    }

    pub(crate) fn mark_frame(&mut self) {
        self.decoded_frames = self.decoded_frames.saturating_add(1);
        self.fps_window_frames = self.fps_window_frames.saturating_add(1);
        if self.first_frame_ms.is_none() {
            self.first_frame_ms =
                Some(self.started_at.elapsed().as_millis().min(u64::MAX as u128) as u64);
            self.state = "streaming".into();
        }
        if self.fps_window_at.elapsed().as_secs_f64() >= 1.0 {
            self.fps = (self.fps_window_frames as f64 / self.fps_window_at.elapsed().as_secs_f64())
                .round()
                .min(u32::MAX as f64) as u32;
            self.fps_window_frames = 0;
            self.fps_window_at = Instant::now();
        }
    }
}

pub(crate) fn validate_serial(serial: &str) -> Result<(), String> {
    if serial.is_empty() || serial.len() > 256 {
        return Err("设备标识为空或过长".into());
    }
    if serial.starts_with('-') || serial.chars().any(char::is_whitespace) {
        return Err("设备标识格式无效".into());
    }
    if serial.chars().any(char::is_control) {
        return Err("设备标识包含控制字符".into());
    }
    Ok(())
}

pub(crate) fn validate_private_address(address: &str) -> Result<SocketAddr, String> {
    let socket: SocketAddr = address
        .trim()
        .parse()
        .map_err(|_| "请输入手机无线调试页面的 IP:端口".to_string())?;
    if socket.port() == 0 {
        return Err("端口不能为 0".into());
    }
    let private = match socket.ip() {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local() || ip.is_loopback(),
    };
    if !private {
        return Err("只允许连接局域网中的手机设备".into());
    }
    Ok(socket)
}

pub(crate) fn validate_pair_code(code: &str) -> Result<(), String> {
    if code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit()) {
        Ok(())
    } else {
        Err("配对码必须是 6 位数字".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serial_validation_rejects_option_and_space_injection() {
        assert!(validate_serial("192.168.1.2:4001").is_ok());
        assert!(validate_serial("-s").is_err());
        assert!(validate_serial("phone one").is_err());
        assert!(validate_serial("phone\none").is_err());
    }

    #[test]
    fn wireless_addresses_are_private_and_have_ports() {
        assert_eq!(
            validate_private_address("192.168.1.2:4001")
                .expect("private address")
                .port(),
            4001
        );
        assert!(validate_private_address("8.8.8.8:4001").is_err());
        assert!(validate_private_address("192.168.1.2:0").is_err());
        assert!(validate_private_address("not-an-address").is_err());
    }

    #[test]
    fn pairing_code_is_exactly_six_digits() {
        assert!(validate_pair_code("012345").is_ok());
        assert!(validate_pair_code("12345").is_err());
        assert!(validate_pair_code("12345a").is_err());
    }

    #[test]
    fn quality_limits_are_monotonic() {
        assert!(Quality::Speed.bitrate() < Quality::Balanced.bitrate());
        assert!(Quality::Balanced.bitrate() < Quality::Sharp.bitrate());
        // Sharp.max_dimension()==0 表示不限制(拿满设备原生分辨率), 恒为画质上限
        assert_eq!(Quality::Sharp.max_dimension(), 0);
        assert!(Quality::Speed.max_dimension() < Quality::Balanced.max_dimension());
        assert!(Quality::Speed.max_fps() < Quality::Sharp.max_fps());
    }
}
