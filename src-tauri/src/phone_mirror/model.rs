use super::input::ControlCapabilities;
use serde::Serialize;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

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

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Speed => "流畅",
            Self::Balanced => "高清",
            Self::Sharp => "原画",
        }
    }

    #[cfg(test)]
    pub(crate) fn bitrate(self) -> u32 {
        match self {
            Self::Speed => 2_000_000,
            Self::Balanced => 8_000_000,
            Self::Sharp => 24_000_000,
        }
    }

    #[cfg(test)]
    pub(crate) fn max_dimension(self) -> u32 {
        match self {
            Self::Speed => 720,
            Self::Balanced => 1080,
            // 0 = 不限制(scrcpy 语义): 安卓拿满设备原生分辨率, 不缩放
            Self::Sharp => 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn max_fps(self) -> u32 {
        match self {
            Self::Speed => 20,
            Self::Balanced => 30,
            // 清晰档 60fps: 滑动/滚动观感流畅度提升
            Self::Sharp => 60,
        }
    }

    /// 自适应阶梯中该用户档位对应的基础级别。
    pub(crate) fn base_level(self) -> u8 {
        match self {
            Self::Sharp => 0,
            Self::Balanced => 3,
            Self::Speed => 6,
        }
    }
}

pub(crate) const ADAPTIVE_PROFILE_COUNT: usize = 9;
pub(crate) const ADAPTIVE_MAX_LEVEL: u8 = (ADAPTIVE_PROFILE_COUNT - 1) as u8;
pub(crate) const ADAPTIVE_BAD_SAMPLE_LIMIT: u8 = 4;
pub(crate) const ADAPTIVE_GOOD_SAMPLE_LIMIT: u8 = 12;
pub(crate) const ADAPTIVE_COOLDOWN: Duration = Duration::from_secs(4);
pub(crate) const ADAPTIVE_KEYFRAME_INTERVAL: Duration = Duration::from_millis(1200);

/// 单调自适应阶梯：每级只退化一个维度（先帧率、再码率、最后分辨率）。
/// 索引 0/3/6 分别对应原画/高清/流畅的用户初始档位。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AdaptiveProfile {
    pub(crate) level: u8,
    pub(crate) quality: Quality,
    pub(crate) fps: u32,
    pub(crate) bitrate: u32,
    pub(crate) max_dimension: u32,
}

const fn adaptive_profile(
    level: u8,
    quality: Quality,
    fps: u32,
    bitrate: u32,
    max_dimension: u32,
) -> AdaptiveProfile {
    AdaptiveProfile {
        level,
        quality,
        fps,
        bitrate,
        max_dimension,
    }
}

pub(crate) const ADAPTIVE_PROFILES: [AdaptiveProfile; ADAPTIVE_PROFILE_COUNT] = [
    adaptive_profile(0, Quality::Sharp, 60, 24_000_000, 0),
    adaptive_profile(1, Quality::Sharp, 30, 24_000_000, 0),
    adaptive_profile(2, Quality::Sharp, 30, 12_000_000, 0),
    adaptive_profile(3, Quality::Balanced, 30, 8_000_000, 1080),
    adaptive_profile(4, Quality::Balanced, 20, 8_000_000, 1080),
    adaptive_profile(5, Quality::Balanced, 20, 4_000_000, 1080),
    adaptive_profile(6, Quality::Speed, 20, 2_000_000, 720),
    adaptive_profile(7, Quality::Speed, 15, 2_000_000, 720),
    adaptive_profile(8, Quality::Speed, 15, 1_000_000, 720),
];

impl AdaptiveProfile {
    pub(crate) fn for_level(level: u8) -> Self {
        ADAPTIVE_PROFILES[usize::from(level.min(ADAPTIVE_MAX_LEVEL))]
    }

