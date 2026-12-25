//! share worker host: 引擎进程(--share-host)的主循环与 stdout 事件回传。
//!
//! 由主 crate share::worker 的 client 侧经引擎二进制 spawn 启动;
//! 协议 = 仓库根 protocol/ 的 stdio JSON 行协议(与主 crate 共享源文件)。
use crate::protocol::model::{MediaQuality, WorkerCapabilityState, SHARE_PROTOCOL_VERSION};
use crate::protocol::worker_protocol::{
    encode_line, parse_worker_command, WorkerCommand, WorkerEvent, MAX_WORKER_LINE,
    WORKER_HEARTBEAT_INTERVAL,
};
use crate::share::input_gate::{parse_input_message, InputAdmission, InputGate};
use crate::share::media_pipeline::MediaPipeline;
use crate::share::platform::default_adapter;
use crate::share::webrtc_transport::{spawn as spawn_webrtc, TransportEvent, WebRtcHandle};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

pub fn run_share_host_worker() -> Result<(), String> {
    if cfg!(any(target_os = "android", target_os = "ios")) {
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
    // 输入租约 epoch(深检 P2-44): EnableInput 成功后记录; 注入失败(如 Windows
    // 安全桌面)致 gate 失活后由心跳节拍周期重试 enable_input —— 安全桌面期间
    // 保持失败关闭, 平台恢复后自动续控, 不再死到 30s 控制租约过期。
    #[cfg(feature = "share-webrtc")]
    let mut input_lease_epoch: Option<u64> = None;
    #[cfg(feature = "share-webrtc")]
    let mut input_retry_at = Instant::now();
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
                    input_lease_epoch = None;
                }
                // 采集重启会重建输入适配器: 先释放宿主侧已按下的键鼠, 否则窗口期
                // 松键被 Inactive 丢弃、排队的 ReleaseAll 被清空 → 宿主 OS 按键
                // 保持按下直到再按同键(2026-12-25 深检 P3-1)
                let _ = adapter.release_all("session-reset");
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
                    input_lease_epoch = None;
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
                                input_lease_epoch = Some(epoch);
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
                        input_lease_epoch = None;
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
                input_lease_epoch = None;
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
                                                match handle
                                                    .write_h264(packet.data, media.frame_interval())
                                                {
                                                    Err(error) => {
                                                        webrtc_connected = false;
                                                        let _ = send_web_rtc_error(
                                                            &mut out, session_id, &error,
                                                        );
                                                    }
                                                    // 队列满丢弃中段 P 帧(深检 P2-43):
                                                    // 置补帧标记, 下一帧强制 IDR 止住花屏
                                                    Ok(false) => media.mark_stream_gap(),
                                                    Ok(true) => {}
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
                input_lease_epoch = None;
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
            // 输入租约自愈(深检 P2-44): 注入失败(安全桌面/UAC)后 gate 失活, 心跳节拍
            // 周期重试 enable_input —— 失败保持关闭(失败关闭语义不变), 平台恢复后自动
            // 重开门并通知宿主; 租约到期由宿主 ReleaseAll 回收, 不会越过授权窗口。
            #[cfg(feature = "share-webrtc")]
            if let Some(epoch) = input_lease_epoch {
                if !input_gate.is_active() && Instant::now() >= input_retry_at {
                    input_retry_at = Instant::now() + Duration::from_secs(1);
                    if adapter.enable_input(epoch).is_ok() {
                        input_enabled = true;
                        input_gate.activate(
                            "authenticated-viewer",
                            epoch,
                            source_revision.clone(),
                        );
                        send_or_exit!(send_heartbeat(
                            &mut out,
                            session_id,
                            &mut heartbeat_seq,
                            "input-active"
                        ));
                    }
                }
            }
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
    _out: &mut W,
    adapter: &mut Box<dyn super::platform::PlatformAdapter>,
    input_gate: &mut InputGate,
    _session_id: &str,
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
            // 注入失败(Windows 安全桌面/UAC、enigo 瞬时错误)只失活输入门: 失败关闭
            // 语义由 release_all+deactivate 保证, 心跳节拍会周期重试 enable_input
            // 自动续控(深检 P2-44)。这里绝不能发 Fault —— 宿主 watchdog 对 Fault
            // 一律杀引擎进程终止整场共享, 远控遇 UAC 弹窗即断线, 与自动续控相抵
            // (2026-12-24 深检 P1-1)。
            let _ = adapter.release_all("input-apply-failed");
            input_gate.deactivate("input-apply-failed");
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
