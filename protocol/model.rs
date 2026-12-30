use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) const SHARE_PROTOCOL_VERSION: u8 = 5;
pub(crate) const TICKET_TTL: Duration = Duration::from_secs(10 * 60);
pub(crate) const RESUME_TTL: Duration = Duration::from_secs(5 * 60);
/// 可信设备(码授权/审批通过)的长恢复窗(AirHand 式, 12-27 用户拍板): 撤销/宿主
/// 结束会话即失效, 否则 30 天内断线可无感接回。非可信 viewer 仍用 RESUME_TTL(5 分钟)。
pub(crate) const RESUME_TTL_TRUSTED: Duration = Duration::from_secs(30 * 24 * 3600);
pub(crate) const CONTROL_LEASE_TTL: Duration = Duration::from_secs(30);
pub(crate) const WORKER_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(6);
pub(crate) const SHARE_TARGET_WIDTH: u32 = 1280;
pub(crate) const SHARE_TARGET_HEIGHT: u32 = 720;
pub(crate) const SHARE_TARGET_FPS: u32 = 15;
pub(crate) const SHARE_TARGET_BITRATE_BPS: u32 = 2_500_000;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum QualityProfile {
    /// 省流: 720p · 15fps · 2.5 Mbps, 弱网省流量
    #[default]
    Saver,
    /// 均衡: 1080p · 30fps · 4 Mbps, 办公首选
    Balanced,
    /// 流畅: 1080p · 60fps · 8 Mbps, 滚动与动画更顺滑
    Fluid,
    /// 高清: 1440p · 60fps · 16 Mbps, 设计/看图
    Hd,
    /// 原画: 原始分辨率 · 60fps · 30 Mbps, 局域网(width/height 由会话创建时按显示器实际分辨率落定)
    Original,
}

impl QualityProfile {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "saver" | "smooth" | "720p" => Some(Self::Saver),
            "balanced" | "1080p" | "1080p30" => Some(Self::Balanced),
            "fluid" | "1080p60" => Some(Self::Fluid),
            "hd" | "1440p" => Some(Self::Hd),
            "original" | "raw" => Some(Self::Original),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Saver => "saver",
            Self::Balanced => "balanced",
            Self::Fluid => "fluid",
            Self::Hd => "hd",
            Self::Original => "original",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MediaQuality {
    pub(crate) profile: QualityProfile,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) fps: u32,
    pub(crate) bitrate_bps: u32,
}

impl MediaQuality {
    pub(crate) const fn saver() -> Self {
        Self {
            profile: QualityProfile::Saver,
            width: SHARE_TARGET_WIDTH,
            height: SHARE_TARGET_HEIGHT,
            fps: SHARE_TARGET_FPS,
            bitrate_bps: SHARE_TARGET_BITRATE_BPS,
        }
    }

    pub(crate) const fn balanced() -> Self {
        Self {
            profile: QualityProfile::Balanced,
            width: 1920,
            height: 1080,
            fps: 30,
            bitrate_bps: 4_000_000,
        }
    }

    pub(crate) const fn fluid() -> Self {
        Self {
            profile: QualityProfile::Fluid,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_bps: 8_000_000,
        }
    }

    pub(crate) const fn hd() -> Self {
        Self {
            profile: QualityProfile::Hd,
            width: 2560,
            height: 1440,
            fps: 60,
            bitrate_bps: 16_000_000,
        }
    }

    /// 原画: width/height 为 0 哨兵, 由会话创建时按显示器实际分辨率落定
    pub(crate) const fn original() -> Self {
        Self {
            profile: QualityProfile::Original,
            width: 0,
            height: 0,
            fps: 60,
            bitrate_bps: 30_000_000,
        }
    }

    pub(crate) const fn initial(profile: QualityProfile) -> Self {
        match profile {
            QualityProfile::Saver => Self::saver(),
            QualityProfile::Balanced => Self::balanced(),
            QualityProfile::Fluid => Self::fluid(),
            QualityProfile::Hd => Self::hd(),
            QualityProfile::Original => Self::original(),
        }
    }

    #[cfg_attr(not(any(feature = "share-encode", test)), allow(dead_code))]
    pub(crate) fn frame_interval(self) -> Duration {
        Duration::from_nanos(1_000_000_000 / u64::from(self.fps.max(1)))
    }

