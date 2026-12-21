#[cfg(feature = "share-webrtc")]
use super::input_gate::{parse_input_message, InputAdmission, InputGate};
use super::media_pipeline::MediaPipeline;
use super::model::{
    MediaQuality, ShareSource, ShareState, WorkerCapabilityState, SHARE_PROTOCOL_VERSION,
};
use super::platform::default_adapter;
use super::supervisor;
#[cfg(feature = "share-webrtc")]
use super::webrtc_transport::{spawn as spawn_webrtc, TransportEvent, WebRtcHandle};
use super::worker_protocol::{
    encode_line, parse_worker_command, parse_worker_event, WorkerCommand, WorkerEvent,
    MAX_WORKER_LINE, WORKER_HEARTBEAT_INTERVAL, WORKER_HEARTBEAT_MISS_LIMIT,
};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const SIGNAL_QUEUE: usize = 64;
const WORKER_STOP_GRACE: Duration = Duration::from_millis(500);
const WATCHDOG_TICK: Duration = Duration::from_millis(250);

struct WorkerHandle {
    session_id: String,
    tx: Sender<WorkerCommand>,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Child>>,
    threads: Vec<JoinHandle<()>>,
    last_epoch: u64,
    last_state: ShareState,
    /// 已应用的最大快照 revision(遍2 中-2 单调门): 事件桥与 1s 轮询双驱动,
    /// 乱序的旧快照不得覆盖新态。同值允许重应用(轮询线程靠它做 webrtc 重试)。
    last_applied_revision: u64,
    capture_started: bool,
    webrtc_started: bool,
    webrtc_retry_at: Instant,
    webrtc_retry_attempts: u8,
    source: String,
    source_label: String,
    source_target: Option<String>,
}

enum WorkerSignal {
    Event(WorkerEvent),
    Eof,
    ParseError(&'static str),
}

pub(crate) fn start_for_session(
    session_id: &str,
    source: ShareSource,
    source_label: &str,
    source_target: Option<&str>,
    quality: MediaQuality,
) -> Result<u32, String> {
    // Unit tests must not spawn copies of the test binary.
    if cfg!(test) {
        return Ok(0);
    }
    ensure_bridge()?;

    let previous = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(previous) = previous {
        stop_handle(previous);
    }

    let exe = std::env::current_exe().map_err(|e| format!("无法定位当前可执行文件: {e}"))?;
    let mut child = Command::new(exe)
        .arg("--share-host")
        .env("CCFLASH_SHARE_HOST", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("启动共享 worker 失败: {e}"))?;
    let pid = child.id();
    let stdin = match child.stdin.take() {
        Some(stdin) => stdin,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Err("worker stdin 不可用".into());
        }
    };
    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Err("worker stdout 不可用".into());
        }
    };
    let stderr = match child.stderr.take() {
        Some(stderr) => stderr,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Err("worker stderr 不可用".into());
        }
    };
    let child = Arc::new(Mutex::new(child));
    let stop = Arc::new(AtomicBool::new(false));
    let (command_tx, command_rx) = mpsc::channel::<WorkerCommand>();
    let (signal_tx, signal_rx) = mpsc::sync_channel::<WorkerSignal>(SIGNAL_QUEUE);

    let writer_result = {
        let stop = stop.clone();
        thread::Builder::new()
            .name(format!("share-worker-stdin-{pid}"))
            .spawn(move || command_writer(stdin, command_rx, stop))
    };
    let writer = match writer_result {
        Ok(thread) => thread,
        Err(error) => {
            kill_child(&child);
            return Err(format!("创建 worker 写线程失败: {error}"));
        }
    };
    let reader_result = {
        let stop = stop.clone();
        thread::Builder::new()
            .name(format!("share-worker-stdout-{pid}"))
            .spawn(move || event_reader(stdout, signal_tx, stop))
    };
    let reader = match reader_result {
        Ok(thread) => thread,
        Err(error) => {
            stop.store(true, Ordering::SeqCst);
            drop(command_tx);
            kill_child(&child);
            let _ = writer.join();
            return Err(format!("创建 worker 读线程失败: {error}"));
        }
    };
    let stderr_reader = match thread::Builder::new()
        .name(format!("share-worker-stderr-{pid}"))
        .spawn(move || stderr_reader(stderr, pid))
    {
        Ok(thread) => thread,
        Err(error) => {
            stop.store(true, Ordering::SeqCst);
            drop(command_tx);
            kill_child(&child);
            let _ = writer.join();
            let _ = reader.join();
            return Err(format!("创建 worker 日志线程失败: {error}"));
        }
    };
    let watchdog_result = {
        let child = child.clone();
        let stop = stop.clone();
        let session_id = session_id.to_string();
        thread::Builder::new()
            .name(format!("share-worker-watchdog-{pid}"))
            .spawn(move || watchdog_loop(session_id, child, stop, signal_rx))
    };
    let watchdog = match watchdog_result {
        Ok(thread) => thread,
        Err(error) => {
            stop.store(true, Ordering::SeqCst);
            drop(command_tx);
            kill_child(&child);
            let _ = writer.join();
            let _ = reader.join();
            let _ = stderr_reader.join();
            return Err(format!("创建 worker 看门狗失败: {error}"));
        }
    };

    let handle = WorkerHandle {
        session_id: session_id.to_string(),
        tx: command_tx,
        stop,
        child,
        threads: vec![writer, reader, stderr_reader, watchdog],
        last_epoch: 0,
        last_state: ShareState::WaitingApproval,
        last_applied_revision: 0,
        capture_started: false,
        webrtc_started: false,
        webrtc_retry_at: Instant::now(),
        webrtc_retry_attempts: 0,
        source: source_name(source).to_string(),
        source_label: source_label.to_string(),
        source_target: source_target.map(ToOwned::to_owned),
    };
    let start_command = WorkerCommand::PrepareSession {
        v: SHARE_PROTOCOL_VERSION,
        session_id: session_id.to_string(),
        source: source_name(source).to_string(),
        source_label: source_label.to_string(),
        quality,
    };
    if handle.tx.send(start_command).is_err() {
        stop_handle(handle);
        return Err("worker 启动后命令通道立即关闭".into());
    }
    *manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handle);
    Ok(pid)
}

