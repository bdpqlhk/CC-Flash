use super::events::{emit_status, MirrorEventSink};
use super::input::{ControlCapabilities, InputEvent, InputHandle};
use super::model::{
    validate_serial, AdaptiveGate, CaptureControl, DecodeFeedback, DecodeTelemetry, MirrorDevice,
    MirrorInventory, ProviderStatus, Quality, RuntimeStatus, SessionSnapshot,
};
use super::process::{lock_recover, terminate_child};
use super::provider::{
    provider_for_platform, CaptureRuntime, InputSlot, MirrorProvider, StopMode,
};
use crate::media::webrtc_video::{
    spawn as spawn_video, VideoEvent, VideoFeedback, VideoFeedbackSnapshot, VideoTransport,
};
use serde_json::{json, Value};
use std::net::{Shutdown, TcpStream};
use std::path::Path;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

static MANAGER: OnceLock<Mutex<PhoneMirrorManager>> = OnceLock::new();
static LIFECYCLE: OnceLock<Mutex<()>> = OnceLock::new();
static OPERATION: OnceLock<Mutex<()>> = OnceLock::new();
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(15);
// HDC setup and one SDK reconnection can take longer than an Android start.
const HARMONY_FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(40);
const IPHONE_FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(70);
const AIRPLAY_FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(5 * 60);
// 自适应控制器：500ms 采样一次，100ms 粒度感知停止；坏信号锁存 1.5s，
// 避免前端 1s 一次的解码上报让坏/好样本交替、永远攒不够连续 4 个坏样本。
const ADAPTIVE_SAMPLE_INTERVAL: Duration = Duration::from_millis(500);
const ADAPTIVE_POLL_INTERVAL: Duration = Duration::from_millis(100);
const ADAPTIVE_BAD_LATCH: Duration = Duration::from_millis(1500);
const ADAPTIVE_QUEUE_WAIT_MIN_US: u64 = 150_000;
const ADAPTIVE_SEND_TIME_LIMIT_US: u64 = 150_000;

struct ActiveSession {
    remote: RemoteSlot,
    platform: String,
    session_id: String,
    serial: String,
    device_name: String,
    quality: Quality,
    status: Arc<Mutex<RuntimeStatus>>,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    extra_children: Vec<Arc<Mutex<Option<Child>>>>,
    capture_thread: Option<JoinHandle<()>>,
    stop_mode: StopMode,
    video: VideoTransport,
    input: InputSlot,
    fallback_control: ControlCapabilities,
    decode_feedback: Arc<DecodeFeedback>,
    controller_thread: Option<JoinHandle<()>>,
    capture_stop: Option<TcpStream>,
}

impl ActiveSession {
    fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(input) = lock_recover(&self.input).take() {
            input.reset();
        }
        if let Some(stream) = self.capture_stop.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        if let Some(mut child) = lock_recover(&self.child).take() {
            terminate_child(&mut child, self.stop_mode);
        }
        for child in &self.extra_children {
            if let Some(mut child) = lock_recover(child).take() {
                terminate_child(&mut child, self.stop_mode);
            }
        }
        #[cfg(target_os = "macos")]
        if self.platform == "ios" {
            super::iphone::mark_capture_stopped();
        }
        if let Some(thread) = self.capture_thread.take() {
            let _ = thread.join();
        }
        // 采集线程退出前可能刚把重启后的新输入句柄放回槽里，这里统一清空。
        drop(lock_recover(&self.input).take());
        if let Some(thread) = self.controller_thread.take() {
            let _ = thread.join();
        }
    }

    fn snapshot(&self) -> SessionSnapshot {
        let status = self
            .status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let control = lock_recover(&self.input)
            .as_ref()
            .map(InputHandle::capabilities)
            .unwrap_or_else(|| self.fallback_control.clone());
        SessionSnapshot {
            session_id: self.session_id.clone(),
            serial: self.serial.clone(),
            device_name: self.device_name.clone(),
            quality: self.quality.key().into(),
            state: status.state.clone(),
            width: status.width,
            height: status.height,
            fps: status.fps,
            decoded_frames: status.decoded_frames,
            first_frame_ms: status.first_frame_ms,
            error: status.error.clone(),
            control,
            airplay_pin: status.airplay_pin.clone(),
            bitrate_bps: status.bitrate_bps,
            frame_interval_ms: status.frame_interval_ms,
            dropped_frames: status.dropped_frames,
            adaptive: status.adaptive.clone(),
        }
    }
}

impl Drop for ActiveSession {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Default)]
struct PhoneMirrorManager {
    /// 多会话: 每台已连接设备各自保持投屏会话(2026-12-21 用户要求——
    /// 已连接设备间切换不再互踢, 仅点停止投屏才结束对应会话)。
    sessions: Vec<ActiveSession>,
    providers: Vec<Arc<dyn MirrorProvider>>,
}

fn find_session<'a>(
    state: &'a PhoneMirrorManager,
    session_id: &str,
) -> Option<&'a ActiveSession> {
    state
        .sessions
        .iter()
        .find(|active| active.session_id == session_id)
}

fn manager() -> &'static Mutex<PhoneMirrorManager> {
    MANAGER.get_or_init(|| Mutex::new(PhoneMirrorManager::default()))
}

fn lifecycle() -> &'static Mutex<()> {
    LIFECYCLE.get_or_init(|| Mutex::new(()))
}

fn lock_operation(lock: &'static Mutex<()>) -> MutexGuard<'static, ()> {
    match lock.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            lock.clear_poison();
            poisoned.into_inner()
        }
    }
}

fn operation() -> MutexGuard<'static, ()> {
    lock_operation(OPERATION.get_or_init(|| Mutex::new(())))
}

pub(crate) struct StartResult {
    pub(crate) snapshot: SessionSnapshot,
    pub(crate) offer: String,
}

pub(crate) fn scan(app_data_dir: &Path) -> Result<MirrorInventory, String> {
    let _operation = operation();
    let mut combined = MirrorInventory {
        available: false,
        adb_path: None,
        adb_error: None,
        scrcpy_available: false,
        devices: Vec::new(),
        wireless_services: Vec::new(),
        providers: Vec::new(),
        scanning: false,
    };
    for platform in ["android", "ios", "harmony", "airplay"] {
        match provider_for_platform(platform, app_data_dir) {
            Ok(provider) => {
                remember_provider(&provider);
                let inventory = provider.scan();
                combined.available |= inventory.available;
                combined.scrcpy_available |= inventory.scrcpy_available;
                combined.devices.extend(inventory.devices);
                combined
                    .wireless_services
                    .extend(inventory.wireless_services);
                if platform == "android" {
                    combined.adb_path = inventory.adb_path;
                    combined.adb_error = inventory.adb_error.clone();
                }
                combined.providers.push(ProviderStatus {
                    platform: platform.into(),
                    available: inventory.available,
                    error: inventory.adb_error,
                });
            }
            Err(error) => {
                if platform == "android" {
                    combined.adb_error = Some(error.clone());
                }
                combined.providers.push(ProviderStatus {
                    platform: platform.into(),
                    available: false,
                    error: Some(error),
                });
            }
        }
    }
    Ok(combined)
}