    pub(crate) fn step(self) -> &'static str {
        match self.level {
            0 => "base",
            1 | 4 | 7 => "frame-rate",
            2 | 5 | 8 => "bitrate",
            3 | 6 => "resolution",
            _ => "base",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        self.quality.label()
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AdaptiveStatus {
    pub(crate) supported: bool,
    pub(crate) state: &'static str,
    pub(crate) level: u8,
    pub(crate) base_level: u8,
    pub(crate) target_fps: u32,
    pub(crate) target_bitrate: u32,
    pub(crate) max_dimension: u32,
    pub(crate) label: &'static str,
    pub(crate) step: &'static str,
    pub(crate) reason: Option<&'static str>,
    pub(crate) switching: bool,
    pub(crate) waiting_keyframe: bool,
    pub(crate) keyframe_requests: u64,
    pub(crate) transitions: u64,
}

impl AdaptiveStatus {
    pub(crate) fn new(supported: bool, base: Quality) -> Self {
        let base_level = base.base_level();
        let profile = AdaptiveProfile::for_level(base_level);
        Self {
            supported,
            state: if supported { "steady" } else { "unsupported" },
            level: base_level,
            base_level,
            target_fps: profile.fps,
            target_bitrate: profile.bitrate,
            max_dimension: profile.max_dimension,
            label: profile.label(),
            step: profile.step(),
            reason: if supported {
                None
            } else {
                Some("当前设备保持固定画质，仍会检测卡顿并请求关键帧")
            },
            switching: false,
            waiting_keyframe: false,
            keyframe_requests: 0,
            transitions: 0,
        }
    }

    pub(crate) fn apply_profile(&mut self, profile: AdaptiveProfile) {
        self.level = profile.level;
        self.target_fps = profile.fps;
        self.target_bitrate = profile.bitrate;
        self.max_dimension = profile.max_dimension;
        self.label = profile.label();
        self.step = profile.step();
    }

    pub(crate) fn refresh_state(&mut self, recovering: bool, reason: Option<&'static str>) {
        if !self.supported {
            self.state = "unsupported";
            self.reason = Some("当前设备保持固定画质，仍会检测卡顿并请求关键帧");
            return;
        }
        if self.level > self.base_level {
            self.state = if recovering {
                "recovering"
            } else {
                "degraded"
            };
        } else {
            self.state = "steady";
        }
        self.reason = reason;
    }
}

/// 滞回自适应闸门：连续坏样本降一档，连续好样本升一档，切档后冷却。
#[derive(Debug)]
pub(crate) struct AdaptiveGate {
    supported: bool,
    base_level: u8,
    level: u8,
    bad_samples: u8,
    good_samples: u8,
    recovering: bool,
    transitions: u64,
    cooldown_until: Option<Instant>,
    last_keyframe_request: Option<Instant>,
    reason: Option<&'static str>,
}

impl AdaptiveGate {
    pub(crate) fn new(supported: bool, base: Quality) -> Self {
        let level = base.base_level();
        Self {
            supported,
            base_level: level,
            level,
            bad_samples: 0,
            good_samples: 0,
            recovering: false,
            transitions: 0,
            cooldown_until: None,
            last_keyframe_request: None,
            reason: None,
        }
    }

    pub(crate) fn supported(&self) -> bool {
        self.supported
    }

    #[cfg(test)]
    pub(crate) fn level(&self) -> u8 {
        self.level
    }

    pub(crate) fn profile(&self) -> AdaptiveProfile {
        AdaptiveProfile::for_level(self.level)
    }

    pub(crate) fn recovering(&self) -> bool {
        self.recovering
    }

    pub(crate) fn transitions(&self) -> u64 {
        self.transitions
    }

    pub(crate) fn reason(&self) -> Option<&'static str> {
        self.reason
    }

    pub(crate) fn reset_streak(&mut self) {
        self.bad_samples = 0;
        self.good_samples = 0;
    }

    /// 默认网络诱因的入口(单测/闸门语义锁定用); 控制器走 observe_with_cause。
    #[cfg(test)]
    pub(crate) fn observe(
        &mut self,
        bad: bool,
        good: bool,
        now: Instant,
    ) -> Option<AdaptiveProfile> {
        self.observe_with_cause(bad, good, now, AdaptiveCause::Network)
    }

    /// `cause` 只影响降档原因文案: 网络类信号与"设备编码帧率不足"分开提示,
    /// 避免用户网络正常时看到"网络波动"的误报。
    pub(crate) fn observe_with_cause(
        &mut self,
        bad: bool,
        good: bool,
        now: Instant,
        cause: AdaptiveCause,
    ) -> Option<AdaptiveProfile> {
        if !self.supported {
            return None;
        }
        if let Some(until) = self.cooldown_until {
            if now < until {
                return None;
            }
            self.cooldown_until = None;
        }
        if bad {
            self.good_samples = 0;
            self.bad_samples = self.bad_samples.saturating_add(1);
            if self.bad_samples >= ADAPTIVE_BAD_SAMPLE_LIMIT {
                self.bad_samples = 0;
                if self.level < ADAPTIVE_MAX_LEVEL {
                    self.level += 1;
                    self.recovering = false;
                    self.transitions = self.transitions.saturating_add(1);
                    self.cooldown_until = Some(now + ADAPTIVE_COOLDOWN);
                    let profile = self.profile();
                    self.reason = Some(degrade_reason(profile, cause));
                    return Some(profile);
                }
            }
            return None;
        }
        if good {
            self.bad_samples = self.bad_samples.saturating_sub(1);
            self.good_samples = self.good_samples.saturating_add(1);
            if self.good_samples >= ADAPTIVE_GOOD_SAMPLE_LIMIT {
                self.good_samples = 0;
                if self.level > self.base_level {
                    self.level -= 1;
                    self.recovering = self.level > self.base_level;
                    self.transitions = self.transitions.saturating_add(1);
                    self.cooldown_until = Some(now + ADAPTIVE_COOLDOWN);
                    self.reason = if self.recovering {
                        Some("网络恢复，正在回升画质")
                    } else {
                        None
                    };
                    return Some(self.profile());
                }
            }
            return None;
        }
        self.good_samples = self.good_samples.saturating_sub(1);
        self.bad_samples = self.bad_samples.saturating_sub(1);
        None
    }

    pub(crate) fn allow_keyframe_request(&mut self, now: Instant) -> bool {
        if let Some(last) = self.last_keyframe_request {
            if now.saturating_duration_since(last) < ADAPTIVE_KEYFRAME_INTERVAL {
                return false;
            }
        }
        self.last_keyframe_request = Some(now);
        true
    }
}

/// 降档诱因: 决定给用户看的原因文案。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdaptiveCause {
    /// 队列/发送/解码/RTT/丢包等传输侧信号。
    Network,
    /// 采集侧帧率低于目标档位(手机编码器跟不上), 与网络无关。
    Capture,
}

