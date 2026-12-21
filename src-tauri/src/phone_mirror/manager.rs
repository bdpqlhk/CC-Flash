use super::events::{emit_status, MirrorEventSink};
use super::input::{ControlCapabilities, InputEvent, InputHandle};
use super::model::{
    validate_serial, MirrorDevice, MirrorInventory, ProviderStatus, Quality, RuntimeStatus,
    SessionSnapshot,
};
use super::process::{lock_recover, terminate_child};
use super::provider::{provider_for_platform, CaptureRuntime, MirrorProvider, StopMode};
use crate::media::webrtc_video::{spawn as spawn_video, VideoEvent, VideoTransport};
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

struct ActiveSession {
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
    input: Option<InputHandle>,
    control: ControlCapabilities,
    capture_stop: Option<TcpStream>,
    #[cfg(feature = "share-webrtc")]
    remote: Option<Mutex<crate::media::webrtc_video::VideoTransport>>,
}

impl ActiveSession {
    fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(input) = &self.input {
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
    }

    fn snapshot(&self) -> SessionSnapshot {
        let status = self
            .status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let control = self
            .input
            .as_ref()
            .map(InputHandle::capabilities)
            .unwrap_or_else(|| self.control.clone());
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
    let status = Arc::new(Mutex::new(RuntimeStatus::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let mut video = spawn_video("CC Flash Phone".into())?;
    video.start(&session_id)?;
    let video_events = video.take_events()?;
    let offer = wait_for_offer(&video_events, &session_id, Duration::from_secs(8))?;
    // 局域网 viewer 通道（share-webrtc）：上电即建，offer 待控制端请求
    #[cfg(feature = "share-webrtc")]
    let remote_video = {
        let transport = crate::media::webrtc_video::spawn("CC Flash Phone Remote".into())?;
        Some(transport)
    };
    #[cfg(not(feature = "share-webrtc"))]
    let remote_video: Option<crate::media::webrtc_video::VideoTransport> = None;
    #[cfg(feature = "share-webrtc")]
    let writer = match remote_video.as_ref().and_then(|remote| remote.first_tx()) {
        Some(remote_tx) => video.merged_writer_with(&[remote_tx]),
        None => video.writer(),
    };
    #[cfg(not(feature = "share-webrtc"))]
    let writer = video.writer();
    let prepared = match provider.prepare(
        serial,
        quality,
        CaptureRuntime {
            writer,
            status: Arc::clone(&status),
            stop: Arc::clone(&stop),
            events: Arc::clone(&events),
            session_id: session_id.clone(),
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
    let control = prepared.control;
    let capture_stop = prepared.capture_stop;
    let status_at_start = Arc::clone(&status);
    let stop_at_start = Arc::clone(&stop);
    let mut active = ActiveSession {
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
        control,
        capture_stop,
        remote: remote_video.map(|transport| Mutex::new(transport)),
    };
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

/// 局域网 viewer：生成手机投屏 WebRTC offer，供控制端取用。
#[cfg(feature = "share-webrtc")]
pub(crate) fn remote_offer(session_id: &str) -> Result<String, String> {
    let offer = {
        let state = manager()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let active = find_session(&state, session_id)
            .ok_or_else(|| "手机投屏会话不存在或已经结束".to_string())?;
        let remote = active
            .remote
            .as_ref()
            .ok_or_else(|| "当前构建不含远程投屏通道".to_string())?;
        let mut remote_guard = remote
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let events = remote_guard
            .take_events()
            .map_err(|_| "远程投屏事件通道已被占用".to_string())?;
        remote_guard.start(&format!("{session_id}-remote"))?;
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            match events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(VideoEvent::Offer { sdp, .. }) => return Ok(sdp),
                Ok(_) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    return Err("等待远程投屏 WebRTC offer 超时".into());
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("远程投屏通道已断开".into());
                }
            }
        }
        Err::<String, _>("等待远程投屏 WebRTC offer 超时".into())
    };
    offer
}

/// 远程 viewer：接受 answer，完成 WebRTC 协商。
#[cfg(feature = "share-webrtc")]
pub(crate) fn remote_answer(session_id: &str, sdp: &str) -> Result<(), String> {
    if sdp.is_empty() || sdp.len() > 128 * 1024 || !sdp.starts_with("v=0") {
        return Err("远程 WebRTC answer 无效".into());
    }
    let state = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let active = find_session(&state, session_id)
        .ok_or_else(|| "手机投屏会话不存在或已经结束".to_string())?;
    let remote = active
        .remote
        .as_ref()
        .ok_or_else(|| "当前构建不含远程投屏通道".to_string())?;
    let result = remote
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .set_answer(sdp.to_string());
    result
}

/// 远程 viewer：输入透传（与本地输入同一 InputHandle 分派：安卓 scrcpy / 鸿蒙 hosscrcpy）。
pub(crate) fn remote_input(session_id: &str, event: InputEvent) -> Result<(), String> {
    event.validate()?;
    let state = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let active = find_session(&state, session_id)
        .ok_or_else(|| "手机投屏会话不存在或已经结束".to_string())?;
    let input = active
        .input
        .as_ref()
        .ok_or_else(|| "当前会话不支持操控".to_string())?;
    input.send(event)
}

/// 远程 viewer：JSON 形式输入（share viewer-frame 帧调用）。
#[cfg(feature = "share-webrtc")]
pub(crate) fn remote_input_json(session_id: &str, value: &serde_json::Value) -> Result<(), String> {
    let event: InputEvent = serde_json::from_value(value.clone())
        .map_err(|error| format!("远程输入事件格式无效：{error}"))?;
    remote_input(session_id, event)
}

/// 远程 viewer：停用远程通道。
#[cfg(feature = "share-webrtc")]
pub(crate) fn remote_stop(session_id: &str) {
    let mut state = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(active) = state.sessions.iter_mut().find(|a| a.session_id == session_id) {
        active.remote = None;
    }
}

pub(crate) fn input(session_id: &str, event: InputEvent) -> Result<(), String> {
    event.validate()?;
    let state = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let active = find_session(&state, session_id)
        .ok_or_else(|| "手机投屏会话不存在或已经结束".to_string())?;
    let input = active.input.as_ref().ok_or_else(|| {
        active
            .control
            .detail
            .clone()
            .unwrap_or_else(|| "当前手机不支持电脑操控".into())
    })?;
    let capabilities = input.capabilities();
    if !capabilities.available {
        return Err(capabilities
            .detail
            .unwrap_or_else(|| "当前手机操控通道尚未就绪".into()));
    }
    input.send(event)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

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