pub(crate) fn pair(
    app_data_dir: &Path,
    platform: &str,
    address: &str,
    code: &str,
    connect_address: Option<&str>,
) -> Result<Value, String> {
    let _operation = operation();
    let provider = provider_for_platform(platform, app_data_dir)?;
    remember_provider(&provider);
    provider.pair(address, code, connect_address)
}

pub(crate) fn android_wireless_services(
    app_data_dir: &Path,
) -> Result<Vec<super::model::WirelessService>, String> {
    let _operation = operation();
    let adb = super::adb::AdbRuntime::discover(app_data_dir)?;
    adb.wireless_services()
}

pub(crate) fn connect(
    app_data_dir: &Path,
    platform: &str,
    address: &str,
) -> Result<MirrorDevice, String> {
    let _operation = operation();
    let provider = provider_for_platform(platform, app_data_dir)?;
    remember_provider(&provider);
    provider.connect(address)
}

pub(crate) fn disconnect(app_data_dir: &Path, platform: &str, address: &str) -> Result<(), String> {
    let _operation = operation();
    let provider = provider_for_platform(platform, app_data_dir)?;
    remember_provider(&provider);
    provider.disconnect(address)
}

pub(crate) fn start(
    app_data_dir: &Path,
    platform: &str,
    events: Arc<dyn MirrorEventSink>,
    serial: &str,
    quality: Quality,
) -> Result<StartResult, String> {
    if SHUTTING_DOWN.load(Ordering::Acquire) {
        return Err("应用正在退出，不能开始新的手机投屏".into());
    }
    let _operation = operation();
    validate_serial(serial)?;
    let _lifecycle = lifecycle()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    {
        let state = manager()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // 同一设备串行保护: 该设备会话已活时不重复开(前端切换视角不会走到这),
        // 否则二次采集会与现有会话争抢设备(如 scrcpy 二连踢)。
        if state
            .sessions
            .iter()
            .any(|active| active.serial == serial && active.platform == platform)
        {
            return Err("该设备已在投屏中，请直接从已连接列表切换查看".into());
        }
    }

    let provider = provider_for_platform(platform, app_data_dir)?;
    remember_provider(&provider);
    let session_id = crate::server::random_token();
    let supported = platform == "android";
    let status = Arc::new(Mutex::new(RuntimeStatus::new(supported, quality)));
    let stop = Arc::new(AtomicBool::new(false));
    let capture_control = Arc::new(CaptureControl::new(quality));
    let decode_feedback = Arc::new(DecodeFeedback::default());
    let input_slot: InputSlot = Arc::new(Mutex::new(None));
    let mut video = spawn_video("CC Flash Phone".into())?;
    video.start(&session_id)?;
    let video_events = video.take_events()?;
    let offer = wait_for_offer(&video_events, &session_id, Duration::from_secs(8))?;
    // (局域网 viewer 远程通道已随 share-webrtc 拆分移入引擎桥, 阶段5视频桥恢复)
    let writer = video.writer();
    // 自适应控制器读取每个 sink 的队列/发送反馈；本机 sink 恒在首位。
    let mut feedbacks: Vec<Arc<VideoFeedback>> = Vec::new();
    if let Some(feedback) = video.feedback() {
        feedbacks.push(feedback);
    }
    let prepared = match provider.prepare(
        serial,
        quality,
        CaptureRuntime {
            writer,
            status: Arc::clone(&status),
            stop: Arc::clone(&stop),
            events: Arc::clone(&events),
            session_id: session_id.clone(),
            control: Arc::clone(&capture_control),
            input: Arc::clone(&input_slot),
        },
    ) {
        Ok(prepared) => prepared,
        Err(error) => {
            drop(video);
            return Err(error);
        }
    };
    let device_name = prepared.device_name;
    let child = prepared.child;
    let extra_children = prepared.extra_children;
    let capture_thread = prepared.capture_thread;
    let stop_mode = prepared.stop_mode;
    let input = prepared.input;
    let fallback_control = prepared.fallback_control;
    let capture_stop = prepared.capture_stop;
    let status_at_start = Arc::clone(&status);
    let stop_at_start = Arc::clone(&stop);
    let controller_context = AdaptiveContext {
        status: Arc::clone(&status),
        control: Arc::clone(&capture_control),
        decode: Arc::clone(&decode_feedback),
        feedbacks,
        events: Arc::clone(&events),
        session_id: session_id.clone(),
        serial: serial.to_string(),
        stop: Arc::clone(&stop),
    };
    let mut active = ActiveSession {
        remote: RemoteSlot::Idle,
        platform: platform.to_string(),
        session_id: session_id.clone(),
        serial: serial.to_string(),
        device_name: device_name.clone(),
        quality,
        status,
        stop,
        child,
        extra_children,
        capture_thread: Some(capture_thread),
        stop_mode,
        video,
        input,
        fallback_control,
        decode_feedback,
        controller_thread: None,
        capture_stop,
    };
    match spawn_adaptive_controller(controller_context, supported, quality, &session_id) {
        Ok(thread) => active.controller_thread = Some(thread),
        Err(error) => {
            active.stop();
            return Err(error);
        }
    }
    let snapshot = active.snapshot();
    if SHUTTING_DOWN.load(Ordering::Acquire) {
        active.stop();
        return Err("应用正在退出，手机投屏启动已取消".into());
    }
    let mut state = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if SHUTTING_DOWN.load(Ordering::Acquire) {
        drop(state);
        active.stop();
        return Err("应用正在退出，手机投屏启动已取消".into());
    }
    remember_provider_locked(&mut state, &provider);
    state.sessions.push(active);
    drop(state);
    drop(_lifecycle);
    if let Err(error) = spawn_media_watchdog(
        Arc::clone(&events),
        session_id.clone(),
        serial.to_string(),
        Arc::clone(&status_at_start),
        video_events,
        Arc::clone(&stop_at_start),
    ) {
        stop_with_reason(
            &events,
            &session_id,
            serial,
            &status_at_start,
            error.clone(),
        );
        return Err(error);
    }
    if let Err(error) = spawn_failure_watchdog(
        Arc::clone(&events),
        session_id.clone(),
        serial.to_string(),
        Arc::clone(&status_at_start),
        Arc::clone(&stop_at_start),
    ) {
        stop_with_reason(
            &events,
            &session_id,
            serial,
            &status_at_start,
            error.clone(),
        );
        return Err(error);
    }
    if let Err(error) = spawn_first_frame_watchdog(
        Arc::clone(&events),
        session_id.clone(),
        serial.to_string(),
        Arc::clone(&status_at_start),
        Arc::clone(&stop_at_start),
        first_frame_timeout(platform),
    ) {
        stop_with_reason(
            &events,
            &session_id,
            serial,
            &status_at_start,
            error.clone(),
        );
        return Err(error);
    }
    // TOCTOU 兜底(二轮深检): active 插入与 watchdog 拉起之间 stop() 可并发摘除
    // 会话, 返回前重查, 避免返回 ok+offer 而会话已死。
    {
        let state = manager()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !state
            .sessions
            .iter()
            .any(|active| active.session_id == session_id)
        {
            return Err("投屏会话已被停止，请重新开始".into());
        }
    }
    Ok(StartResult { snapshot, offer })
}

