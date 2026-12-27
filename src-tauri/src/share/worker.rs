use super::model::{MediaQuality, ShareSource, ShareState, WorkerCapabilityState, SHARE_PROTOCOL_VERSION};
use super::supervisor;
use super::worker_protocol::{
    encode_line, parse_worker_event, WorkerCommand, WorkerEvent, MAX_WORKER_LINE,
    WORKER_HEARTBEAT_INTERVAL, WORKER_HEARTBEAT_MISS_LIMIT,
};
use std::io::{BufRead, BufReader, Read, Write};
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
    /// 恢复机制(深检 P2-41/P2-42): worker 侧采集/编码器中途死亡后仅上报
    /// capabilities=false 且自身永不重启, 主进程必须驱动轻重启。capture_confirmed
    /// = 曾观测到 capabilities.capture=true; 其后再见 false 即判定中断。
    quality: MediaQuality,
    capture_confirmed: bool,
    capture_retry_at: Instant,
    capture_retry_attempts: u8,
    capture_recovery_reported: bool,
    source: String,
    source_label: String,
    source_target: Option<String>,
}

/// 中途媒体恢复的重试上限(指数退避 1/2/4/8/15/15s ≈ 45s 窗口); 超过后停止
/// 重启并告警日志, 会话留给用户手动结束 —— 避免对必死故障无限重启。
const CAPTURE_RECOVERY_MAX_ATTEMPTS: u8 = 6;

enum WorkerSignal {
    Event(WorkerEvent),
    Eof,
    ParseError(&'static str),
}

#[derive(Default)]
struct WorkerManager {
    pending: Option<PendingWorker>,
    handle: Option<WorkerHandle>,
}

struct PendingWorker {
    session_id: String,
    stop: Arc<AtomicBool>,
    child: Option<Arc<Mutex<Child>>>,
}

impl WorkerManager {
    fn cancel_pending(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.stop.store(true, Ordering::SeqCst);
            if let Some(child) = pending.child {
                reap_child(&child);
            }
        }
    }

    fn owns(&self, stop: &Arc<AtomicBool>) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| Arc::ptr_eq(&pending.stop, stop))
    }
}

struct StartupReservation(Arc<AtomicBool>);

impl Drop for StartupReservation {
    fn drop(&mut self) {
        let mut manager = manager().lock().unwrap_or_else(|p| p.into_inner());
        if manager.owns(&self.0) {
            manager.cancel_pending();
        }
    }
}

fn session_can_start(
    supervisor: &super::supervisor::ShareSupervisor,
    admission: crate::server::ShareAdmission,
    session_id: &str,
) -> bool {
    supervisor
        .current_snapshot()
        .is_some_and(|s| s.session_id == session_id && !s.state.is_terminal())
        && admission.is_current()
}

fn with_pending_spawn<T>(
    manager: &Mutex<WorkerManager>,
    stop: &Arc<AtomicBool>,
    can_start: impl FnOnce() -> bool,
    spawn_and_register: impl FnOnce(&mut PendingWorker) -> Result<T, String>,
) -> Result<T, String> {
    // Stop takes this same lock to cancel the reservation and collect its child.
    // Engine resolution must stay outside the lock, but spawn and registration
    // must not be separated by an opportunity for Stop to return.
    let mut manager = manager.lock().unwrap_or_else(|p| p.into_inner());
    let pending = manager
        .pending
        .as_mut()
        .filter(|pending| Arc::ptr_eq(&pending.stop, stop) && can_start())
        .ok_or_else(|| "共享 worker 启动已取消".to_string())?;
    spawn_and_register(pending)
}