    pub(crate) const fn is_supported(self) -> bool {
        matches!(
            (
                self.profile,
                self.width,
                self.height,
                self.fps,
                self.bitrate_bps
            ),
            (
                QualityProfile::Saver,
                SHARE_TARGET_WIDTH,
                SHARE_TARGET_HEIGHT,
                SHARE_TARGET_FPS,
                SHARE_TARGET_BITRATE_BPS
            ) | (QualityProfile::Balanced, 1920, 1080, 30, 4_000_000)
                // 旧 hd 档(1080p30/6M)的自适应中间步, 保留兼容
                | (QualityProfile::Balanced, 1920, 1080, 30, 6_000_000)
                | (QualityProfile::Fluid, 1920, 1080, 60, 8_000_000)
                | (QualityProfile::Hd, 2560, 1440, 60, 16_000_000)
                // 原画: 分辨率由会话创建时按显示器落定
                | (QualityProfile::Original, _, _, 60, 30_000_000)
        )
    }

    pub(crate) const fn degrade(self) -> Option<Self> {
        match (
            self.profile,
            self.width,
            self.height,
            self.fps,
            self.bitrate_bps
        ) {
            // 原画 → 高清 → 流畅 → 均衡 → 省流
            (QualityProfile::Original, _, _, _, _) => Some(Self::hd()),
            (QualityProfile::Hd, 2560, 1440, 60, 16_000_000) => Some(Self::fluid()),
            (QualityProfile::Fluid, 1920, 1080, 60, 8_000_000) => Some(Self::balanced()),
            (QualityProfile::Balanced, 1920, 1080, 30, 6_000_000) => Some(Self {
                bitrate_bps: 4_000_000,
                ..self
            }),
            (QualityProfile::Balanced, 1920, 1080, 30, 4_000_000) => Some(Self::saver()),
            _ => None,
        }
    }

    pub(crate) const fn recover(self) -> Option<Self> {
        match (
            self.profile,
            self.width,
            self.height,
            self.fps,
            self.bitrate_bps
        ) {
            // 原画的原始分辨率无法从降级步还原(显示器尺寸只有创建时知道), 高清为恢复上限
            (QualityProfile::Saver, SHARE_TARGET_WIDTH, SHARE_TARGET_HEIGHT, SHARE_TARGET_FPS, SHARE_TARGET_BITRATE_BPS) => Some(Self::balanced()),
            (QualityProfile::Balanced, 1920, 1080, 30, 4_000_000) => Some(Self::fluid()),
            (QualityProfile::Balanced, 1920, 1080, 30, 6_000_000) => Some(Self::fluid()),
            (QualityProfile::Fluid, 1920, 1080, 60, 8_000_000) => Some(Self::hd()),
            _ => None,
        }
    }
}

impl Default for MediaQuality {
    fn default() -> Self {
        Self::saver()
    }
}

#[cfg(test)]
mod quality_tests {
    use super::*;

    #[test]
    fn parse_keeps_legacy_and_new_names() {
        assert_eq!(QualityProfile::parse("smooth"), Some(QualityProfile::Saver));
        assert_eq!(QualityProfile::parse("720p"), Some(QualityProfile::Saver));
        assert_eq!(QualityProfile::parse("balanced"), Some(QualityProfile::Balanced));
        assert_eq!(QualityProfile::parse("1080p"), Some(QualityProfile::Balanced));
        assert_eq!(QualityProfile::parse("fluid"), Some(QualityProfile::Fluid));
        assert_eq!(QualityProfile::parse("hd"), Some(QualityProfile::Hd));
        assert_eq!(QualityProfile::parse("1440p"), Some(QualityProfile::Hd));
        assert_eq!(QualityProfile::parse("original"), Some(QualityProfile::Original));
        assert_eq!(QualityProfile::parse("ultra"), None);
    }

    #[test]
    fn presets_match_design_specs() {
        let saver = MediaQuality::saver();
        assert_eq!((saver.width, saver.height, saver.fps, saver.bitrate_bps), (1280, 720, 15, 2_500_000));
        let balanced = MediaQuality::balanced();
        assert_eq!((balanced.width, balanced.height, balanced.fps, balanced.bitrate_bps), (1920, 1080, 30, 4_000_000));
        let fluid = MediaQuality::fluid();
        assert_eq!((fluid.width, fluid.height, fluid.fps, fluid.bitrate_bps), (1920, 1080, 60, 8_000_000));
        let hd = MediaQuality::hd();
        assert_eq!((hd.width, hd.height, hd.fps, hd.bitrate_bps), (2560, 1440, 60, 16_000_000));
        let original = MediaQuality::original();
        assert_eq!((original.width, original.height, original.fps, original.bitrate_bps), (0, 0, 60, 30_000_000));
        assert!(original.is_supported());
    }