pub(crate) fn answer(session_id: &str, sdp: &str) -> Result<(), String> {
    if sdp.is_empty() || sdp.len() > 128 * 1024 || !sdp.starts_with("v=0") {
        return Err("WebRTC answer 无效".into());
    }
    let state = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let active = find_session(&state, session_id)
        .ok_or_else(|| "手机投屏会话不存在或已经结束".to_string())?;
    active.video.set_answer(sdp.to_string())
}

// 引擎的 RemoteOffer 只有手机 ID，没有轮次。取消后先丢弃迟到的 offer，
// 不能读取 VideoTransport 中上一次协商遗留的缓存。
enum RemoteSlot {
    Idle,
    Waiting(tokio::sync::oneshot::Sender<String>),
    Offered,
    Streaming,
    Draining,
}

impl RemoteSlot {
    fn answer(&mut self, send: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        if !matches!(self, Self::Offered) {
            return Err("手机投屏未等待应答".into());
        }
        send()?;
        *self = Self::Streaming;
        Ok(())
    }

    fn accepts_input(&self) -> bool {
        matches!(self, Self::Streaming)
    }

    fn offer(&mut self, sdp: String) {
        match std::mem::replace(self, Self::Idle) {
            Self::Waiting(tx) => {
                *self = Self::Offered;
                let _ = tx.send(sdp);
            }
            Self::Draining => {}
            other => *self = other,
        }
    }

    fn release(&mut self) {
        *self = match self {
            Self::Waiting(_) | Self::Draining => Self::Draining,
            _ => Self::Idle,
        };
    }
}

fn unique_phone<T>(sessions: &mut [T]) -> Result<&mut T, String> {
    match sessions {
        [] => Err("请先在宿主启动手机投屏".into()),
        [only] => Ok(only),
        _ => Err("存在多台投屏手机，无法确定目标，请仅保留一台".into()),
    }
}

// 不可克隆，唯一持有者是发起请求的 WS。释放前不允许其他连接占用。
pub(crate) struct RemotePhone {
    id: String,
    stop: Arc<AtomicBool>,
}

impl RemotePhone {
    pub(crate) fn start() -> Result<(Self, tokio::sync::oneshot::Receiver<String>), String> {
        let mut state = lock_recover(manager());
        let active = unique_phone(&mut state.sessions)?;
        if active.stop.load(Ordering::Acquire) || !matches!(active.remote, RemoteSlot::Idle) {
            return Err("手机投屏正在停止或远程通道仍被占用".into());
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        active.video.start_remote_viewer(&active.session_id)?;
        active.remote = RemoteSlot::Waiting(tx);
        Ok((Self {
            id: active.session_id.clone(),
            stop: Arc::clone(&active.stop),
        }, rx))
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn bound<'a>(&self, state: &'a mut PhoneMirrorManager) -> Option<&'a mut ActiveSession> {
        state.sessions.iter_mut().find(|s| {
            s.session_id == self.id && Arc::ptr_eq(&self.stop, &s.stop)
        })
    }

    pub(crate) fn answer(&self, sdp: &str) -> Result<(), String> {
        if sdp.len() > 128 * 1024 || !sdp.starts_with("v=0") {
            return Err("远程 WebRTC answer 无效".into());
        }
        let mut state = lock_recover(manager());
        let active = self.bound(&mut state)
            .filter(|_| !self.stopped())
            .ok_or("手机投屏已结束")?;
        active.remote.answer(|| active.video.set_remote_answer(&self.id, sdp.to_string()))
    }

    pub(crate) fn input(&self, value: &serde_json::Value) -> Result<(), String> {
        let event: InputEvent = serde_json::from_value(value.clone())
            .map_err(|error| format!("远程输入事件格式无效：{error}"))?;
        event.validate()?;
        let mut state = lock_recover(manager());
        let active = self.bound(&mut state)
            .filter(|s| !self.stopped() && s.remote.accepts_input())
            .ok_or("手机投屏尚未连接或已结束")?;
        dispatch_input(active, event)
    }
}

impl Drop for RemotePhone {
    fn drop(&mut self) {
        let mut state = lock_recover(manager());
        if let Some(active) = self.bound(&mut state) {
            let _ = active.video.stop_remote_viewer(&self.id);
            if matches!(active.remote, RemoteSlot::Streaming) {
                if let Some(input) = lock_recover(&active.input).as_ref() {
                    input.reset();
                }
            }
            active.remote.release();
        }
    }
}

pub(crate) fn input(session_id: &str, event: InputEvent) -> Result<(), String> {
    event.validate()?;
    let state = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let active = find_session(&state, session_id)
        .ok_or_else(|| "手机投屏会话不存在或已经结束".to_string())?;
    dispatch_input(active, event)
}

fn dispatch_input(active: &ActiveSession, event: InputEvent) -> Result<(), String> {
    let input = lock_recover(&active.input);
    let Some(input) = input.as_ref() else {
        return Err(active
            .fallback_control
            .detail
            .clone()
            .unwrap_or_else(|| "当前手机不支持电脑操控".into()));
    };
    let capabilities = input.capabilities();
    if !capabilities.available {
        return Err(capabilities
            .detail
            .unwrap_or_else(|| "当前手机操控通道尚未就绪".into()));
    }
    input.send(event)
}