fn degrade_reason(profile: AdaptiveProfile, cause: AdaptiveCause) -> &'static str {
    match cause {
        AdaptiveCause::Capture => "手机输出帧率低于目标，已按实际帧率降低档位",
        AdaptiveCause::Network => match profile.step() {
            "frame-rate" => "网络波动，已自动降低帧率",
            "bitrate" => "网络波动，已自动降低码率",
            "resolution" => "网络波动，已自动降低分辨率",
            _ => "网络波动，已自动降低画质",
        },
    }
}

/// 采集线程与自适应控制器之间的共享控制面：
/// 目标档位用于 Android scrcpy 运行时重启切档，关键帧请求为一次性标志。
#[derive(Debug)]
pub(crate) struct CaptureControl {
    target_level: AtomicU8,
    keyframe_requested: AtomicBool,
}

impl CaptureControl {
    pub(crate) fn new(base: Quality) -> Self {
        Self {
            target_level: AtomicU8::new(base.base_level()),
            keyframe_requested: AtomicBool::new(false),
        }
    }

    pub(crate) fn target_level(&self) -> u8 {
        self.target_level.load(Ordering::Acquire)
    }

    pub(crate) fn set_target_level(&self, level: u8) {
        self.target_level
            .store(level.min(ADAPTIVE_MAX_LEVEL), Ordering::Release);
    }

    pub(crate) fn request_keyframe(&self) {
        self.keyframe_requested.store(true, Ordering::Release);
    }