    #[test]
    fn degrade_ladder_descends_to_saver() {
        let steps = MediaQuality::original().degrade().expect("original -> hd");
        assert_eq!(steps.profile, QualityProfile::Hd);
        let steps = steps.degrade().expect("hd -> fluid");
        assert_eq!(steps.profile, QualityProfile::Fluid);
        let steps = steps.degrade().expect("fluid -> balanced");
        assert_eq!(
            (steps.profile, steps.width, steps.height, steps.fps, steps.bitrate_bps),
            (QualityProfile::Balanced, 1920, 1080, 30, 4_000_000)
        );
        let steps = steps.degrade().expect("balanced -> saver");
        assert_eq!(steps.profile, QualityProfile::Saver);
        assert_eq!(steps.degrade(), None);
    }

    #[test]
    fn legacy_hd_bitrate_step_still_adapts() {
        let legacy = MediaQuality { bitrate_bps: 6_000_000, ..MediaQuality::balanced() };
        assert!(legacy.is_supported());
        let stepped = legacy.degrade().expect("legacy 6M -> 4M");
        assert_eq!(stepped.bitrate_bps, 4_000_000);
        let recovered = stepped.recover().expect("balanced 4M -> fluid");
        assert_eq!(recovered.profile, QualityProfile::Fluid);
    }

    #[test]
    fn recover_ladder_ascends_but_stops_below_original() {
        let saver = MediaQuality::saver();
        let balanced = saver.recover().expect("saver -> balanced");
        let fluid = balanced.recover().expect("balanced -> fluid");
        let hd = fluid.recover().expect("fluid -> hd");
        assert_eq!(hd.profile, QualityProfile::Hd);
        assert_eq!(hd.recover(), None, "原始分辨率需要创建时的显示器尺寸, 恢复上限为高清");
    }