pub(crate) fn start_for_session(
    admission: crate::server::ShareAdmission,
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
    let supervisor = supervisor();
    let reservation = StartupReservation(Arc::new(AtomicBool::new(false)));
    let previous = {
        let mut manager = manager().lock().unwrap_or_else(|p| p.into_inner());
        if !session_can_start(supervisor, admission, session_id) {
            return Err("共享 worker 启动已取消".into());
        }
        manager.cancel_pending();
        manager.pending = Some(PendingWorker {
            session_id: session_id.to_string(),
            stop: reservation.0.clone(),
            child: None,
        });
        manager.handle.take()
    };
    if let Some(previous) = previous {
        stop_handle(previous);
    }
    ensure_bridge()?;

    // 能力包懒加载(路径 2): 重能力在 ccflash-engine 二进制里, 首用自动下载;
    // 手动按需模型: 错误文案自带组件区指引, 直接透传; 不回退 spawn 主程序自身。
    let engine = crate::engine_pack::ensure_engine_resolved()?;
    let mut command = Command::new(engine);
    command
        .arg("--share-host")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = with_pending_spawn(
        manager(),
        &reservation.0,
        || session_can_start(supervisor, admission, session_id),
        |pending| {
            let child = command
                .spawn()
                .map_err(|e| format!("启动共享引擎失败: {e}"))?;
            let child = Arc::new(Mutex::new(child));
            pending.child = Some(child.clone());
            Ok(child)
        },
    )?;
    let (pid, stdin, stdout, stderr) = {
        let mut child = child.lock().unwrap_or_else(|p| p.into_inner());
        (
            child.id(),
            child.stdin.take().ok_or("worker stdin 不可用")?,
            child.stdout.take().ok_or("worker stdout 不可用")?,
            child.stderr.take().ok_or("worker stderr 不可用")?,
        )
    };
    let stop = reservation.0.clone();
    if stop.load(Ordering::SeqCst) {
        return Err("共享 worker 启动已取消".into());
    }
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
        Err(error) => return Err(format!("创建 worker 写线程失败: {error}")),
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
        quality,
        capture_confirmed: false,
        capture_retry_at: Instant::now(),
        capture_retry_attempts: 0,
        capture_recovery_reported: false,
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
    {
        let mut manager = manager().lock().unwrap_or_else(|p| p.into_inner());
        if manager.owns(&reservation.0)
            && session_can_start(supervisor, admission, session_id)
            && handle.tx.send(start_command).is_ok()
        {
            manager.pending = None;
            manager.handle = Some(handle);
            return Ok(pid);
        }
    }
    stop_handle(handle);
    Err("共享 worker 启动已取消或命令通道已关闭".into())
}