    pub(crate) fn take_keyframe_request(&self) -> bool {
        self.keyframe_requested.swap(false, Ordering::AcqRel)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DecodeTelemetry {
    pub(crate) frames_received: u64,
    pub(crate) frames_decoded: u64,
    pub(crate) frames_dropped: u64,
    pub(crate) bytes_received: u64,
    // ---- 网络层(前端 getStats 同次上报; 浏览器不支持的字段恒 0, 控制器据此跳过判定) ----
    /// inbound-rtp packetsReceived(累计)
    pub(crate) packets_received: u64,
    /// inbound-rtp packetsLost(累计, 负值已在前端截断为 0)
    pub(crate) packets_lost: u64,
    /// Chromium freezeCount(累计; Safari 无此字段)
    pub(crate) freezes: u64,
    /// Chromium totalFreezesDuration 换算毫秒(累计)
    pub(crate) freeze_ms: u64,
    /// ICE candidate-pair currentRoundTripTime(毫秒, 瞬时值; 0 = 不可用)
    pub(crate) rtt_ms: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DecodeSnapshot {
    pub(crate) received: u64,
    pub(crate) decoded: u64,
    pub(crate) dropped: u64,
    pub(crate) bytes: u64,
    pub(crate) packets_received: u64,
    pub(crate) packets_lost: u64,
    pub(crate) freezes: u64,
    pub(crate) freeze_ms: u64,
    pub(crate) rtt_ms: u32,
    pub(crate) reports: u64,
}

/// 前端 WebRTC getStats() 上报的真实解码反馈（累计值）。
/// 用互斥锁保证四个累计计数来自同一次上报，避免控制器跨上报读到撕裂快照。
#[derive(Debug, Default)]
pub(crate) struct DecodeFeedback {
    snapshot: std::sync::Mutex<DecodeSnapshot>,
}

impl DecodeFeedback {
    pub(crate) fn update(&self, telemetry: DecodeTelemetry) {
        let mut snapshot = self
            .snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        snapshot.received = telemetry.frames_received;
        snapshot.decoded = telemetry.frames_decoded;
        snapshot.dropped = telemetry.frames_dropped;
        snapshot.bytes = telemetry.bytes_received;
        snapshot.packets_received = telemetry.packets_received;
        snapshot.packets_lost = telemetry.packets_lost;
        snapshot.freezes = telemetry.freezes;
        snapshot.freeze_ms = telemetry.freeze_ms;
        snapshot.rtt_ms = telemetry.rtt_ms;
        snapshot.reports = snapshot.reports.saturating_add(1);
    }

    pub(crate) fn snapshot(&self) -> DecodeSnapshot {
        *self
            .snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// 链路质量(供 UI 展示"延迟/丢包/卡顿", 解释自适应为何降档)。
/// 由自适应控制器按最近一次浏览器上报刷新; 0 = 浏览器未提供或尚无数据。
#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LinkStatus {
    /// ICE 往返时延(毫秒)
    pub(crate) rtt_ms: u32,
    /// 最近上报周期丢包率(千分比)
    pub(crate) loss_permille: u16,
    /// 累计卡顿(冻结)次数, 仅 Chromium 系上报
    pub(crate) freezes: u64,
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
    pub(crate) bitrate_bps: u64,
    pub(crate) frame_interval_ms: u32,
    pub(crate) dropped_frames: u64,
    pub(crate) link: LinkStatus,
    pub(crate) adaptive: AdaptiveStatus,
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
    /// 本地 WebRTC transport 实际发送码率（bps）
    pub(crate) bitrate_bps: u64,
    /// 最近帧间隔 EWMA（毫秒）
    pub(crate) frame_interval_ms: u32,
    /// 发送队列累计丢帧
    pub(crate) dropped_frames: u64,
    /// 链路质量(RTT/丢包/卡顿), 自适应控制器刷新
    pub(crate) link: LinkStatus,
    pub(crate) adaptive: AdaptiveStatus,
    pub(crate) started_at: Instant,
    pub(crate) fps_window_at: Instant,
    pub(crate) fps_window_frames: u64,
    pub(crate) last_frame_at: Option<Instant>,
}

impl RuntimeStatus {
    pub(crate) fn new(supported: bool, base: Quality) -> Self {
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
            bitrate_bps: 0,
            frame_interval_ms: 0,
            dropped_frames: 0,
            link: LinkStatus::default(),
            adaptive: AdaptiveStatus::new(supported, base),
            started_at: now,
            fps_window_at: now,
            fps_window_frames: 0,
            last_frame_at: None,
        }
    }

    /// 采集线程每交付一帧调用: 帧间隔 EWMA、累计帧数、首帧耗时与 1s 窗口 FPS。
    pub(crate) fn mark_frame(&mut self) {
        self.mark_frame_at(Instant::now());
    }

    fn mark_frame_at(&mut self, now: Instant) {
        if let Some(last) = self.last_frame_at {
            let delta_ms = now.saturating_duration_since(last).as_secs_f64() * 1000.0;
            if delta_ms.is_finite() && delta_ms > 0.0 {
                let sample = delta_ms.clamp(1.0, 60_000.0);
                self.frame_interval_ms = if self.frame_interval_ms == 0 {
                    sample.round() as u32
                } else {
                    ((f64::from(self.frame_interval_ms) * 3.0 + sample) / 4.0).round() as u32
                };
            }
        }
        self.last_frame_at = Some(now);
        self.adaptive.waiting_keyframe = false;
        self.decoded_frames = self.decoded_frames.saturating_add(1);
        self.fps_window_frames = self.fps_window_frames.saturating_add(1);
        if self.first_frame_ms.is_none() {
            self.first_frame_ms = Some(
                now.saturating_duration_since(self.started_at)
                    .as_millis()
                    .min(u64::MAX as u128) as u64,
            );
            self.state = "streaming".into();
        }
        self.refresh_fps(now);
    }

    /// 结算 1s 窗口的实时 FPS(窗口未满 1s 则不动)。采集线程逐帧调用; 自适应
    /// 控制器每 tick 兜底调用——scrcpy 画面静止时不出帧, 没有兜底就会一直
    /// 显示最后一次结算的数字, 用户看到的"实时 FPS"实际是几分钟前的。
    pub(crate) fn refresh_fps(&mut self, now: Instant) {
        let elapsed = now
            .saturating_duration_since(self.fps_window_at)
            .as_secs_f64();
        if elapsed < 1.0 {
            return;
        }
        self.fps = (self.fps_window_frames as f64 / elapsed)
            .round()
            .min(u32::MAX as f64) as u32;
        self.fps_window_frames = 0;
        self.fps_window_at = now;
    }

    /// 采集重启切档后调用: 清掉帧间隔/帧率窗口的跨代基准。否则重启空窗(≈1s)
    /// 会被当成一个帧间隔样本, 抬高自适应的排队等待阈值并在 UI 上显示假帧间隔。
    /// 首帧耗时、累计帧数与当前 FPS 不受影响(切换期间由"切换中"徽章解释)。
    pub(crate) fn reset_stream_timing(&mut self) {
        self.last_frame_at = None;
        self.fps_window_frames = 0;
        self.fps_window_at = Instant::now();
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

    #[test]
    fn adaptive_ladder_changes_one_dimension_at_a_time() {
        assert_eq!(ADAPTIVE_PROFILES.len(), ADAPTIVE_PROFILE_COUNT);
        for pair in ADAPTIVE_PROFILES.windows(2) {
            let (high, low) = (pair[0], pair[1]);
            assert_eq!(low.level, high.level + 1);
            assert!(low.fps <= high.fps);
            assert!(low.bitrate <= high.bitrate);
            let high_dim = if high.max_dimension == 0 {
                u32::MAX
            } else {
                high.max_dimension
            };
            let low_dim = if low.max_dimension == 0 {
                u32::MAX
            } else {
                low.max_dimension
            };
            assert!(low_dim <= high_dim);
            let changed = high.fps != low.fps
                || high.bitrate != low.bitrate
                || high.max_dimension != low.max_dimension;
            assert!(changed, "level {} does not differ from {}", low.level, high.level);
        }
        assert_eq!(ADAPTIVE_PROFILES[1].step(), "frame-rate");
        assert_eq!(ADAPTIVE_PROFILES[2].step(), "bitrate");
        assert_eq!(ADAPTIVE_PROFILES[3].step(), "resolution");
        assert_eq!(ADAPTIVE_PROFILES[4].step(), "frame-rate");
        assert_eq!(ADAPTIVE_PROFILES[5].step(), "bitrate");
        assert_eq!(ADAPTIVE_PROFILES[6].step(), "resolution");
        assert_eq!(ADAPTIVE_PROFILES[7].step(), "frame-rate");
        assert_eq!(ADAPTIVE_PROFILES[8].step(), "bitrate");
        assert_eq!(ADAPTIVE_PROFILES[0].step(), "base");
    }

    #[test]
    fn quality_base_profiles_match_user_modes() {
        for quality in [Quality::Sharp, Quality::Balanced, Quality::Speed] {
            let profile = AdaptiveProfile::for_level(quality.base_level());
            assert_eq!(profile.quality, quality);
            assert_eq!(profile.fps, quality.max_fps());
            assert_eq!(profile.bitrate, quality.bitrate());
            assert_eq!(profile.max_dimension, quality.max_dimension());
            assert_eq!(profile.label(), quality.label());
            let status = AdaptiveStatus::new(true, quality);
            assert_eq!(status.level, quality.base_level());
            assert_eq!(status.state, "steady");
            assert_eq!(status.label, quality.label());
        }
        let fixed = AdaptiveStatus::new(false, Quality::Balanced);
        assert_eq!(fixed.state, "unsupported");
        assert!(!fixed.supported);
        assert!(fixed.reason.is_some());
    }

    #[test]
    fn adaptive_gate_degrades_and_recovers_with_hysteresis() {
        let mut gate = AdaptiveGate::new(true, Quality::Sharp);
        let mut now = Instant::now();
        for _ in 0..ADAPTIVE_BAD_SAMPLE_LIMIT - 1 {
            assert_eq!(gate.observe(true, false, now), None);
            now += Duration::from_millis(500);
        }
        let degraded_at = now;
        let stepped = gate
            .observe(true, false, now)
            .expect("fourth consecutive bad sample steps down");
        assert_eq!(stepped.level, 1);
        assert_eq!(stepped.step(), "frame-rate");
        assert_eq!(gate.level(), 1);
        assert_eq!(gate.transitions(), 1);
        assert!(gate.reason().is_some());
        assert!(!gate.recovering());

        // 切档冷却窗口内忽略样本，既不继续降档也不累计好样本
        now += Duration::from_millis(500);
        for step in 0..6 {
            let result = if step % 2 == 0 {
                gate.observe(true, false, now)
            } else {
                gate.observe(false, true, now)
            };
            assert_eq!(result, None);
            now += Duration::from_millis(500);
            assert!(now < degraded_at + ADAPTIVE_COOLDOWN);
        }
        assert_eq!(gate.level(), 1);
        assert_eq!(gate.transitions(), 1);

        // 冷却结束后需要连续 12 个好样本才回升一档
        now = degraded_at + ADAPTIVE_COOLDOWN;
        for _ in 0..ADAPTIVE_GOOD_SAMPLE_LIMIT - 1 {
            assert_eq!(gate.observe(false, true, now), None);
            now += Duration::from_millis(500);
        }
        let recovered = gate.observe(false, true, now).expect("good samples recover a step");
        assert_eq!(recovered.level, 0);
        assert_eq!(gate.level(), 0);
        assert_eq!(gate.transitions(), 2);
        assert!(!gate.recovering());
        assert_eq!(gate.reason(), None);
    }

    #[test]
    fn adaptive_gate_is_bounded_by_floor_and_base_level() {
        let mut gate = AdaptiveGate::new(true, Quality::Speed);
        let mut now = Instant::now();
        let mut steps = Vec::new();
        for _ in 0..40 {
            now += Duration::from_secs(1);
            if let Some(profile) = gate.observe(true, false, now) {
                steps.push(profile.level);
            }
        }
        assert_eq!(steps, vec![7, 8]);
        assert_eq!(gate.level(), ADAPTIVE_MAX_LEVEL);

        let mut recoveries = Vec::new();
        for _ in 0..80 {
            now += Duration::from_secs(1);
            if let Some(profile) = gate.observe(false, true, now) {
                recoveries.push(profile.level);
            }
        }
        assert_eq!(recoveries, vec![7, 6]);
        assert_eq!(gate.level(), Quality::Speed.base_level());
        assert!(!gate.recovering());
        assert_eq!(gate.reason(), None);
    }

    #[test]
    fn adaptive_gate_uses_one_sided_urn_for_intermediate_steps() {
        let mut gate = AdaptiveGate::new(true, Quality::Sharp);
        let mut now = Instant::now();
        for _ in 0..4 {
            now += Duration::from_secs(5);
            let _ = gate.observe(true, false, now);
        }
        assert_eq!(gate.level(), 1);
        // 3 个坏样本后用 1 个好样本只抵消 1 格坏计数（不清零），再 2 个坏样本才降下一档
        for _ in 0..3 {
            now += Duration::from_secs(5);
            assert_eq!(gate.observe(true, false, now), None);
        }
        now += Duration::from_secs(5);
        assert_eq!(gate.observe(false, true, now), None);
        now += Duration::from_secs(5);
        assert_eq!(gate.observe(true, false, now), None);
        now += Duration::from_secs(5);
        assert!(gate.observe(true, false, now).is_some());
        assert_eq!(gate.level(), 2);

        // 恢复只回到用户选择的原画档(0)，不跨档升到更高
        let mut recovering = AdaptiveGate::new(true, Quality::Sharp);
        let mut now = Instant::now();
        for _ in 0..120 {
            now += Duration::from_secs(1);
            let _ = recovering.observe(true, false, now);
        }
        assert_eq!(recovering.level(), ADAPTIVE_MAX_LEVEL);
        let mut levels = Vec::new();
        for _ in 0..200 {
            now += Duration::from_secs(1);
            if let Some(profile) = recovering.observe(false, true, now) {
                levels.push(profile.level);
            }
        }
        assert_eq!(levels, vec![7, 6, 5, 4, 3, 2, 1, 0]);
        assert_eq!(recovering.level(), 0);
    }

    #[test]
    fn unsupported_gate_never_switches_but_keyframes_are_rate_limited() {
        let mut gate = AdaptiveGate::new(false, Quality::Balanced);
        let mut now = Instant::now();
        for _ in 0..100 {
            now += Duration::from_millis(500);
            assert_eq!(gate.observe(true, false, now), None);
        }
        assert_eq!(gate.level(), Quality::Balanced.base_level());
        assert!(!gate.supported());

        assert!(gate.allow_keyframe_request(now));
        assert!(!gate.allow_keyframe_request(now + Duration::from_millis(300)));
        assert!(!gate.allow_keyframe_request(now + ADAPTIVE_KEYFRAME_INTERVAL - Duration::from_millis(1)));
        assert!(gate.allow_keyframe_request(now + ADAPTIVE_KEYFRAME_INTERVAL));
    }

    #[test]
    fn runtime_status_tracks_frame_interval_and_live_metrics() {
        let mut status = RuntimeStatus::new(true, Quality::Balanced);
        assert_eq!(status.adaptive.state, "steady");
        status.adaptive.waiting_keyframe = true;
        status.mark_frame();
        status.mark_frame();
        assert_eq!(status.decoded_frames, 2);
        assert_eq!(status.state, "streaming");
        assert!(status.first_frame_ms.is_some());
        assert!(!status.adaptive.waiting_keyframe);
        assert!(status.frame_interval_ms >= 1);
        assert!(status.frame_interval_ms <= 60_000);
    }

    #[test]
    fn runtime_status_fps_decays_to_zero_when_no_frames_flow() {
        let mut status = RuntimeStatus::new(true, Quality::Balanced);
        let start = status.fps_window_at;
        // 第一个窗口内 31 帧(1.023s, 刚跨过 1s 结算点) → 逐帧路径结算出 30 FPS
        for frame in 1..=31u32 {
            status.mark_frame_at(start + Duration::from_millis(33) * frame);
        }
        assert_eq!(status.fps, 30);
        // 窗口刚好 30 帧(990ms)时未满 1s, 不结算——验证结算点确实是 1s
        let mut early = RuntimeStatus::new(true, Quality::Balanced);
        let early_start = early.fps_window_at;
        for frame in 1..=30u32 {
            early.mark_frame_at(early_start + Duration::from_millis(33) * frame);
        }
        assert_eq!(early.fps, 0);
        assert_eq!(early.fps_window_frames, 30, "未结算的帧留在窗口里");

        // 画面静止: 控制器 500ms 一次兜底结算, 窗口未满 1s 不动
        let settled = status.fps_window_at;
        status.refresh_fps(settled + Duration::from_millis(500));
        assert_eq!(status.fps, 30);
        // 满 1s 仍无帧 → 0(前端 v-if 随之隐藏 FPS 段, 不再显示陈旧数字)
        status.refresh_fps(settled + Duration::from_millis(1100));
        assert_eq!(status.fps, 0);
        status.refresh_fps(settled + Duration::from_millis(1600));
        assert_eq!(status.fps, 0);

        // 恢复出帧后由逐帧路径重新结算
        let resumed = status.fps_window_at;
        for frame in 1..=31u32 {
            status.mark_frame_at(resumed + Duration::from_millis(33) * frame);
        }
        assert_eq!(status.fps, 30);
    }

    #[test]
    fn runtime_status_reset_stream_timing_drops_restart_gap() {
        let mut status = RuntimeStatus::new(true, Quality::Sharp);
        let start = status.fps_window_at;
        status.mark_frame_at(start + Duration::from_millis(100));
        status.mark_frame_at(start + Duration::from_millis(133));
        assert_eq!(status.frame_interval_ms, 33);

        // 切档重启: 重启后的首帧不采样帧间隔, EWMA 保持重启前的真实值
        status.reset_stream_timing();
        assert_eq!(
            status.fps_window_frames, 0,
            "帧率窗口从零开始, 不继承重启前的帧"
        );
        let restarted = status.fps_window_at;
        status.mark_frame_at(restarted + Duration::from_millis(33));
        assert_eq!(status.frame_interval_ms, 33);
        status.mark_frame_at(restarted + Duration::from_millis(66));
        assert_eq!(status.frame_interval_ms, 33);

        // 首帧耗时、累计帧数与 streaming 状态跨重启保留
        assert_eq!(status.first_frame_ms, Some(100));
        assert_eq!(status.decoded_frames, 4);
        assert_eq!(status.state, "streaming");
    }

    #[test]
    fn capture_control_round_trips_target_and_keyframe_flag() {
        let control = CaptureControl::new(Quality::Balanced);
        assert_eq!(control.target_level(), 3);
        control.set_target_level(8);
        assert_eq!(control.target_level(), 8);
        control.set_target_level(255);
        assert_eq!(control.target_level(), ADAPTIVE_MAX_LEVEL);
        assert!(!control.take_keyframe_request());
        control.request_keyframe();
        assert!(control.take_keyframe_request());
        assert!(!control.take_keyframe_request());
    }

    #[test]
    fn decode_feedback_reports_latest_counters() {
        let feedback = DecodeFeedback::default();
        assert_eq!(feedback.snapshot(), DecodeSnapshot::default());
        feedback.update(DecodeTelemetry {
            frames_received: 120,
            frames_decoded: 118,
            frames_dropped: 2,
            bytes_received: 900_000,
            ..Default::default()
        });
        let snapshot = feedback.snapshot();
        assert_eq!(snapshot.received, 120);
        assert_eq!(snapshot.decoded, 118);
        assert_eq!(snapshot.dropped, 2);
        assert_eq!(snapshot.bytes, 900_000);
        assert_eq!(snapshot.reports, 1);
        // 网络字段缺省为 0 = 不可用, 不会被当成丢包/高延迟
        assert_eq!(
            (snapshot.packets_received, snapshot.packets_lost, snapshot.rtt_ms),
            (0, 0, 0)
        );

        feedback.update(DecodeTelemetry {
            packets_received: 1_000,
            packets_lost: 40,
            freezes: 2,
            freeze_ms: 7_500,
            rtt_ms: 85,
            ..Default::default()
        });
        let snapshot = feedback.snapshot();
        assert_eq!(snapshot.reports, 2);
        assert_eq!(
            (snapshot.packets_received, snapshot.packets_lost),
            (1_000, 40)
        );
        assert_eq!((snapshot.freezes, snapshot.freeze_ms), (2, 7_500));
        assert_eq!(snapshot.rtt_ms, 85);
        // 第二次上报未带帧计数 → 覆盖为 0(同一次上报的快照, 不跨上报拼接)
        assert_eq!(snapshot.received, 0);
    }

    #[test]
    fn degrade_reason_distinguishes_network_from_capture() {
        let frame_rate_step = ADAPTIVE_PROFILES[1];
        assert_eq!(frame_rate_step.step(), "frame-rate");
        assert_eq!(
            degrade_reason(frame_rate_step, AdaptiveCause::Network),
            "网络波动，已自动降低帧率"
        );
        assert_eq!(degrade_reason(frame_rate_step, AdaptiveCause::Capture),
            "手机输出帧率低于目标，已按实际帧率降低档位");
        assert_eq!(
            degrade_reason(ADAPTIVE_PROFILES[2], AdaptiveCause::Network),
            "网络波动，已自动降低码率"
        );
        assert_eq!(
            degrade_reason(ADAPTIVE_PROFILES[3], AdaptiveCause::Network),
            "网络波动，已自动降低分辨率"
        );

        // 采集侧诱因走同一套滞回/阶梯, 只是原因文案不同
        let mut gate = AdaptiveGate::new(true, Quality::Sharp);
        let mut now = Instant::now();
        let mut stepped = None;
        for _ in 0..ADAPTIVE_BAD_SAMPLE_LIMIT {
            now += Duration::from_millis(500);
            stepped = gate.observe_with_cause(true, false, now, AdaptiveCause::Capture);
        }
        let stepped = stepped.expect("capture-side cause still steps down");
        assert_eq!(stepped.level, 1);
        assert_eq!(
            gate.reason(),
            Some("手机输出帧率低于目标，已按实际帧率降低档位")
        );
        assert!(gate.supported());
    }
}