    #[test]
    fn original_sentinel_only_supported_with_concrete_dims_after_probe() {
        let concrete = MediaQuality { width: 3008, height: 1692, ..MediaQuality::original() };
        assert!(concrete.is_supported());
        let degraded = concrete.degrade().expect("concrete original -> hd");
        assert_eq!(degraded.profile, QualityProfile::Hd);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum ShareState {
    WaitingApproval,
    ViewOnly,
    ControlRequested,
    ControlGranted,
    InputActive,
    Reconnecting,
    Suspended,
    Ended,
}

impl ShareState {
    pub(crate) fn is_terminal(self) -> bool {
        matches!(self, Self::Ended)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum ShareSource {
    Screen,
    Window,
}

impl ShareSource {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "screen" => Some(Self::Screen),
            "window" => Some(Self::Window),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum PermissionMode {
    ViewOnly,
    ControlRequestable,
}

impl PermissionMode {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "view" | "view-only" | "viewonly" => Some(Self::ViewOnly),
            "control" | "control-requestable" | "controlrequestable" => {
                Some(Self::ControlRequestable)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ShareCapabilities {
    pub(crate) view: bool,
    pub(crate) request_control: bool,
    pub(crate) control_trusted: bool,
    pub(crate) input: bool,
    pub(crate) media: bool,
    pub(crate) reason: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ShareTransport {
    pub(crate) media: String,
    pub(crate) control: String,
    pub(crate) path: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ShareMetrics {
    pub(crate) first_frame_width: Option<u32>,
    pub(crate) first_frame_height: Option<u32>,
    pub(crate) first_frame_elapsed_ms: Option<u64>,
    pub(crate) encoded_frames: u64,
    pub(crate) encoded_bytes: u64,
    pub(crate) encoded_keyframes: u64,
    pub(crate) encode_width: Option<u32>,
    pub(crate) encode_height: Option<u32>,
    pub(crate) last_encode_us: Option<u64>,
    pub(crate) target_bitrate_bps: u32,
    pub(crate) target_fps: u32,
    pub(crate) target_width: u32,
    pub(crate) target_height: u32,
    pub(crate) quality_profile: String,
    pub(crate) viewer_frames_decoded: u64,
    pub(crate) viewer_frames_dropped: u64,
    pub(crate) viewer_queue_ms: u32,
    pub(crate) viewer_rtt_ms: u32,
    pub(crate) viewer_bitrate_bps: u64,
    pub(crate) telemetry_at_ms: Option<u64>,
    pub(crate) source_revision: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkerCapabilityState {
    pub(crate) capture: bool,
    pub(crate) encode: bool,
    pub(crate) webrtc: bool,
    pub(crate) input: bool,
    pub(crate) platform: String,
    pub(crate) reason: String,
    pub(crate) screen_permission: String,
    pub(crate) input_permission: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PublicViewer {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) platform: String,
    pub(crate) connected_at_ms: u64,
    pub(crate) resume_expires_in_sec: u64,
    pub(crate) peer: String,
    /// 观看端 WS 当前是否在线(宿主 UI 显示"观看端已断开，等待重连"; 发起端
    /// 自动重连监测据此区分"暂时掉线"与"会话已结束")。
    pub(crate) connected: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PublicSnapshot {
    pub(crate) version: u8,
    pub(crate) session_id: String,
    pub(crate) revision: u64,
    pub(crate) state: ShareState,
    pub(crate) source: ShareSource,
    pub(crate) source_label: String,
    pub(crate) source_target: Option<String>,
    pub(crate) permission: PermissionMode,
    pub(crate) trusted_auto_control: bool,
    pub(crate) created_at_ms: u64,
    pub(crate) ticket_expires_in_sec: Option<u64>,
    pub(crate) safety_code: Option<String>,
    pub(crate) viewer: Option<PublicViewer>,
    pub(crate) request_id: Option<String>,
    pub(crate) request_kind: Option<String>,
    pub(crate) epoch: u64,
    pub(crate) paused_reason: Option<String>,
    pub(crate) ended_reason: Option<String>,
    pub(crate) capabilities: ShareCapabilities,
    pub(crate) transport: ShareTransport,
    pub(crate) metrics: ShareMetrics,
    pub(crate) ui_theme: Option<String>,
    pub(crate) ui_mode: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AuditEvent {
    pub(crate) at_ms: u64,
    pub(crate) session_id: String,
    pub(crate) action: String,
    pub(crate) outcome: String,
    pub(crate) detail: String,
}

#[derive(Debug)]
pub(crate) struct ViewerSession {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) platform: String,
    pub(crate) peer: String,
    pub(crate) resume_digest: [u8; 32],
    pub(crate) connected_at_ms: u64,
    /// 可信设备 ID(自 Session.trusted_device_id 复制): 恢复窗分级与撤销断流的判据。
    pub(crate) trusted_device_id: Option<String>,
    pub(crate) resume_expires_at: Instant,
    /// WS 连接代际(遍2 中低-4): 每次 authenticate/resume 成功自增。旧 socket 迟到的
    /// viewer_disconnected 携带旧代际, 与当前值不匹配时不得撤销新连接的控制租约
    /// (网络抖动重连后控制被收回)。
    pub(crate) connection_seq: u64,
    /// 观看端 WS 当前是否在线(authenticate 置位, viewer_disconnected/end 清零)。
    /// 离线期间媒体重连与遥测超时不再收尾会话(2026-12-30 用户实锤: 观看端点"断开"
    /// 后引擎 peer 关闭 → Reconnecting, 60s media-reconnect-timeout 把会话结束,
    /// 观看端承诺的 5 分钟恢复窗口形同虚设), 统一只由 resume_expires_at 恢复窗口计时。
    pub(crate) connected: bool,
}

#[derive(Debug)]
pub(crate) struct ControlLease {
    pub(crate) controller_id: String,
    pub(crate) epoch: u64,
    pub(crate) expires_at: Instant,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SessionPolicy {
    pub(crate) auto_approve_view: bool,
    pub(crate) auto_grant_control: bool,
    pub(crate) quality: MediaQuality,
    pub(crate) ui_theme: Option<String>,
    pub(crate) ui_mode: Option<String>,
    /// 连接码/可信直连创建的会话记录其来源请求(2026-12-30 AirHand 式无感重连):
    /// 发起端凭此用签名请求查询/结束"自己创建的那个会话", 宿主据此把自动重连
    /// 监测权限绑定到创建者设备, 其他可信设备不可查询或结束别人的会话。
    pub(crate) connect_origin: Option<TrustedConnectOrigin>,
}

/// 可信直连会话的来源: 创建它的连接请求 id + 发起设备 id。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TrustedConnectOrigin {
    pub(crate) request_id: String,
    pub(crate) requester_device_id: String,
}

#[derive(Debug)]
pub(crate) struct Session {
    pub(crate) id: String,
    pub(crate) created_at_ms: u64,
    pub(crate) state: ShareState,
    pub(crate) source: ShareSource,
    pub(crate) source_label: String,
    pub(crate) source_target: Option<String>,
    pub(crate) permission: PermissionMode,
    pub(crate) auto_approve_view: bool,
    pub(crate) auto_grant_control: bool,
    pub(crate) quality: MediaQuality,
    pub(crate) quality_bad_samples: u8,
    pub(crate) quality_good_samples: u8,
    pub(crate) ticket_digest: Option<[u8; 32]>,
    pub(crate) ticket_expires_at: Option<Instant>,
    pub(crate) safety_code: Option<String>,
    pub(crate) view_request_id: Option<String>,
    pub(crate) control_request_id: Option<String>,
    pub(crate) control_requested_at: Option<Instant>,
    /// 可信设备的设备 ID(码授权/审批通过的会话由 approve 写入): 恢复窗按此分级,
    /// None = 非可信来源(5 分钟窗)。
    pub(crate) trusted_device_id: Option<String>,
    pub(crate) viewer: Option<ViewerSession>,
    pub(crate) view_approved: bool,
    pub(crate) lease: Option<ControlLease>,
    pub(crate) epoch: u64,
    pub(crate) revision: u64,
    pub(crate) paused_reason: Option<String>,
    pub(crate) ended_reason: Option<String>,
    pub(crate) last_worker_heartbeat: Option<Instant>,
    pub(crate) worker_capabilities: WorkerCapabilityState,
    pub(crate) worker_pid: Option<u32>,
    pub(crate) worker_started_at_ms: Option<u64>,
    pub(crate) worker_state: String,
    pub(crate) worker_seq: u64,
    pub(crate) first_frame_width: Option<u32>,
    pub(crate) first_frame_height: Option<u32>,
    pub(crate) first_frame_elapsed_ms: Option<u64>,
    pub(crate) encoded_frames: u64,
    pub(crate) encoded_bytes: u64,
    pub(crate) encoded_keyframes: u64,
    pub(crate) encode_width: Option<u32>,
    pub(crate) encode_height: Option<u32>,
    pub(crate) last_encode_us: Option<u64>,
    pub(crate) last_encode_at_ms: Option<u64>,
    pub(crate) viewer_frames_decoded: u64,
    pub(crate) viewer_frames_dropped: u64,
    pub(crate) viewer_queue_ms: u32,
    pub(crate) viewer_rtt_ms: u32,
    pub(crate) viewer_bitrate_bps: u64,
    pub(crate) telemetry_at_ms: Option<u64>,
    pub(crate) reconnect_deadline: Option<Instant>,
    pub(crate) source_revision: Option<String>,
    pub(crate) last_telemetry_at: Option<Instant>,
    pub(crate) ui_theme: Option<String>,
    pub(crate) ui_mode: Option<String>,
    /// 可信直连来源请求(见 SessionPolicy.connect_origin); 手动创建的共享为 None。
    pub(crate) connect_origin: Option<TrustedConnectOrigin>,
}

impl Session {
    // AirHand 式恢复窗改造(12-27): trusted_device_id 使参数达 8 个 —— 会话七要素
    // 语义清晰, 拆参数结构体的收益低于直观性, 显式豁免。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        id: String,
        source: ShareSource,
        source_label: String,
        source_target: Option<String>,
        permission: PermissionMode,
        ticket_digest: [u8; 32],
        policy: SessionPolicy,
        trusted_device_id: Option<String>,
    ) -> Self {
        let now = Instant::now();
        Self {
            id,
            created_at_ms: unix_ms(),
            trusted_device_id,
            state: ShareState::WaitingApproval,
            source,
            source_label,
            source_target,
            permission,
            auto_approve_view: policy.auto_approve_view,
            auto_grant_control: policy.auto_grant_control,
            quality: policy.quality,
            quality_bad_samples: 0,
            quality_good_samples: 0,
            ticket_digest: Some(ticket_digest),
            ticket_expires_at: Some(now + TICKET_TTL),
            safety_code: None,
            view_request_id: None,
            control_request_id: None,
            control_requested_at: None,
            viewer: None,
            view_approved: false,
            lease: None,
            epoch: 0,
            revision: 0,
            paused_reason: None,
            ended_reason: None,
            last_worker_heartbeat: None,
            worker_capabilities: WorkerCapabilityState::default(),
            worker_pid: None,
            worker_started_at_ms: None,
            worker_state: "starting".into(),
            worker_seq: 0,
            first_frame_width: None,
            first_frame_height: None,
            first_frame_elapsed_ms: None,
            encoded_frames: 0,
            encoded_bytes: 0,
            encoded_keyframes: 0,
            encode_width: None,
            encode_height: None,
            last_encode_us: None,
            last_encode_at_ms: None,
            viewer_frames_decoded: 0,
            viewer_frames_dropped: 0,
            viewer_queue_ms: 0,
            viewer_rtt_ms: 0,
            viewer_bitrate_bps: 0,
            telemetry_at_ms: None,
            reconnect_deadline: None,
            source_revision: None,
            last_telemetry_at: None,
            ui_theme: policy.ui_theme,
            ui_mode: policy.ui_mode,
            connect_origin: policy.connect_origin,
        }
    }

    pub(crate) fn snapshot(&self, now: Instant) -> PublicSnapshot {
        let viewer = self.viewer.as_ref().map(|viewer| PublicViewer {
            id: viewer.id.clone(),
            name: viewer.name.clone(),
            platform: viewer.platform.clone(),
            connected_at_ms: viewer.connected_at_ms,
            resume_expires_in_sec: remaining_secs(viewer.resume_expires_at, now),
            peer: viewer.peer.clone(),
            connected: viewer.connected,
        });
        let request = match self.state {
            ShareState::WaitingApproval => self
                .view_request_id
                .as_ref()
                .map(|id| (id.clone(), "view".to_string())),
            ShareState::ControlRequested => self
                .control_request_id
                .as_ref()
                .map(|id| (id.clone(), "control".to_string())),
            _ => None,
        };
        let can_view = self.view_approved
            && matches!(
                self.state,
                ShareState::ViewOnly
                    | ShareState::ControlRequested
                    | ShareState::ControlGranted
                    | ShareState::InputActive
                    | ShareState::Reconnecting
            );
        // trust 判定经 trust_hook 注入(仅主进程有设备身份栈; 引擎/移动目标未注入恒拒绝)
        #[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
        let can_request_control = self.permission == PermissionMode::ControlRequestable
            && self.state == ShareState::ViewOnly
            && self.viewer.is_some()
            && super::trust_hook::control_trust().0;
        #[cfg(not(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios")))))]
        let can_request_control = false;
        let worker_connected = self
            .last_worker_heartbeat
            .is_some_and(|at| now.saturating_duration_since(at) <= WORKER_HEARTBEAT_TIMEOUT);
        let can_input = self.state == ShareState::InputActive
            && worker_connected
            && self.worker_capabilities.input;
        let media_ready = worker_connected
            && self.worker_capabilities.capture
            && self.worker_capabilities.encode
            && self.worker_capabilities.webrtc;
        #[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
        let (trust_allowed_ref, trust_reason) = super::trust_hook::control_trust();
        #[cfg(not(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios")))))]
        let (trust_allowed_ref, trust_reason) = (false, String::new());
        // trust_reason 来自 hook(引擎/移动端为空串), 分支值统一 String 保证两侧 cfg 组合同构
        let capability_reason: String = if !trust_allowed_ref {
            trust_reason
        } else if self.state == ShareState::Reconnecting {
            "媒体连接中断，正在恢复；控制权限已释放".to_string()
        } else if !worker_connected {
            "媒体与输入 worker 未连接".to_string()
        } else if !media_ready {
            // 采集/编码不可用时透出 worker 原始原因(如"未授予屏幕录制权限"), 观看端
            // 直接可见(2026-12-30 用户截图: 控制窗口紫屏无画面却没有任何原因提示);
            // 仅缺 WebRTC 协商时保留通用文案, worker 原话"等待宿主批准"会误导可信直连
            let reported = self.worker_capabilities.reason.trim();
            if !(self.worker_capabilities.capture && self.worker_capabilities.encode)
                && !reported.is_empty()
            {
                reported.to_string()
            } else {
                "worker 已连接，采集、编码或 WebRTC 能力尚未启用".to_string()
            }
        } else if !self.worker_capabilities.input {
            "观看能力可用，输入注入能力尚未启用".to_string()
        } else {
            "worker 能力已就绪".to_string()
        };
        PublicSnapshot {
            version: SHARE_PROTOCOL_VERSION,
            session_id: self.id.clone(),
            revision: self.revision,
            state: self.state,
            source: self.source,
            source_label: self.source_label.clone(),
            source_target: self.source_target.clone(),
            permission: self.permission,
            trusted_auto_control: self.auto_approve_view && self.auto_grant_control,
            created_at_ms: self.created_at_ms,
            ticket_expires_in_sec: self
                .ticket_expires_at
                .map(|expires| remaining_secs(expires, now)),
            safety_code: self.safety_code.clone(),
            viewer,
            request_id: request.as_ref().map(|(id, _)| id.clone()),
            request_kind: request.map(|(_, kind)| kind),
            epoch: self.epoch,
            paused_reason: self.paused_reason.clone(),
            ended_reason: self.ended_reason.clone(),
            capabilities: ShareCapabilities {
                view: can_view,
                request_control: can_request_control,
                control_trusted: trust_allowed_ref,
                input: can_input,
                media: media_ready,
                reason: capability_reason,
            },
            transport: ShareTransport {
                media: if media_ready {
                    "ready".into()
                } else {
                    "unavailable".into()
                },
                control: if can_input {
                    "ready".into()
                } else {
                    "unavailable".into()
                },
                path: "lan-direct".into(),
            },
            metrics: ShareMetrics {
                first_frame_width: self.first_frame_width,
                first_frame_height: self.first_frame_height,
                first_frame_elapsed_ms: self.first_frame_elapsed_ms,
                encoded_frames: self.encoded_frames,
                encoded_bytes: self.encoded_bytes,
                encoded_keyframes: self.encoded_keyframes,
                encode_width: self.encode_width,
                encode_height: self.encode_height,
                last_encode_us: self.last_encode_us,
                target_bitrate_bps: self.quality.bitrate_bps,
                target_fps: self.quality.fps,
                target_width: self.quality.width,
                target_height: self.quality.height,
                quality_profile: self.quality.profile.as_str().into(),
                viewer_frames_decoded: self.viewer_frames_decoded,
                viewer_frames_dropped: self.viewer_frames_dropped,
                viewer_queue_ms: self.viewer_queue_ms,
                viewer_rtt_ms: self.viewer_rtt_ms,
                viewer_bitrate_bps: self.viewer_bitrate_bps,
                telemetry_at_ms: self.telemetry_at_ms,
                source_revision: self.source_revision.clone(),
            },
            ui_theme: self.ui_theme.clone(),
            ui_mode: self.ui_mode.clone(),
        }
    }

    pub(crate) fn revoke_control(&mut self, reason: &str) {
        if self.lease.is_some()
            || matches!(
                self.state,
                ShareState::ControlGranted | ShareState::InputActive
            )
        {
            self.lease = None;
            self.epoch = self.epoch.saturating_add(1);
            self.control_request_id = None;
            self.control_requested_at = None;
            if self.view_approved && self.viewer.is_some() {
                self.state = ShareState::ViewOnly;
            } else {
                self.state = ShareState::WaitingApproval;
            }
            self.paused_reason = Some(reason.to_string());
            self.reconnect_deadline = None;
            self.last_telemetry_at = None;
        }
    }

    pub(crate) fn destroy_credentials(&mut self) {
        self.safety_code = None;
        self.ticket_digest = None;
        self.ticket_expires_at = None;
        self.view_request_id = None;
        self.control_request_id = None;
        self.control_requested_at = None;
        self.lease = None;
        if let Some(viewer) = self.viewer.as_mut() {
            viewer.resume_digest = [0u8; 32];
            viewer.resume_expires_at = Instant::now();
        }
    }

    pub(crate) fn end(&mut self, reason: &str) {
        self.destroy_credentials();
        self.state = ShareState::Ended;
        self.reconnect_deadline = None;
        self.last_telemetry_at = None;
        self.ended_reason = Some(reason.to_string());
        self.epoch = self.epoch.saturating_add(1);
        if let Some(viewer) = self.viewer.as_mut() {
            viewer.connected = false;
        }
    }
}

pub(crate) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

pub(crate) fn remaining_secs(expires_at: Instant, now: Instant) -> u64 {
    expires_at.saturating_duration_since(now).as_secs()
}