pub(crate) fn stop_all() {
    let handle = {
        let mut manager = manager().lock().unwrap_or_else(|p| p.into_inner());
        manager.cancel_pending();
        manager.handle.take()
    };
    if let Some(handle) = handle {
        stop_handle(handle);
    }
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
    if snapshot.state == ShareState::Ended
        && guard
            .pending
            .as_ref()
            .is_some_and(|pending| pending.session_id == snapshot.session_id)
    {
        guard.cancel_pending();
    }
    let Some(handle) = guard.handle.as_mut() else {
        return;
    };
    if handle.session_id != snapshot.session_id {
        return;
    }
    if snapshot.state == ShareState::Ended {
        let handle = guard.handle.take();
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

    // 中途媒体存活确认与恢复(深检 P2-41/P2-42): worker 侧采集/编码器故障后仅上报
    // capabilities=false 并停采集, 自身永不重启; 原实现只看 capture_started 布尔,
    // viewer 冻结死会话。镜像 webrtc 退避模式: 确认过存活后再见 false 即中断 →
    // 重发 PrepareSession 轻重启(重建采集管线与编码器), 复位 started 标志后由下方
    // 既有 reconcile 按正常启动序补发 StartCapture/StartWebRtc。
    if supervisor().worker_capture_alive(&snapshot.session_id) {
        handle.capture_confirmed = true;
        handle.capture_retry_attempts = 0;
        handle.capture_retry_at = Instant::now();
    } else if capture_should_run
        && handle.capture_started
        && handle.capture_confirmed
        && Instant::now() >= handle.capture_retry_at
    {
        if handle.capture_retry_attempts < CAPTURE_RECOVERY_MAX_ATTEMPTS {
            handle.capture_retry_attempts = handle.capture_retry_attempts.saturating_add(1);
            let exponent = u32::from(handle.capture_retry_attempts.saturating_sub(1)).min(3);
            handle.capture_retry_at =
                Instant::now() + Duration::from_secs(1u64 << exponent).min(Duration::from_secs(15));
            let _ = handle.tx.send(WorkerCommand::PrepareSession {
                v: SHARE_PROTOCOL_VERSION,
                session_id: snapshot.session_id.clone(),
                source: handle.source.clone(),
                source_label: handle.source_label.clone(),
                quality: handle.quality,
            });
            // PrepareSession 在 worker 侧会停掉采集并取走 WebRTC 句柄: 复位双标志,
            // 后续命令按 prepare → capture → webrtc 的既有顺序在下一拍补齐
            handle.capture_started = false;
            handle.capture_confirmed = false;
            handle.webrtc_started = false;
            handle.webrtc_retry_attempts = 0;
            handle.webrtc_retry_at = Instant::now();
        } else if !handle.capture_recovery_reported {
            handle.capture_recovery_reported = true;
            crate::server::push_log_warn(format!(
                "[share] 采集中断且 {CAPTURE_RECOVERY_MAX_ATTEMPTS} 次轻重启未恢复, 已停止自动重启; 请结束会话后重新发起共享"
            ));
        }
    }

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
    if snapshot.state == ShareState::InputActive
        && (handle.last_state != ShareState::InputActive || handle.last_epoch != snapshot.epoch)
    {
        // epoch 变化也要重发(深检存疑实锤: 控制中重连轮换 epoch 后, worker 门
        // 以 last_seq=0 重新武装, 浏览器刷新后的新 seq 流才不会被当 Duplicate)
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
    let Some(handle) = guard.handle.as_mut() else {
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
    let Some(handle) = guard.handle.as_mut() else {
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
        let next = signals.recv_timeout(WATCHDOG_TICK);
        if stop.load(Ordering::SeqCst) {
            break;
        }
        match next {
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
    reap_child(&handle.child);
    drop(handle.tx);
    for thread in handle.threads {
        if thread.is_finished() {
            let _ = thread.join();
        }
    }
}

fn kill_child(child: &Arc<Mutex<Child>>) {
    let mut child = child
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = child.kill();
}

fn reap_child(child: &Arc<Mutex<Child>>) {
    {
        let mut child = child.lock().unwrap_or_else(|p| p.into_inner());
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        let _ = child.kill();
    }
    let child = child.clone();
    // Waiting on the OS or a stuck pipe must never hold up service Stop.
    let _ = thread::Builder::new()
        .name("share-worker-reaper".into())
        .spawn(move || loop {
            let finished = !matches!(
                child.lock().unwrap_or_else(|p| p.into_inner()).try_wait(),
                Ok(None)
            );
            if finished {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        });
}

fn manager() -> &'static Mutex<WorkerManager> {
    static MANAGER: OnceLock<Mutex<WorkerManager>> = OnceLock::new();
    MANAGER.get_or_init(Default::default)
}

#[cfg(test)]
#[test]
fn cancelled_startup_cannot_claim_a_replacement_reservation() {
    let mut manager = WorkerManager::default();
    let old = Arc::new(AtomicBool::new(false));
    let replacement = Arc::new(AtomicBool::new(false));
    manager.pending = Some(PendingWorker {
        session_id: "old".into(),
        stop: old.clone(),
        child: None,
    });
    assert!(manager.owns(&old));
    manager.cancel_pending();
    manager.pending = Some(PendingWorker {
        session_id: "replacement".into(),
        stop: replacement.clone(),
        child: None,
    });
    assert!(old.load(Ordering::SeqCst));
    assert!(!manager.owns(&old));
    assert!(manager.owns(&replacement));
    assert!(!replacement.load(Ordering::SeqCst));
}

#[cfg(test)]
#[test]
fn pending_worker_with_old_generation_does_not_spawn() {
    let _state = crate::test_support::state_lock();
    let supervisor = super::supervisor::ShareSupervisor::new();
    let session_id = supervisor
        .create(
            ShareSource::Screen,
            super::model::PermissionMode::ViewOnly,
            None,
        )
        .ok()
        .expect("create a local test session")
        .snapshot
        .session_id;
    assert!(session_can_start(
        &supervisor,
        crate::server::ShareAdmission::for_test(),
        &session_id,
    ));
    let stop = Arc::new(AtomicBool::new(false));
    let manager = Mutex::new(WorkerManager {
        pending: Some(PendingWorker {
            session_id: session_id.clone(),
            stop: stop.clone(),
            child: None,
        }),
        handle: None,
    });
    let admission = crate::server::ShareAdmission::stale_for_test();
    let result = with_pending_spawn(
        &manager,
        &stop,
        || session_can_start(&supervisor, admission, &session_id),
        |_| -> Result<(), String> { panic!("stale reservation must not spawn") },
    );
    assert!(result.is_err());
}

#[cfg(test)]
#[test]
fn pending_spawn_and_registration_exclude_stop() {
    let stop = Arc::new(AtomicBool::new(false));
    let manager = Mutex::new(WorkerManager {
        pending: Some(PendingWorker {
            session_id: "reserved".into(),
            stop: stop.clone(),
            child: None,
        }),
        handle: None,
    });
    let assert_stop_blocked = || {
        assert!(matches!(
            manager.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        ));
    };
    with_pending_spawn(
        &manager,
        &stop,
        || true,
        |pending| {
            assert_stop_blocked(); // Simulated process creation.
            pending.session_id = "registered".into(); // Stand-in for a Child; no OS spawn.
            assert_stop_blocked();
            Ok(())
        },
    )
    .unwrap();
    let mut guard = manager.lock().unwrap();
    assert_eq!(guard.pending.as_ref().unwrap().session_id, "registered");
    guard.cancel_pending();
    drop(guard);
    let unexpected_spawn = |_: &mut PendingWorker| -> Result<(), String> {
        panic!("A cancelled startup must not spawn");
    };
    assert!(with_pending_spawn(&manager, &stop, || true, unexpected_spawn).is_err());
}

pub(crate) fn submit_browser_answer(session_id: &str, sdp: String) -> Result<(), String> {
    let guard = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(handle) = guard.handle.as_ref() else {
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
    let mut guard = manager()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(handle) = guard.handle.as_mut() else {
        return Err("共享 worker 未启动".into());
    };
    if handle.session_id != session_id {
        return Err("共享 worker 会话不匹配".into());
    }
    // 记录当前档位: 中途媒体恢复(P2-41)重发 PrepareSession 时需要
    handle.quality = quality;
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