pub(crate) fn stop_all() {
    let handle = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(handle) = handle {
        stop_handle(handle);
    }
}

pub(crate) fn run_share_host_worker() -> Result<(), String> {
    if !cfg!(desktop) {
        return Err("共享 worker 仅在桌面平台运行".into());
    }
    let (command_tx, command_rx) = mpsc::channel::<WorkerCommand>();
    thread::Builder::new()
        .name("share-host-stdin".into())
        .spawn(move || worker_stdin_reader(command_tx))
        .map_err(|e| format!("worker stdin 读线程启动失败: {e}"))?;

    let stdout = std::io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    let mut session_id: Option<String> = None;
    let mut current_epoch = 0u64;
    let mut heartbeat_seq = 0u64;
    let mut next_heartbeat = Instant::now() + WORKER_HEARTBEAT_INTERVAL;
    let mut adapter = default_adapter();
    let mut media = MediaPipeline::new(MediaQuality::saver());
    #[cfg(feature = "share-webrtc")]
    let mut webrtc: Option<WebRtcHandle> = None;
    #[cfg(feature = "share-webrtc")]
    let mut input_gate = InputGate::new();
    #[cfg(feature = "share-webrtc")]
    let power = rightkit_power::Power::spawn(|| {});
    #[cfg(feature = "share-webrtc")]
    let mut platform_pause: Option<String> = None;
    let mut webrtc_connected = false;
    #[cfg(feature = "share-webrtc")]
    let mut input_enabled = false;
    let mut capture_started = false;
    let mut source_revision = String::new();
    let mut source_serial = 0u64;
    let mut source_width = 0u32;
    let mut source_height = 0u32;

    // 主循环里任何 stdout 写失败(或提前 return)都不能直接冒泡退出: 宿主已关闭
    // 管道/异常结束时跳过清理会让被控机"卡键"、WebRTC 悬挂。统一走与 Stop 分支
    // 同款清理(停采集 + 释放按键 + 停 webrtc)后再退出(遍3高优先缓办)。
    macro_rules! exit_worker {
        ($result:expr) => {{
            let _ = adapter.stop_capture();
            let _ = adapter.release_all("host-pipe-closed");
            #[cfg(feature = "share-webrtc")]
            {
                input_gate.deactivate("host-pipe-closed");
                if let Some(handle) = webrtc.take() {
                    handle.stop();
                }
            }
            let _ = out.flush();
            return $result;
        }};
    }
    macro_rules! send_or_exit {
        ($result:expr) => {
            if $result.is_err() {
                exit_worker!(Ok(()));
            }
        };
    }

    loop {
        let now = Instant::now();
        let idle_tick = if capture_started {
            Duration::from_millis(16)
        } else {
            Duration::from_millis(250)
        };
        let timeout = next_heartbeat.saturating_duration_since(now).min(idle_tick);
        match command_rx.recv_timeout(timeout) {
            Ok(WorkerCommand::PrepareSession {
                v,
                session_id: wanted,
                source,
                source_label,
                quality,
            }) => {
                if v != SHARE_PROTOCOL_VERSION {
                    exit_worker!(Err("worker 收到不支持的协议版本".into()));
                }
                let _ = adapter.stop_capture();
                #[cfg(feature = "share-webrtc")]
                {
                    if let Some(handle) = webrtc.take() {
                        handle.stop();
                    }
                }
                media.reset_session(quality);
                capture_started = false;
                source_revision.clear();
                source_serial = 0;
                source_width = 0;
                source_height = 0;
                webrtc_connected = false;
                #[cfg(feature = "share-webrtc")]
                {
                    input_enabled = false;
                }
                #[cfg(feature = "share-webrtc")]
                input_gate.deactivate("session-reset");
                session_id = Some(wanted.clone());
                let _ = (source, source_label);
                let capabilities = media.enrich_capabilities(adapter.probe(), webrtc_connected);
                send_or_exit!(send_capabilities(&mut out, &wanted, capabilities));
                send_or_exit!(send_heartbeat(
                    &mut out,
                    &wanted,
                    &mut heartbeat_seq,
                    "prepared"
                ));
                next_heartbeat = Instant::now() + WORKER_HEARTBEAT_INTERVAL;
            }
            Ok(WorkerCommand::SetQuality {
                v,
                session_id: wanted,
                quality,
            }) => {
                if v != SHARE_PROTOCOL_VERSION {
                    exit_worker!(Err("worker 收到不支持的协议版本".into()));
                }
                if session_id.as_deref() == Some(wanted.as_str()) && media.set_quality(quality) {
                    send_or_exit!(send_heartbeat(
                        &mut out,
                        &wanted,
                        &mut heartbeat_seq,
                        "quality-changed"
                    ));
                }
            }
            Ok(WorkerCommand::StartCapture {
                session_id: wanted,
                source,
                source_label,
                source_target,
                ..
            }) => {
                if session_id.as_deref() == Some(wanted.as_str()) {
                    match adapter.start_capture(&source, &source_label, source_target.as_deref()) {
                        Ok(()) => {
                            capture_started = true;
                            source_revision.clear();
                            source_serial = 0;
                            source_width = 0;
                            source_height = 0;
                            send_or_exit!(send_heartbeat(
                                &mut out,
                                &wanted,
                                &mut heartbeat_seq,
                                "capture-started"
                            ));
                        }
                        Err(_) => {
                            capture_started = false;
                            source_revision.clear();
                        }
                    }
                    send_or_exit!(send_capabilities(
                        &mut out,
                        &wanted,
                        media.enrich_capabilities(adapter.probe(), webrtc_connected),
                    ));
                }
            }
            Ok(WorkerCommand::StopCapture {
                session_id: wanted, ..
            }) => {
                if session_id.as_deref() == Some(wanted.as_str()) {
                    let _ = adapter.stop_capture();
                    capture_started = false;
                    source_revision.clear();
                    send_or_exit!(send_capabilities(
                        &mut out,
                        &wanted,
                        media.enrich_capabilities(adapter.probe(), webrtc_connected),
                    ));
                    send_or_exit!(send_heartbeat(
                        &mut out,
                        &wanted,
                        &mut heartbeat_seq,
                        "capture-stopped"
                    ));
                }
            }
            Ok(WorkerCommand::StartWebRtc {
                session_id: wanted, ..
            }) => {
                #[cfg(not(feature = "share-webrtc"))]
                let _ = wanted;
                #[cfg(feature = "share-webrtc")]
                if session_id.as_deref() == Some(wanted.as_str()) {
                    if let Some(previous) = webrtc.take() {
                        previous.stop();
                    }
                    webrtc_connected = false;
                    match spawn_webrtc() {
                        Ok(handle) => {
                            if let Err(error) = handle.start(&wanted) {
                                let _ = send_web_rtc_error(&mut out, &wanted, &error);
                            } else {
                                webrtc = Some(handle);
                            }
                        }
                        Err(error) => {
                            let _ = send_web_rtc_error(&mut out, &wanted, &error);
                        }
                    }
                    send_or_exit!(send_capabilities(
                        &mut out,
                        &wanted,
                        media.enrich_capabilities(adapter.probe(), webrtc_connected),
                    ));
                }
            }
            Ok(WorkerCommand::BrowserAnswer {
                session_id: wanted,
                sdp,
                ..
            }) => {
                #[cfg(not(feature = "share-webrtc"))]
                let _ = (wanted, sdp);
                #[cfg(feature = "share-webrtc")]
                if session_id.as_deref() == Some(wanted.as_str()) {
                    if let Some(handle) = webrtc.as_ref() {
                        if let Err(error) = handle.set_browser_answer(sdp) {
                            let _ = send_web_rtc_error(&mut out, &wanted, &error);
                        }
                    } else {
                        let _ = send_web_rtc_error(&mut out, &wanted, "WebRTC runtime 未启动");
                    }
                }
            }
            Ok(WorkerCommand::StopWebRtc {
                session_id: wanted, ..
            }) => {
                #[cfg(not(feature = "share-webrtc"))]
                let _ = wanted;
                #[cfg(feature = "share-webrtc")]
                if session_id.as_deref() == Some(wanted.as_str()) {
                    if let Some(handle) = webrtc.take() {
                        handle.stop();
                    }
                    webrtc_connected = false;
                    input_enabled = false;
                    input_gate.deactivate("webrtc-stop");
                    let _ = adapter.release_all("webrtc-stop");
                    send_or_exit!(send_capabilities(
                        &mut out,
                        &wanted,
                        media.enrich_capabilities(adapter.probe(), webrtc_connected),
                    ));
                }
            }
            Ok(WorkerCommand::EnableInput {
                session_id: wanted,
                epoch,
                ..
            }) => {
                if session_id.as_deref() == Some(wanted.as_str()) {
                    current_epoch = current_epoch.max(epoch);
                    match adapter.enable_input(epoch) {
                        Ok(()) => {
                            #[cfg(feature = "share-webrtc")]
                            {
                                input_enabled = true;
                            }
                            #[cfg(feature = "share-webrtc")]
                            input_gate.activate(
                                "authenticated-viewer",
                                epoch,
                                source_revision.clone(),
                            );
                            send_or_exit!(send_heartbeat(
                                &mut out,
                                &wanted,
                                &mut heartbeat_seq,
                                "input-active"
                            ));
                        }
                        Err(error) => {
                            #[cfg(feature = "share-webrtc")]
                            {
                                input_enabled = false;
                            }
                            send_or_exit!(send_worker_event(
                                &mut out,
                                &WorkerEvent::Fault {
                                    v: SHARE_PROTOCOL_VERSION,
                                    session_id: wanted,
                                    code: "input-unsupported".into(),
                                    message: format!("{error:?}"),
                                },
                            ));
                        }
                    }
                }
            }
            Ok(WorkerCommand::ReleaseAll {
                session_id: wanted,
                epoch,
                reason,
                ..
            }) => {
                if session_id.as_deref() == Some(wanted.as_str()) {
                    current_epoch = current_epoch.max(epoch);
                    #[cfg(feature = "share-webrtc")]
                    {
                        input_enabled = false;
                    }
                    #[cfg(feature = "share-webrtc")]
                    input_gate.deactivate(&reason);
                    let _ = adapter.release_all(&reason);
                    send_or_exit!(send_worker_event(
                        &mut out,
                        &WorkerEvent::Released {
                            v: SHARE_PROTOCOL_VERSION,
                            session_id: wanted,
                            epoch: current_epoch,
                            reason,
                        },
                    ));
                }
            }
            Ok(WorkerCommand::Stop { .. }) | Err(RecvTimeoutError::Disconnected) => {
                let _ = adapter.stop_capture();
                // 崩溃/被杀路径 stdin EOF 也落此分支: 必须释放已注入的键鼠,
                // 否则宿主机"卡键"(遍A中1); 显式 Stop 路径 release_all 幂等无害。
                let _ = adapter.release_all("session-ended");
                #[cfg(feature = "share-webrtc")]
                {
                    input_gate.deactivate("session-ended");
                    if let Some(handle) = webrtc.take() {
                        handle.stop();
                    }
                }
                break;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        #[cfg(feature = "share-webrtc")]
        if let Some(reason) = platform_pause_reason(&power) {
            if platform_pause.as_deref() != Some(reason) {
                let _ = adapter.stop_capture();
                capture_started = false;
                source_revision.clear();
                if let Some(handle) = webrtc.take() {
                    handle.stop();
                }
                webrtc_connected = false;
                input_enabled = false;
                input_gate.deactivate(reason);
                let _ = adapter.release_all(reason);
                if let Some(session_id) = session_id.as_ref() {
                    send_or_exit!(send_worker_event(
                        &mut out,
                        &WorkerEvent::PlatformPause {
                            v: SHARE_PROTOCOL_VERSION,
                            session_id: session_id.clone(),
                            reason: reason.to_string(),
                        },
                    ));
                }
                platform_pause = Some(reason.to_string());
            }
        } else {
            platform_pause = None;
        }
        if capture_started {
            if let Some(session_id) = session_id.as_ref() {
                match adapter.poll_frame(Duration::ZERO) {
                    Ok(Some(frame)) => {
                        if source_revision.is_empty()
                            || source_width != frame.width
                            || source_height != frame.height
                        {
                            source_serial = source_serial.saturating_add(1).max(1);
                            source_width = frame.width;
                            source_height = frame.height;
                            source_revision =
                                format!("{}x{}:{source_serial}", frame.width, frame.height);
                            send_or_exit!(send_worker_event(
                                &mut out,
                                &WorkerEvent::FirstFrame {
                                    v: SHARE_PROTOCOL_VERSION,
                                    session_id: session_id.clone(),
                                    source_revision: source_revision.clone(),
                                    elapsed_ms: frame.timestamp.as_millis().min(u64::MAX as u128)
                                        as u64,
                                    width: frame.width,
                                    height: frame.height,
                                },
                            ));
                        }
                        if media.encoder_available() {
                            match media.submit_frame(frame, Instant::now()) {
                                Ok(output) => {
                                    if let Some(stats) = output.stats {
                                        send_or_exit!(send_worker_event(
                                            &mut out,
                                            &WorkerEvent::EncodeStats {
                                                v: SHARE_PROTOCOL_VERSION,
                                                session_id: session_id.clone(),
                                                frames: stats.frames,
                                                bytes: stats.bytes,
                                                keyframes: stats.keyframes,
                                                width: stats.width,
                                                height: stats.height,
                                                last_encode_us: stats.last_encode_us,
                                            },
                                        ));
                                    }
                                    #[cfg(feature = "share-webrtc")]
                                    if let Some(packet) = output.packet {
                                        if webrtc_connected {
                                            if let Some(handle) = webrtc.as_ref() {
                                                if let Err(error) = handle
                                                    .write_h264(packet.data, media.frame_interval())
                                                {
                                                    webrtc_connected = false;
                                                    let _ = send_web_rtc_error(
                                                        &mut out, session_id, &error,
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                                Err(error) => {
                                    media.mark_failed(error);
                                    capture_started = false;
                                    let _ = adapter.stop_capture();
                                    send_or_exit!(send_capabilities(
                                        &mut out,
                                        session_id,
                                        media
                                            .enrich_capabilities(adapter.probe(), webrtc_connected),
                                    ));
                                }
                            }
                        } else {
                            capture_started = false;
                            // The WebRTC/transport stage is not linked yet. Without
                            // an encoder, stop after one verified frame.
                            let _ = adapter.stop_capture();
                        }
                    }
                    Ok(None) => {}
                    Err(_) => {
                        capture_started = false;
                        let _ = adapter.stop_capture();
                        send_or_exit!(send_capabilities(
                            &mut out,
                            session_id,
                            media.enrich_capabilities(adapter.probe(), webrtc_connected),
                        ));
                    }
                }
            }
        }
        #[cfg(feature = "share-webrtc")]
        if let (Some(handle), Some(session_id)) = (webrtc.as_mut(), session_id.as_ref()) {
            let Ok(drain) = drain_web_rtc_events(&mut out, handle, session_id) else {
                exit_worker!(Ok(()));
            };
            if drain.connected {
                webrtc_connected = true;
                send_or_exit!(send_capabilities(
                    &mut out,
                    session_id,
                    media.enrich_capabilities(adapter.probe(), webrtc_connected),
                ));
            }
            if drain.disconnected {
                webrtc_connected = false;
                input_enabled = false;
                input_gate.deactivate("webrtc-disconnected");
                let _ = adapter.release_all("webrtc-disconnected");
                send_or_exit!(send_capabilities(
                    &mut out,
                    session_id,
                    media.enrich_capabilities(adapter.probe(), webrtc_connected),
                ));
            }
            if input_enabled {
                for data in drain.input_messages {
                    send_or_exit!(apply_remote_input(
                        &mut out,
                        &mut adapter,
                        &mut input_gate,
                        session_id,
                        current_epoch,
                        &data,
                    ));
                }
            }
        }
        if let Some(session_id) = session_id.as_ref() {
            if Instant::now() >= next_heartbeat {
                send_or_exit!(send_heartbeat(
                    &mut out,
                    session_id,
                    &mut heartbeat_seq,
                    "prepared"
                ));
                next_heartbeat = Instant::now() + WORKER_HEARTBEAT_INTERVAL;
            }
        }
    }
    let _ = out.flush();
    Ok(())
}

fn ensure_bridge() -> Result<(), String> {
    static BRIDGE: OnceLock<Result<(), String>> = OnceLock::new();
    BRIDGE
        .get_or_init(|| {
            thread::Builder::new()
                .name("share-worker-state-bridge".into())
                .spawn(|| {
                    let mut events = supervisor().subscribe();
                    loop {
                        match events.blocking_recv() {
                            Ok(snapshot) => apply_snapshot(snapshot),
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                // Lagged 丢掉的中间快照可能含 revoke(ReleaseAll 永不发,
                                // 输入门停留旧 epoch): 强制全量重同步(二轮深检中-3)
                                if let Some(snapshot) = supervisor().current_snapshot() {
                                    apply_snapshot(snapshot);
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                })
                .map_err(|error| format!("创建 worker 状态桥失败: {error}"))?;
            thread::Builder::new()
                .name("share-worker-media-retry".into())
                .spawn(|| loop {
                    thread::sleep(Duration::from_secs(1));
                    if let Some(snapshot) = supervisor().current_snapshot() {
                        apply_snapshot(snapshot);
                    }
                })
                .map(|_| ())
                .map_err(|error| format!("创建 worker 媒体重试线程失败: {error}"))
        })
        .clone()
}

fn apply_snapshot(snapshot: super::model::PublicSnapshot) {
    let mut guard = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(handle) = guard.as_mut() else {
        return;
    };
    if handle.session_id != snapshot.session_id {
        return;
    }
    if snapshot.state == ShareState::Ended {
        let handle = guard.take();
        drop(guard);
        if let Some(handle) = handle {
            stop_handle(handle);
        }
        return;
    }
    // 单调门(遍2 中-2): 仅拦截严格更旧的快照; 同值允许重应用 —— 1s 轮询线程
    // 依赖重复应用当前快照驱动 webrtc 退避重试, 全跳过会破坏重试机制。
    if snapshot.revision < handle.last_applied_revision {
        return;
    }
    handle.last_applied_revision = snapshot.revision;

    let capture_should_run = matches!(
        snapshot.state,
        ShareState::ViewOnly
            | ShareState::ControlRequested
            | ShareState::ControlGranted
            | ShareState::InputActive
            | ShareState::Reconnecting
    );
    if capture_should_run && !handle.capture_started {
        let _ = handle.tx.send(WorkerCommand::StartCapture {
            v: SHARE_PROTOCOL_VERSION,
            session_id: snapshot.session_id.clone(),
            source: handle.source.clone(),
            source_label: handle.source_label.clone(),
            source_target: handle.source_target.clone(),
        });
        handle.capture_started = true;
    } else if !capture_should_run && handle.capture_started {
        let _ = handle.tx.send(WorkerCommand::StopCapture {
            v: SHARE_PROTOCOL_VERSION,
            session_id: snapshot.session_id.clone(),
        });
        handle.capture_started = false;
    }

    let media_should_run = capture_should_run && snapshot.capabilities.view;
    if media_should_run && !handle.webrtc_started && Instant::now() >= handle.webrtc_retry_at {
        if handle
            .tx
            .send(WorkerCommand::StartWebRtc {
                v: SHARE_PROTOCOL_VERSION,
                session_id: snapshot.session_id.clone(),
            })
            .is_ok()
        {
            handle.webrtc_started = true;
        }
    } else if !media_should_run && handle.webrtc_started {
        let _ = handle.tx.send(WorkerCommand::StopWebRtc {
            v: SHARE_PROTOCOL_VERSION,
            session_id: snapshot.session_id.clone(),
        });
        handle.webrtc_started = false;
        handle.webrtc_retry_attempts = 0;
        handle.webrtc_retry_at = Instant::now();
    }
    if snapshot.capabilities.media {
        handle.webrtc_retry_attempts = 0;
        handle.webrtc_retry_at = Instant::now();
    }

    let should_release = handle.last_state != snapshot.state
        && matches!(
            handle.last_state,
            ShareState::ControlGranted | ShareState::InputActive
        );
    if should_release {
        let _ = handle.tx.send(WorkerCommand::ReleaseAll {
            v: SHARE_PROTOCOL_VERSION,
            session_id: snapshot.session_id.clone(),
            epoch: snapshot.epoch,
            reason: snapshot
                .paused_reason
                .clone()
                .unwrap_or_else(|| "state-change".into()),
        });
    }
    if snapshot.state == ShareState::InputActive && handle.last_state != ShareState::InputActive {
        let _ = handle.tx.send(WorkerCommand::EnableInput {
            v: SHARE_PROTOCOL_VERSION,
            session_id: snapshot.session_id.clone(),
            epoch: snapshot.epoch,
        });
    }
    handle.last_state = snapshot.state;
    handle.last_epoch = snapshot.epoch;
}

fn mark_webrtc_connected(session_id: &str) {
    let mut guard = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(handle) = guard.as_mut() else {
        return;
    };
    if handle.session_id == session_id {
        handle.webrtc_retry_attempts = 0;
        handle.webrtc_retry_at = Instant::now();
        handle.webrtc_started = true;
    }
}

fn mark_webrtc_failed(session_id: &str) {
    let mut guard = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(handle) = guard.as_mut() else {
        return;
    };
    if handle.session_id != session_id {
        return;
    }
    handle.webrtc_started = false;
    handle.webrtc_retry_attempts = handle.webrtc_retry_attempts.saturating_add(1);
    let exponent = handle.webrtc_retry_attempts.saturating_sub(1).min(3);
    let delay = Duration::from_secs(1u64 << exponent).min(Duration::from_secs(15));
    handle.webrtc_retry_at = Instant::now() + delay;
    let _ = handle.tx.send(WorkerCommand::StopWebRtc {
        v: SHARE_PROTOCOL_VERSION,
        session_id: session_id.to_string(),
    });
}

#[cfg(feature = "share-webrtc")]
fn platform_pause_reason(power: &rightkit_power::Power) -> Option<&'static str> {
    let conditions = power.conditions();
    if conditions.locked {
        return Some("screen-locked");
    }
    if conditions.display_off {
        return Some("display-off");
    }
    let mut reason = None;
    for event in power.events() {
        match event {
            rightkit_power::Event::Suspending(ack) => {
                ack.done();
                reason = Some("system-sleeping");
            }
            rightkit_power::Event::EndingSession(ack) => {
                ack.done();
                reason = Some("session-ending");
            }
            rightkit_power::Event::Locked => {
                reason = Some("screen-locked");
            }
            rightkit_power::Event::Resumed | rightkit_power::Event::Unlocked => {}
        }
    }
    reason
}

fn command_writer(
    mut stdin: std::process::ChildStdin,
    commands: mpsc::Receiver<WorkerCommand>,
    stop: Arc<AtomicBool>,
) {
    while let Ok(command) = commands.recv() {
        if stop.load(Ordering::Relaxed) && !matches!(command, WorkerCommand::Stop { .. }) {
            continue;
        }
        let Ok(line) = encode_line(&command) else {
            break;
        };
        if stdin.write_all(&line).is_err() || stdin.flush().is_err() {
            break;
        }
        if matches!(command, WorkerCommand::Stop { .. }) {
            break;
        }
    }
}

fn event_reader(
    stdout: std::process::ChildStdout,
    signals: SyncSender<WorkerSignal>,
    stop: Arc<AtomicBool>,
) {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        let mut limited = (&mut reader).take((MAX_WORKER_LINE + 1) as u64);
        let Ok(read) = limited.read_until(b'\n', &mut line) else {
            let _ = signals.send(WorkerSignal::Eof);
            return;
        };
        if read == 0 {
            let _ = signals.send(WorkerSignal::Eof);
            return;
        }
        if line.len() > MAX_WORKER_LINE {
            let _ = signals.send(WorkerSignal::ParseError("worker-line-too-large"));
            return;
        }
        match parse_worker_event(&line) {
            Ok(event) => {
                if signals.send(WorkerSignal::Event(event)).is_err() {
                    return;
                }
            }
            Err(code) => {
                let _ = signals.send(WorkerSignal::ParseError(code));
                return;
            }
        }
        if stop.load(Ordering::Relaxed) {
            return;
        }
    }
}

fn stderr_reader(stderr: std::process::ChildStderr, pid: u32) {
    // 必须排空到 EOF 而不是 take(120) 后提前关闭读端: 读端关闭后子进程再写
    // stderr 会立刻 EPIPE(错误文本被吞), 且语义上"日志只留 120 行"应限制在
    // 记录侧而非读取侧。子进程被 kill/退出后 pipe EOF, 线程自然结束。
    let reader = BufReader::new(stderr);
    for (index, line) in reader.lines().enumerate() {
        let Ok(line) = line else {
            break;
        };
        if index >= 120 {
            continue; // 已达日志上限: 继续排空 pipe, 不再记录
        }
        let line: String = line.chars().filter(|c| !c.is_control()).take(500).collect();
        crate::server::push_log_warn(format!("[share-host {pid}] {line}"));
    }
}

fn watchdog_loop(
    session_id: String,
    child: Arc<Mutex<Child>>,
    stop: Arc<AtomicBool>,
    signals: mpsc::Receiver<WorkerSignal>,
) {
    let mut last_heartbeat = Instant::now();
    let mut misses = 0u8;
    while !stop.load(Ordering::Relaxed) {
        match signals.recv_timeout(WATCHDOG_TICK) {
            Ok(WorkerSignal::Event(event)) => {
                if !event_matches_session(&event, &session_id) {
                    supervisor().worker_fault(&session_id, "worker-session-mismatch");
                    kill_child(&child);
                    break;
                }
                match event {
                    WorkerEvent::Capabilities {
                        platform,
                        capture,
                        encode,
                        webrtc,
                        input,
                        reason,
                        screen_permission,
                        input_permission,
                        ..
                    } => {
                        supervisor().worker_capabilities(
                            &session_id,
                            WorkerCapabilityState {
                                capture,
                                encode,
                                webrtc,
                                input,
                                platform,
                                reason,
                                screen_permission,
                                input_permission,
                            },
                        );
                    }
                    WorkerEvent::Heartbeat { seq, state, .. } => {
                        last_heartbeat = Instant::now();
                        misses = 0;
                        supervisor().worker_heartbeat(&session_id, seq, &state);
                    }
                    WorkerEvent::FirstFrame {
                        source_revision,
                        elapsed_ms,
                        width,
                        height,
                        ..
                    } => {
                        supervisor().worker_first_frame(
                            &session_id,
                            &source_revision,
                            elapsed_ms,
                            width,
                            height,
                        );
                    }
                    WorkerEvent::Fault { code, message, .. } if code == "input-unsupported" => {
                        // 输入注入能力异常只降级为仅观看, 不终止整场共享(二轮深检中低)
                        supervisor().worker_input_degraded(&session_id, &message);
                    }
                    WorkerEvent::Fault { code, message, .. } => {
                        supervisor().worker_fault(&session_id, &format!("{code}: {message}"));
                        kill_child(&child);
                        break;
                    }
                    WorkerEvent::Released { epoch, reason, .. } => {
                        supervisor().worker_released(&session_id, epoch, &reason);
                    }
                    WorkerEvent::EncodeStats {
                        frames,
                        bytes,
                        keyframes,
                        width,
                        height,
                        last_encode_us,
                        ..
                    } => {
                        if let Some(quality) = supervisor().worker_encode_stats(
                            &session_id,
                            frames,
                            bytes,
                            keyframes,
                            width,
                            height,
                            last_encode_us,
                        ) {
                            let _ = set_quality(&session_id, quality);
                        }
                    }
                    WorkerEvent::WebRtcOffer { sdp, .. } => {
                        supervisor().worker_webrtc_offer(&session_id, &sdp);
                    }
                    WorkerEvent::WebRtcConnected { .. } => {
                        mark_webrtc_connected(&session_id);
                        supervisor().worker_webrtc_connected(&session_id);
                    }
                    WorkerEvent::WebRtcDisconnected { reason, .. } => {
                        mark_webrtc_failed(&session_id);
                        supervisor().worker_webrtc_disconnected(&session_id, &reason);
                    }
                    WorkerEvent::PlatformPause { reason, .. } => {
                        supervisor().worker_platform_pause(&session_id, &reason);
                    }
                }
            }
            Ok(WorkerSignal::Eof) => {
                // stop 置位与 reader Eof 存在顺序竞争: 先查退出码, success 视为优雅
                // 退出(二轮深检低), 不误记 worker-fault。
                let graceful = child
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .try_wait()
                    .ok()
                    .flatten()
                    .map(|status| status.success())
                    .unwrap_or(false);
                if !stop.load(Ordering::Relaxed) {
                    if graceful {
                        // 优雅退出但非 stop 触发(宿主未请求停止): 会话也要立即收尾,
                        // 不留 TTL 占位(遍2 低-10)。
                        supervisor().worker_exited(&session_id, "worker exited cleanly");
                    } else {
                        supervisor().worker_fault(&session_id, "worker-exited");
                        kill_child(&child);
                    }
                }
                break;
            }
            Ok(WorkerSignal::ParseError(code)) => {
                supervisor().worker_fault(&session_id, code);
                kill_child(&child);
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                if last_heartbeat.elapsed() >= WORKER_HEARTBEAT_INTERVAL {
                    misses = misses.saturating_add(1);
                    last_heartbeat = Instant::now();
                }
                if misses >= WORKER_HEARTBEAT_MISS_LIMIT {
                    supervisor().worker_fault(&session_id, "worker-heartbeat-lost");
                    kill_child(&child);
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn event_matches_session(event: &WorkerEvent, session_id: &str) -> bool {
    match event {
        WorkerEvent::Capabilities {
            session_id: event_session,
            ..
        }
        | WorkerEvent::Heartbeat {
            session_id: event_session,
            ..
        }
        | WorkerEvent::FirstFrame {
            session_id: event_session,
            ..
        }
        | WorkerEvent::Fault {
            session_id: event_session,
            ..
        }
        | WorkerEvent::Released {
            session_id: event_session,
            ..
        }
        | WorkerEvent::EncodeStats {
            session_id: event_session,
            ..
        }
        | WorkerEvent::WebRtcOffer {
            session_id: event_session,
            ..
        }
        | WorkerEvent::WebRtcConnected {
            session_id: event_session,
            ..
        }
        | WorkerEvent::WebRtcDisconnected {
            session_id: event_session,
            ..
        }
        | WorkerEvent::PlatformPause {
            session_id: event_session,
            ..
        } => event_session == session_id,
    }
}

fn stop_handle(handle: WorkerHandle) {
    let _ = handle.tx.send(WorkerCommand::ReleaseAll {
        v: SHARE_PROTOCOL_VERSION,
        session_id: handle.session_id.clone(),
        epoch: handle.last_epoch,
        reason: "host-stop".into(),
    });
    let _ = handle.tx.send(WorkerCommand::Stop {
        v: SHARE_PROTOCOL_VERSION,
        session_id: handle.session_id.clone(),
    });
    handle.stop.store(true, Ordering::SeqCst);
    let deadline = Instant::now() + WORKER_STOP_GRACE;
    loop {
        let exited = handle
            .child
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .try_wait()
            .ok()
            .flatten()
            .is_some();
        if exited || Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    kill_child(&handle.child);
    drop(handle.tx);
    for thread in handle.threads {
        let _ = thread.join();
    }
}

fn kill_child(child: &Arc<Mutex<Child>>) {
    let mut child = child
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = child.kill();
    let _ = child.wait();
}

fn worker_stdin_reader(commands: mpsc::Sender<WorkerCommand>) {
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let mut line = Vec::new();
    loop {
        line.clear();
        let mut limited = (&mut reader).take((MAX_WORKER_LINE + 1) as u64);
        let Ok(read) = limited.read_until(b'\n', &mut line) else {
            break;
        };
        if read == 0 {
            break;
        }
        if line.len() > MAX_WORKER_LINE {
            continue;
        }
        if let Ok(command) = parse_worker_command(&line) {
            if commands.send(command).is_err() {
                break;
            }
        } else if !line.is_empty() {
            // 静默丢弃会让宿主误以为命令已投递: 写一行到 stderr 供宿主收集
            eprintln!("worker: 丢弃非法命令行({} 字节)", line.len());
        }
    }
}

fn send_heartbeat<W: Write>(
    out: &mut W,
    session_id: &str,
    seq: &mut u64,
    state: &str,
) -> Result<(), String> {
    *seq = seq.saturating_add(1);
    send_worker_event(
        out,
        &WorkerEvent::Heartbeat {
            v: SHARE_PROTOCOL_VERSION,
            session_id: session_id.to_string(),
            seq: *seq,
            state: state.to_string(),
        },
    )
}

fn send_capabilities<W: Write>(
    out: &mut W,
    session_id: &str,
    capabilities: WorkerCapabilityState,
) -> Result<(), String> {
    send_worker_event(
        out,
        &WorkerEvent::Capabilities {
            v: SHARE_PROTOCOL_VERSION,
            session_id: session_id.to_string(),
            platform: capabilities.platform,
            capture: capabilities.capture,
            encode: capabilities.encode,
            webrtc: capabilities.webrtc,
            input: capabilities.input,
            reason: capabilities.reason,
            screen_permission: capabilities.screen_permission,
            input_permission: capabilities.input_permission,
        },
    )
}

#[cfg(feature = "share-webrtc")]
struct WebRtcDrain {
    connected: bool,
    disconnected: bool,
    input_messages: Vec<Vec<u8>>,
}

#[cfg(feature = "share-webrtc")]
fn drain_web_rtc_events<W: Write>(
    out: &mut W,
    handle: &WebRtcHandle,
    session_id: &str,
) -> Result<WebRtcDrain, String> {
    let mut drain = WebRtcDrain {
        connected: false,
        disconnected: false,
        input_messages: Vec::new(),
    };
    loop {
        match handle.events.try_recv() {
            Ok(TransportEvent::Offer {
                session_id: event_session,
                sdp,
            }) if event_session == session_id => {
                send_worker_event(
                    out,
                    &WorkerEvent::WebRtcOffer {
                        v: SHARE_PROTOCOL_VERSION,
                        session_id: session_id.to_string(),
                        sdp,
                    },
                )?;
            }
            Ok(TransportEvent::Connected) => {
                send_worker_event(
                    out,
                    &WorkerEvent::WebRtcConnected {
                        v: SHARE_PROTOCOL_VERSION,
                        session_id: session_id.to_string(),
                    },
                )?;
                drain.connected = true;
            }
            Ok(TransportEvent::Disconnected { reason })
            | Ok(TransportEvent::Error { message: reason }) => {
                send_worker_event(
                    out,
                    &WorkerEvent::WebRtcDisconnected {
                        v: SHARE_PROTOCOL_VERSION,
                        session_id: session_id.to_string(),
                        reason,
                    },
                )?;
                drain.disconnected = true;
            }
            Ok(TransportEvent::Offer { .. }) => {}
            Err(mpsc::TryRecvError::Empty) | Err(mpsc::TryRecvError::Disconnected) => {
                break;
            }
        }
    }
    drain.input_messages.extend(handle.drain_inputs(64));
    Ok(drain)
}

#[cfg(feature = "share-webrtc")]
fn apply_remote_input<W: Write>(
    out: &mut W,
    adapter: &mut Box<dyn super::platform::PlatformAdapter>,
    input_gate: &mut InputGate,
    session_id: &str,
    epoch: u64,
    data: &[u8],
) -> Result<(), String> {
    let Ok(frame) = parse_input_message(data, epoch) else {
        return Ok(());
    };
    let admission = input_gate.submit(frame, Instant::now());
    if matches!(
        admission,
        InputAdmission::Inactive
            | InputAdmission::StaleEpoch
            | InputAdmission::Duplicate
            | InputAdmission::StaleTimestamp
            | InputAdmission::SourceChanged
            | InputAdmission::QueueFull
            | InputAdmission::FailedClosed
    ) {
        return Ok(());
    }
    for frame in input_gate.drain(16) {
        if adapter.apply_input(&frame.event).is_err() {
            let _ = adapter.release_all("input-apply-failed");
            input_gate.deactivate("input-apply-failed");
            send_worker_event(
                out,
                &WorkerEvent::Fault {
                    v: SHARE_PROTOCOL_VERSION,
                    session_id: session_id.to_string(),
                    code: "input-apply-failed".into(),
                    message: "远程输入注入失败，已释放全部按键".into(),
                },
            )?;
            break;
        }
    }
    Ok(())
}

#[cfg(feature = "share-webrtc")]
fn send_web_rtc_error<W: Write>(
    out: &mut W,
    session_id: &str,
    message: &str,
) -> Result<(), String> {
    send_worker_event(
        out,
        &WorkerEvent::WebRtcDisconnected {
            v: SHARE_PROTOCOL_VERSION,
            session_id: session_id.to_string(),
            reason: message.to_string(),
        },
    )
}

fn send_worker_event<W: Write>(out: &mut W, event: &WorkerEvent) -> Result<(), String> {
    let line = encode_line(event).map_err(|e| format!("worker 事件序列化失败: {e}"))?;
    out.write_all(&line)
        .and_then(|()| out.flush())
        .map_err(|e| format!("worker stdout 写入失败: {e}"))
}

fn manager() -> &'static Mutex<Option<WorkerHandle>> {
    static MANAGER: OnceLock<Mutex<Option<WorkerHandle>>> = OnceLock::new();
    MANAGER.get_or_init(|| Mutex::new(None))
}

pub(crate) fn submit_browser_answer(session_id: &str, sdp: String) -> Result<(), String> {
    let guard = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(handle) = guard.as_ref() else {
        return Err("共享 worker 未启动".into());
    };
    if handle.session_id != session_id {
        return Err("共享 worker 会话不匹配".into());
    }
    if !handle.webrtc_started {
        return Err("WebRTC 会话尚未建立".into());
    }
    handle
        .tx
        .send(WorkerCommand::BrowserAnswer {
            v: SHARE_PROTOCOL_VERSION,
            session_id: session_id.to_string(),
            sdp,
        })
        .map_err(|_| "共享 worker 命令通道已关闭".to_string())
}

pub(crate) fn set_quality(session_id: &str, quality: MediaQuality) -> Result<(), String> {
    let guard = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(handle) = guard.as_ref() else {
        return Err("共享 worker 未启动".into());
    };
    if handle.session_id != session_id {
        return Err("共享 worker 会话不匹配".into());
    }
    handle
        .tx
        .send(WorkerCommand::SetQuality {
            v: SHARE_PROTOCOL_VERSION,
            session_id: session_id.to_string(),
            quality,
        })
        .map_err(|_| "共享 worker 命令通道已关闭".to_string())
}

fn source_name(source: ShareSource) -> &'static str {
    match source {
        ShareSource::Screen => "screen",
        ShareSource::Window => "window",
    }
}