/// 前端 WebRTC getStats() 解码反馈上报（累计值，仅更新反馈快照）。
pub(crate) fn telemetry(session_id: &str, report: DecodeTelemetry) -> Result<(), String> {
    let state = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let active = find_session(&state, session_id)
        .ok_or_else(|| "手机投屏会话不存在或已经结束".to_string())?;
    active.decode_feedback.update(report);
    Ok(())
}

/// 投屏会话摘要列表（远程设备页"手机"卡片数据源; 多会话全量返回）。
#[cfg(feature = "phone-mirror")]
pub(crate) fn session_summaries() -> Vec<crate::phone_mirror::model::SessionSnapshot> {
    let state = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut list: Vec<_> = state.sessions.iter().map(|active| active.snapshot()).collect();
    list.reverse(); // 最新开始的排前面
    list
}

pub(crate) fn stop(session_id: Option<&str>) -> Result<Option<SessionSnapshot>, String> {
    let _lifecycle = lifecycle()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut state = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let targets: Vec<ActiveSession> = match session_id {
        Some(id) => {
            let removed = state
                .sessions
                .iter()
                .position(|active| active.session_id == id)
                .map(|index| state.sessions.remove(index));
            match removed {
                Some(active) => vec![active],
                None => return Ok(None),
            }
        }
        None => std::mem::take(&mut state.sessions),
    };
    let snapshot = targets.first().map(ActiveSession::snapshot);
    drop(state);
    for mut active in targets {
        active.stop();
    }
    Ok(snapshot)
}

pub(crate) fn diagnostics(session_id: Option<&str>) -> Value {
    let state = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let sessions: Vec<_> = state
        .sessions
        .iter()
        .filter(|active| session_id.is_none_or(|session_id| session_id == active.session_id))
        .map(ActiveSession::snapshot)
        .collect();
    let session = sessions.first().cloned();
    json!({
        "ok": true,
        "available": true,
        "session": session,
        "sessions": sessions,
        "providers": state.providers.iter().map(|provider| provider.diagnostics()).collect::<Vec<_>>()
    })
}

pub(crate) fn shutdown() {
    SHUTTING_DOWN.store(true, Ordering::Release);
    let mut state = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for mut active in std::mem::take(&mut state.sessions) {
        active.stop();
    }
    for provider in state.providers.drain(..) {
        provider.shutdown();
    }
}

fn remember_provider(provider: &Arc<dyn MirrorProvider>) {
    let mut state = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    remember_provider_locked(&mut state, provider);
}

fn remember_provider_locked(state: &mut PhoneMirrorManager, provider: &Arc<dyn MirrorProvider>) {
    state
        .providers
        .retain(|current| current.platform() != provider.platform());
    state.providers.push(Arc::clone(provider));
}

fn first_frame_timeout(platform: &str) -> Duration {
    match platform {
        "harmony" => HARMONY_FIRST_FRAME_TIMEOUT,
        "ios" => IPHONE_FIRST_FRAME_TIMEOUT,
        "airplay" => AIRPLAY_FIRST_FRAME_TIMEOUT,
        _ => FIRST_FRAME_TIMEOUT,
    }
}

fn wait_for_offer(
    events: &Receiver<VideoEvent>,
    session_id: &str,
    timeout: Duration,
) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("等待手机投屏 WebRTC offer 超时".into());
        }
        match events.recv_timeout(remaining) {
            Ok(VideoEvent::Offer {
                session_id: offer_session,
                sdp,
            }) if offer_session == session_id => return Ok(sdp),
            Ok(VideoEvent::Error { message }) => return Err(message),
            Ok(_) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                return Err("等待手机投屏 WebRTC offer 超时".into())
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err("手机投屏 WebRTC 线程已停止".into())
            }
        }
    }
}

fn stop_with_reason(
    events: &Arc<dyn MirrorEventSink>,
    session_id: &str,
    serial: &str,
    status: &Arc<Mutex<RuntimeStatus>>,
    message: String,
) {
    let _lifecycle = lifecycle()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut state = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(active) = find_session(&state, session_id) else {
        return;
    };
    if active.stop.load(Ordering::Acquire) {
        return;
    }
    let mut runtime = lock_recover(status);
    runtime.state = "failed".into();
    runtime.error = Some(message);
    drop(runtime);
    emit_status(events, session_id, serial, status);
    let index = state
        .sessions
        .iter()
        .position(|active| active.session_id == session_id);
    let Some(mut active) = index.map(|index| state.sessions.remove(index)) else {
        return;
    };
    drop(state);
    active.stop();
}

fn spawn_media_watchdog(
    events: Arc<dyn MirrorEventSink>,
    session_id: String,
    serial: String,
    status: Arc<Mutex<RuntimeStatus>>,
    video_events: Receiver<VideoEvent>,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    std::thread::Builder::new()
        .name(format!(
            "phone-mirror-media-{}",
            session_id.chars().take(8).collect::<String>()
        ))
        .spawn(move || loop {
            match video_events.recv() {
                Ok(event) => {
                    if stop.load(Ordering::Acquire) {
                        return;
                    }
                    let message = match event {
                        VideoEvent::Disconnected => {
                            "视频连接已断开，手机采集已自动停止".to_string()
                        }
                        VideoEvent::Error { message } => message,
                        VideoEvent::RemoteOffer { session_id: id, sdp } => {
                            if id == session_id {
                                let mut state = lock_recover(manager());
                                if let Some(active) = state.sessions.iter_mut()
                                    .find(|s| Arc::ptr_eq(&s.stop, &stop))
                                {
                                    active.remote.offer(sdp);
                                }
                            }
                            continue;
                        }
                        VideoEvent::Connected | VideoEvent::Offer { .. } => continue,
                    };
                    stop_with_reason(&events, &session_id, &serial, &status, message);
                    return;
                }
                Err(_) => {
                    if !stop.load(Ordering::Acquire) {
                        stop_with_reason(
                            &events,
                            &session_id,
                            &serial,
                            &status,
                            "手机视频传输线程意外停止，请重新开始投屏".into(),
                        );
                    }
                    return;
                }
            }
        })
        .map(|_| ())
        .map_err(|error| format!("启动视频状态看门狗失败: {error}"))
}

fn spawn_first_frame_watchdog(
    events: Arc<dyn MirrorEventSink>,
    session_id: String,
    serial: String,
    status: Arc<Mutex<RuntimeStatus>>,
    stop: Arc<AtomicBool>,
    timeout: Duration,
) -> Result<(), String> {
    std::thread::Builder::new()
        .name(format!(
            "phone-mirror-first-frame-{}",
            session_id.chars().take(8).collect::<String>()
        ))
        .spawn(move || {
            let deadline = Instant::now() + timeout;
            loop {
                if stop.load(Ordering::Acquire) {
                    return;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                std::thread::sleep(remaining.min(Duration::from_millis(100)));
            }
            let missing = {
                let state = lock_recover(&status);
                state.first_frame_ms.is_none()
                    && state.state != "failed"
                    && state.state != "released"
            };
            if missing {
                stop_with_reason(
                    &events,
                    &session_id,
                    &serial,
                    &status,
                    "等待手机首帧超时，请解锁手机并确认当前页面允许采集".into(),
                );
            }
        })
        .map(|_| ())
        .map_err(|error| format!("启动首帧看门狗失败: {error}"))
}

fn spawn_failure_watchdog(
    events: Arc<dyn MirrorEventSink>,
    session_id: String,
    serial: String,
    status: Arc<Mutex<RuntimeStatus>>,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    std::thread::Builder::new()
        .name(format!(
            "phone-mirror-failure-{}",
            session_id.chars().take(8).collect::<String>()
        ))
        .spawn(move || loop {
            if stop.load(Ordering::Acquire) {
                return;
            }
            let failure = {
                let state = lock_recover(&status);
                (state.state == "failed").then(|| {
                    state
                        .error
                        .clone()
                        .unwrap_or_else(|| "手机画面采集已失败".into())
                })
            };
            if let Some(message) = failure {
                stop_with_reason(&events, &session_id, &serial, &status, message);
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        })
        .map(|_| ())
        .map_err(|error| format!("启动采集失败看门狗失败: {error}"))
}

struct AdaptiveContext {
    status: Arc<Mutex<RuntimeStatus>>,
    control: Arc<CaptureControl>,
    decode: Arc<DecodeFeedback>,
    feedbacks: Vec<Arc<VideoFeedback>>,
    events: Arc<dyn MirrorEventSink>,
    session_id: String,
    serial: String,
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
struct AdaptiveTracker {
    previous: Vec<VideoFeedbackSnapshot>,
    decode_reports: u64,
    decode_received: u64,
    decode_decoded: u64,
    decode_dropped: u64,
    decode_stall_reports: u8,
    last_bad_at: Option<Instant>,
}

struct AdaptiveController {
    gate: AdaptiveGate,
    tracker: AdaptiveTracker,
}

impl AdaptiveController {
    fn new(ctx: &AdaptiveContext, supported: bool, base: Quality) -> Self {
        Self {
            gate: AdaptiveGate::new(supported, base),
            tracker: AdaptiveTracker {
                previous: vec![VideoFeedbackSnapshot::default(); ctx.feedbacks.len()],
                ..AdaptiveTracker::default()
            },
        }
    }

    fn tick(&mut self, ctx: &AdaptiveContext, elapsed: Duration, now: Instant) {
        let frame_interval_ms = lock_recover(&ctx.status).frame_interval_ms;
        let wait_threshold_us = ADAPTIVE_QUEUE_WAIT_MIN_US
            .max(u64::from(frame_interval_ms.clamp(1, 120)) * 2_500);

        let mut flowing = false;
        let mut sent_delta = 0u64;
        let mut dropped_total = 0u64;
        let mut dropped_delta = 0u64;
        let mut errors_delta = 0u64;
        let mut local_bytes_delta = 0u64;
        let mut congested = false;
        let mut write_slow = false;

        for (index, feedback) in ctx.feedbacks.iter().enumerate() {
            let snapshot = feedback.snapshot();
            let previous = self
                .tracker
                .previous
                .get(index)
                .copied()
                .unwrap_or_default();
            let sent = snapshot.frames_sent.saturating_sub(previous.frames_sent);
            let bytes = snapshot.bytes_sent.saturating_sub(previous.bytes_sent);
            let dropped = snapshot.queue_drops.saturating_sub(previous.queue_drops);
            let errors = snapshot.write_errors.saturating_sub(previous.write_errors);
            flowing |= snapshot.flowing;
            sent_delta = sent_delta.saturating_add(sent);
            dropped_total = dropped_total.saturating_add(snapshot.queue_drops);
            dropped_delta = dropped_delta.saturating_add(dropped);
            errors_delta = errors_delta.saturating_add(errors);
            if index == 0 {
                local_bytes_delta = bytes;
            }
            // 队列等待/发送耗时仅在窗口内确实发过帧时判定，避免静态画面下
            // EWMA 残留把样本永久判坏、画质再也回不来。
            if snapshot.flowing && sent > 0 {
                if snapshot.queue_wait_us > wait_threshold_us {
                    congested = true;
                }
                if snapshot.send_time_us > ADAPTIVE_SEND_TIME_LIMIT_US {
                    write_slow = true;
                }
            }
            if let Some(slot) = self.tracker.previous.get_mut(index) {
                *slot = snapshot;
            }
        }

        let decode = ctx.decode.snapshot();
        let mut decode_bad = false;
        if decode.reports != self.tracker.decode_reports {
            let rewind = decode.received < self.tracker.decode_received
                || decode.decoded < self.tracker.decode_decoded
                || decode.dropped < self.tracker.decode_dropped;
            if rewind {
                // PeerConnection 重建后计数归零，不把回退误判成丢帧。
                self.tracker.decode_stall_reports = 0;
            } else {
                let received = decode.received - self.tracker.decode_received;
                let decoded = decode.decoded - self.tracker.decode_decoded;
                let dropped = decode.dropped - self.tracker.decode_dropped;
                if dropped >= 2 {
                    decode_bad = true;
                }
                // 连续两个上报周期"有帧到达但解码数不增"才算停滞，避免单次抖动误报。
                if received > 0 && decoded == 0 {
                    self.tracker.decode_stall_reports =
                        self.tracker.decode_stall_reports.saturating_add(1);
                    if self.tracker.decode_stall_reports >= 2 {
                        decode_bad = true;
                        self.tracker.decode_stall_reports = 0;
                    }
                } else {
                    self.tracker.decode_stall_reports = 0;
                }
            }
            self.tracker.decode_reports = decode.reports;
            self.tracker.decode_received = decode.received;
            self.tracker.decode_decoded = decode.decoded;
            self.tracker.decode_dropped = decode.dropped;
        }

        let instant_bad =
            dropped_delta > 0 || errors_delta > 0 || congested || write_slow || decode_bad;
        if instant_bad {
            self.tracker.last_bad_at = Some(now);
        }
        let latched_bad = self
            .tracker
            .last_bad_at
            .is_some_and(|at| now.saturating_duration_since(at) < ADAPTIVE_BAD_LATCH);
        let bad = instant_bad || latched_bad;
        let good = flowing && !bad && sent_delta > 0;

        let elapsed_secs = elapsed.as_secs_f64();
        let bitrate_bps = if elapsed_secs > 0.0 {
            (local_bytes_delta as f64 * 8.0 / elapsed_secs)
                .round()
                .clamp(0.0, u64::MAX as f64) as u64
        } else {
            0
        };

        let switching = lock_recover(&ctx.status).adaptive.switching;
        let next_profile = if switching {
            // 重启采集期间没有有效帧，重置连续计数以免把切换空窗算进坏/好样本。
            self.gate.reset_streak();
            None
        } else {
            self.gate.observe(flowing && bad, good, now)
        };
        let request_keyframe = !switching
            && next_profile.is_none()
            && flowing
            && bad
            && self.gate.allow_keyframe_request(now);

        {
            let mut state = lock_recover(&ctx.status);
            state.bitrate_bps = bitrate_bps;
            state.dropped_frames = dropped_total;
            if let Some(profile) = next_profile {
                // 同一把状态锁内先下发采集目标，再更新展示并进入切换态，
                // 保证前端看到的档位就是采集线程即将准备的新档位。
                ctx.control.set_target_level(profile.level);
                state.adaptive.apply_profile(profile);
                state.adaptive.switching = true;
            }
            state.adaptive.transitions = self.gate.transitions();
            state
                .adaptive
                .refresh_state(self.gate.recovering(), self.gate.reason());
        }
        if request_keyframe {
            ctx.control.request_keyframe();
        }
        emit_status(&ctx.events, &ctx.session_id, &ctx.serial, &ctx.status);
    }
}

fn spawn_adaptive_controller(
    ctx: AdaptiveContext,
    supported: bool,
    base: Quality,
    session_id: &str,
) -> Result<JoinHandle<()>, String> {
    let thread_name = format!(
        "phone-mirror-adaptive-{}",
        session_id.chars().take(8).collect::<String>()
    );
    std::thread::Builder::new()
        .name(thread_name)
        .spawn(move || {
            let mut controller = AdaptiveController::new(&ctx, supported, base);
            let mut last_tick = Instant::now();
            wait_adaptive_interval(&ctx.stop, ADAPTIVE_SAMPLE_INTERVAL);
            while !ctx.stop.load(Ordering::Acquire) {
                let now = Instant::now();
                let elapsed = now.saturating_duration_since(last_tick);
                last_tick = now;
                controller.tick(&ctx, elapsed, now);
                wait_adaptive_interval(&ctx.stop, ADAPTIVE_SAMPLE_INTERVAL);
            }
        })
        .map_err(|error| format!("启动自适应控制器失败: {error}"))
}

fn wait_adaptive_interval(stop: &AtomicBool, interval: Duration) {
    let deadline = Instant::now() + interval;
    while !stop.load(Ordering::Acquire) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        std::thread::sleep(remaining.min(ADAPTIVE_POLL_INTERVAL));
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::{ADAPTIVE_BAD_SAMPLE_LIMIT, ADAPTIVE_GOOD_SAMPLE_LIMIT};
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn remote_phone_requires_unique_target() {
        assert!(unique_phone::<String>(&mut []).is_err());
        assert_eq!(*unique_phone(&mut ["phone-a"]).unwrap(), "phone-a");
        assert!(unique_phone(&mut ["phone-a", "phone-b"]).unwrap_err().contains("多台"));
    }

    #[test]
    fn remote_phone_input_requires_successful_answer_and_stops_on_release() {
        let (tx, _rx) = tokio::sync::oneshot::channel();
        let mut slot = RemoteSlot::Waiting(tx);
        assert!(slot.answer(|| panic!("premature answer")).is_err());
        slot.offer("offer".into());
        assert!(slot.answer(|| Err("send failed".into())).is_err());
        assert!(!slot.accepts_input());
        slot.answer(|| Ok(())).unwrap();
        assert!(slot.accepts_input());
        assert!(slot.answer(|| panic!("duplicate answer")).is_err());
        slot.release();
        assert!(!slot.accepts_input());
        assert!(matches!(slot, RemoteSlot::Idle));
    }

    #[test]
    fn remote_phone_discards_cancelled_offer_before_restart() {
        let (tx, mut cancelled) = tokio::sync::oneshot::channel();
        let mut slot = RemoteSlot::Waiting(tx);
        slot.release();
        assert!(matches!(slot, RemoteSlot::Draining));
        assert!(cancelled.try_recv().is_err());
        slot.offer("late".into());
        assert!(matches!(slot, RemoteSlot::Idle));
        let (tx, mut next) = tokio::sync::oneshot::channel();
        slot = RemoteSlot::Waiting(tx);
        slot.offer("fresh".into());
        assert_eq!(next.try_recv().unwrap(), "fresh");
        assert!(matches!(slot, RemoteSlot::Offered));
        slot.release();
        assert!(matches!(slot, RemoteSlot::Idle));
    }

    struct TestSink(Mutex<Vec<Value>>);

    impl TestSink {
        fn new() -> Arc<Self> {
            Arc::new(Self(Mutex::new(Vec::new())))
        }

        fn last(&self) -> Value {
            self.0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .last()
                .cloned()
                .expect("status emitted")
        }
    }

    impl MirrorEventSink for TestSink {
        fn emit_status(&self, payload: Value) {
            self.0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(payload);
        }
    }

    struct ControllerHarness {
        ctx: AdaptiveContext,
        control: Arc<CaptureControl>,
        feedback: Arc<VideoFeedback>,
        status: Arc<Mutex<RuntimeStatus>>,
        decode: Arc<DecodeFeedback>,
        events: Arc<TestSink>,
        controller: AdaptiveController,
    }

    impl ControllerHarness {
        fn new(supported: bool, base: Quality) -> Self {
            let status = Arc::new(Mutex::new(RuntimeStatus::new(supported, base)));
            let control = Arc::new(CaptureControl::new(base));
            let decode = Arc::new(DecodeFeedback::default());
            let feedback = Arc::new(VideoFeedback::default());
            let events = TestSink::new();
            let ctx = AdaptiveContext {
                status: Arc::clone(&status),
                control: Arc::clone(&control),
                decode: Arc::clone(&decode),
                feedbacks: vec![Arc::clone(&feedback)],
                events: Arc::clone(&events) as Arc<dyn MirrorEventSink>,
                session_id: "test-session".into(),
                serial: "test-serial".into(),
                stop: Arc::new(AtomicBool::new(false)),
            };
            let controller = AdaptiveController::new(&ctx, supported, base);
            Self {
                ctx,
                control,
                feedback,
                status,
                decode,
                events,
                controller,
            }
        }

        fn send_frame(&self, bytes: usize) {
            self.feedback.set_flowing(true);
            self.feedback.record_sent(bytes);
            lock_recover(&self.status).frame_interval_ms = 33;
        }

        fn tick(&mut self, now: Instant) {
            self.controller
                .tick(&self.ctx, Duration::from_millis(500), now);
        }
    }

    #[test]
    fn adaptive_controller_degrades_on_queue_drops_and_recovers() {
        let mut harness = ControllerHarness::new(true, Quality::Sharp);
        let mut now = Instant::now();
        harness.send_frame(100_000);
        harness.tick(now);
        {
            let state = lock_recover(&harness.status);
            assert_eq!(state.adaptive.state, "steady");
            assert_eq!(state.adaptive.level, 0);
            assert_eq!(state.bitrate_bps, 1_600_000);
            assert_eq!(state.adaptive.transitions, 0);
        }

        for step in 0..ADAPTIVE_BAD_SAMPLE_LIMIT {
            now += Duration::from_millis(500);
            harness.send_frame(100_000);
            harness.feedback.record_queue_drop();
            harness.tick(now);
            if step + 1 < ADAPTIVE_BAD_SAMPLE_LIMIT {
                let state = lock_recover(&harness.status);
                assert_eq!(state.adaptive.level, 0);
                assert!(!state.adaptive.switching);
                assert_eq!(state.adaptive.transitions, 0);
            }
        }
        {
            let state = lock_recover(&harness.status);
            assert_eq!(state.adaptive.level, 1);
            assert_eq!(state.adaptive.step, "frame-rate");
            assert_eq!(state.adaptive.state, "degraded");
            assert!(state.adaptive.switching);
            assert_eq!(state.adaptive.transitions, 1);
            assert_eq!(state.adaptive.target_fps, 30);
            assert_eq!(state.dropped_frames, 4);
            assert!(state.adaptive.reason.is_some());
        }
        assert_eq!(harness.control.target_level(), 1);
        assert_eq!(harness.events.last()["adaptive"]["level"], 1);
        assert_eq!(harness.events.last()["adaptive"]["switching"], true);
        // 模拟采集线程完成重启并投递首帧后清除 switching
        lock_recover(&harness.status).adaptive.switching = false;

        // 冷却 4s 之后，连续 12 个好样本回升一档
        now += Duration::from_secs(5);
        for step in 0..ADAPTIVE_GOOD_SAMPLE_LIMIT {
            harness.send_frame(100_000);
            harness.tick(now);
            now += Duration::from_millis(500);
            if step + 1 < ADAPTIVE_GOOD_SAMPLE_LIMIT {
                assert_eq!(lock_recover(&harness.status).adaptive.level, 1);
            }
        }
        let state = lock_recover(&harness.status);
        assert_eq!(state.adaptive.level, 0);
        assert_eq!(state.adaptive.state, "steady");
        assert_eq!(state.adaptive.step, "base");
        assert!(state.adaptive.switching);
        assert_eq!(state.adaptive.transitions, 2);
        assert_eq!(state.adaptive.reason, None);
        assert_eq!(harness.control.target_level(), 0);
        drop(state);

        // 采集线程按新目标重启并投递首帧后清除 switching，稳态恢复
        lock_recover(&harness.status).adaptive.switching = false;
        now += Duration::from_millis(500);
        harness.send_frame(100_000);
        harness.tick(now);
        let settled = lock_recover(&harness.status);
        assert_eq!(settled.adaptive.level, 0);
        assert_eq!(settled.adaptive.state, "steady");
        assert!(!settled.adaptive.switching);
        assert_eq!(settled.adaptive.transitions, 2);
    }

    #[test]
    fn adaptive_controller_latches_sparse_decode_drops() {
        let mut harness = ControllerHarness::new(true, Quality::Balanced);
        let mut now = Instant::now();
        harness.feedback.set_flowing(true);
        let (mut received, mut decoded, mut dropped) = (0u64, 0u64, 0u64);
        for step in 0..ADAPTIVE_BAD_SAMPLE_LIMIT {
            now += Duration::from_millis(500);
            harness.feedback.record_sent(50_000);
            if step % 2 == 0 {
                received += 30;
                decoded += 28;
                dropped += 2;
                harness.decode.update(DecodeTelemetry {
                    frames_received: received,
                    frames_decoded: decoded,
                    frames_dropped: dropped,
                    bytes_received: received * 50_000,
                });
            }
            harness.tick(now);
        }
        let state = lock_recover(&harness.status);
        assert_eq!(state.adaptive.level, 4);
        assert_eq!(state.adaptive.step, "frame-rate");
        assert_eq!(state.adaptive.state, "degraded");
        assert_eq!(state.adaptive.transitions, 1);
        assert_eq!(harness.control.target_level(), 4);
    }

    #[test]
    fn adaptive_controller_fixed_quality_still_requests_keyframes() {
        let mut harness = ControllerHarness::new(false, Quality::Balanced);
        let mut now = Instant::now();
        harness.feedback.set_flowing(true);
        harness.feedback.record_sent(50_000);
        harness.feedback.record_queue_drop();
        harness.tick(now);
        assert!(harness.control.take_keyframe_request());
        {
            let state = lock_recover(&harness.status);
            assert_eq!(state.adaptive.level, 3);
            assert_eq!(state.adaptive.state, "unsupported");
            assert!(!state.adaptive.supported);
        }

        // 1.2s 内不重复请求关键帧
        now += Duration::from_millis(500);
        harness.feedback.record_sent(50_000);
        harness.tick(now);
        assert!(!harness.control.take_keyframe_request());
        now += Duration::from_millis(800);
        harness.feedback.record_sent(50_000);
        harness.tick(now);
        assert!(harness.control.take_keyframe_request());
        assert_eq!(lock_recover(&harness.status).adaptive.level, 3);
        assert_eq!(
            harness.events.last()["adaptive"]["state"],
            "unsupported"
        );
    }

    #[test]
    fn adaptive_controller_detects_decoder_stall() {
        let mut harness = ControllerHarness::new(false, Quality::Sharp);
        let mut now = Instant::now();
        harness.feedback.set_flowing(true);
        harness.feedback.record_sent(50_000);
        harness.decode.update(DecodeTelemetry {
            frames_received: 30,
            frames_decoded: 30,
            frames_dropped: 0,
            bytes_received: 300_000,
        });
        harness.tick(now);
        assert!(!harness.control.take_keyframe_request());

        // 第一次"有到达但解码不增"只记停滞，不立刻判坏
        now += Duration::from_secs(1);
        harness.feedback.record_sent(50_000);
        harness.decode.update(DecodeTelemetry {
            frames_received: 60,
            frames_decoded: 30,
            frames_dropped: 0,
            bytes_received: 600_000,
        });
        harness.tick(now);
        assert!(!harness.control.take_keyframe_request());

        // 连续第二次停滞判坏并请求关键帧
        now += Duration::from_secs(1);
        harness.feedback.record_sent(50_000);
        harness.decode.update(DecodeTelemetry {
            frames_received: 90,
            frames_decoded: 30,
            frames_dropped: 0,
            bytes_received: 900_000,
        });
        harness.tick(now);
        assert!(harness.control.take_keyframe_request());
        assert_eq!(lock_recover(&harness.status).adaptive.level, 0);
    }

    #[test]
    fn concurrent_device_operations_serialize_instead_of_failing() {
        let first = operation();
        let (sender, receiver) = std::sync::mpsc::channel();
        let started = Instant::now();
        let waiter = std::thread::spawn(move || {
            let _second = operation();
            sender
                .send(started.elapsed())
                .expect("send serialized operation result");
        });
        std::thread::sleep(Duration::from_millis(80));
        assert!(receiver.try_recv().is_err());
        drop(first);
        let waited = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("second operation proceeds after first finishes");
        assert!(waited >= Duration::from_millis(60));
        waiter.join().expect("waiter thread");
    }

    #[test]
    fn poisoned_operation_lock_recovers_instead_of_wedging() {
        static TEST_LOCK: Mutex<()> = Mutex::new(());
        let poisoned = std::panic::catch_unwind(|| {
            let _guard = lock_operation(&TEST_LOCK);
            panic!("poison operation lock");
        });
        assert!(poisoned.is_err());
        let guard = lock_operation(&TEST_LOCK);
        drop(guard);
        let guard = lock_operation(&TEST_LOCK);
        drop(guard);
    }

    #[test]
    fn iphone_permission_prompt_gets_a_longer_first_frame_window() {
        assert_eq!(first_frame_timeout("ios"), IPHONE_FIRST_FRAME_TIMEOUT);
        assert_eq!(first_frame_timeout("android"), FIRST_FRAME_TIMEOUT);
        assert_eq!(first_frame_timeout("harmony"), HARMONY_FIRST_FRAME_TIMEOUT);
        assert_eq!(first_frame_timeout("airplay"), AIRPLAY_FIRST_FRAME_TIMEOUT);
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires a connected Harmony device in CCFLASH_HARMONY_SERIAL"]
    fn live_harmony_start_returns_offer_and_reaches_streaming() {
        struct Sink(std::sync::mpsc::Sender<Value>);
        impl MirrorEventSink for Sink {
            fn emit_status(&self, status: Value) {
                let _ = self.0.send(status);
            }
        }

        let serial =
            std::env::var("CCFLASH_HARMONY_SERIAL").expect("CCFLASH_HARMONY_SERIAL is required");
        let quality = std::env::var("CCFLASH_HARMONY_QUALITY")
            .ok()
            .map(|quality| Quality::parse(&quality).expect("valid Harmony test quality"))
            .unwrap_or(Quality::Balanced);
        let root =
            std::env::temp_dir().join(format!("ccflash-harmony-live-start-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("test data directory");
        let (tx, rx) = std::sync::mpsc::channel();
        let started = Instant::now();
        let result = start(&root, "harmony", Arc::new(Sink(tx)), &serial, quality)
            .expect("start Harmony mirror");
        let startup_time = started.elapsed();
        let deadline = Instant::now() + HARMONY_FIRST_FRAME_TIMEOUT + Duration::from_secs(5);
        let outcome = loop {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(status) if status["state"] == "streaming" => break Ok(status),
                Ok(status) if status["state"] == "failed" => break Err(status["error"].to_string()),
                Ok(_) => continue,
                Err(error) => break Err(error.to_string()),
            }
        };
        stop(Some(&result.snapshot.session_id)).expect("stop Harmony mirror");
        let _ = std::fs::remove_dir_all(root);
        assert!(!result.offer.is_empty());
        assert!(startup_time < Duration::from_secs(12), "Harmony start blocked for {startup_time:?}");
        let status = outcome.expect("receive Harmony video");
        eprintln!("Harmony {} first frame: {} ms", quality.key(), status["firstFrameMs"]);
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    #[ignore = "opens a real AirPlay receiver and Bonjour advertisement"]
    fn live_airplay_receiver_starts_without_an_iphone_attached() {
        struct Sink;
        impl MirrorEventSink for Sink {
            fn emit_status(&self, _: Value) {}
        }

        let root =
            std::env::temp_dir().join(format!("ccflash-airplay-live-start-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("test data directory");
        let result = start(
            &root,
            "airplay",
            Arc::new(Sink),
            "receiver",
            Quality::Balanced,
        )
        .expect("start AirPlay receiver");
        assert!(result.snapshot.device_name.starts_with("CC Flash - "));
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let session = diagnostics(Some(&result.snapshot.session_id));
            match session["session"]["state"].as_str().unwrap_or_default() {
                "capturing" => {
                    std::thread::sleep(Duration::from_secs(10));
                    let settled = diagnostics(Some(&result.snapshot.session_id));
                    assert_eq!(settled["session"]["state"], "capturing", "{settled:?}");
                    break;
                }
                "failed" => panic!("AirPlay receiver failed: {session:?}"),
                _ => {}
            }
            assert!(
                Instant::now() < deadline,
                "AirPlay receiver did not enter capturing state"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        stop(Some(&result.snapshot.session_id)).expect("stop AirPlay receiver");
        let _ = std::fs::remove_dir_all(root);
    }
}
