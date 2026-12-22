//! 手机投屏视频桥(能力包懒加载, 路径 2): API 与拆分前的进程内实现同名同语义,
//! 实现改为驱动引擎进程(ccflash-engine --video-host)。
//!
//! 通道划分(与引擎 video_host 对应, 协议 = protocol/video_protocol.rs):
//! - 控制面: 引擎 stdio JSON 行(Init/Answer/RemoteInit/RemoteAnswer/RemoteStop/Stop)
//! - 数据面: 127.0.0.1 动态端口 TCP, 专用写线程 + 有界队列(队满丢帧记 drops,
//!   自适应码控降码 —— 背压闭环: 引擎慢 → TCP 缓冲满 → 写线程滞留 → 队列满 → 丢帧)
//! - 反馈: 引擎 500ms Feedback 事件 → 桥 reader 线程更新 VideoFeedback(自适应码控)
//!
//! 语义保持(上层 manager/provider 无感):
//! - write_h264 的 delivered/dropped 含义不变; Closed 通道静默跳过
//! - VideoEvent(Offer/Connected/Disconnected/Error) 时序不变; 新增 RemoteOffer
//!   仅供 remote viewer 通道(manager 轮询 wait_remote_offer)
//! - 引擎进程 EOF 视为 Disconnected(会话状态机既有路径收敛)
#![allow(dead_code)] // RemoteOffer/spawn_with_ice 等项按 cfg 组合与调用方演化保留

use crate::protocol::video_protocol::{
    IceServerSpecJson, VideoCommand, VideoEventMsg, VIDEO_PROTOCOL_VERSION, FRAME_HEADER_LEN,
    FRAME_KIND_VIDEO, MAX_FRAME_BYTES,
};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 帧队列容量(引擎慢时的缓冲上限; 满则丢帧, 不积延迟)。
const FRAME_QUEUE_CAPACITY: usize = 8;
/// 引擎事件通道容量。
const EVENT_CAPACITY: usize = 64;
/// Drop 时给引擎的优雅退出宽限。
const STOP_GRACE: Duration = Duration::from_millis(400);

// ---------------------------------------------------------------- //
// 反馈(自适应码控读) —— 结构与原子语义与拆分前一致
// ---------------------------------------------------------------- //

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct VideoFeedbackSnapshot {
    pub(crate) flowing: bool,
    pub(crate) frames_sent: u64,
    pub(crate) bytes_sent: u64,
    pub(crate) queue_drops: u64,
    pub(crate) write_errors: u64,
    pub(crate) queue_wait_us: u64,
    pub(crate) send_time_us: u64,
}

/// 引擎 500ms 反馈上报的载荷(apply_engine_report 的入参, 避免长参数列表)。
struct EngineReport {
    flowing: bool,
    frames_sent: u64,
    bytes_sent: u64,
    queue_drops: u64,
    write_errors: u64,
    queue_wait_us: u64,
    send_time_us: u64,
}

/// 桥层共享反馈: 本地 TCP 队列 drops 累加 + 引擎上报量合并(增量)。
#[derive(Debug, Default)]
pub(crate) struct VideoFeedback {
    flowing: AtomicBool,
    frames_sent: AtomicU64,
    bytes_sent: AtomicU64,
    queue_drops: AtomicU64,
    write_errors: AtomicU64,
    queue_wait_us: AtomicU64,
    send_time_us: AtomicU64,
    /// 引擎上报量的上次值(算增量合并进累计量)。
    engine_frames_sent: AtomicU64,
    engine_bytes_sent: AtomicU64,
    engine_queue_drops: AtomicU64,
    engine_write_errors: AtomicU64,
}

impl VideoFeedback {
    /// 以下 record_*/set_flowing 同时服务桥内部与 manager 自适应码控单测 harness 注入。
    pub(crate) fn set_flowing(&self, flowing: bool) {
        self.flowing.store(flowing, Ordering::Release);
    }

    pub(crate) fn record_queue_drop(&self) {
        self.queue_drops.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_sent(&self, bytes: usize) {
        self.frames_sent.fetch_add(1, Ordering::Relaxed);
        self.bytes_sent
            .fetch_add(bytes as u64, Ordering::Relaxed);
    }

    fn record_write_error(&self) {
        self.write_errors.fetch_add(1, Ordering::Relaxed);
    }

    fn record_queue_wait(&self, micros: u64) {
        update_ewma(&self.queue_wait_us, micros);
    }

    /// 引擎 500ms 上报: 直接覆盖延迟/流速类量, 累计量按增量合并。
    fn apply_engine_report(&self, report: EngineReport) {
        let EngineReport {
            flowing,
            frames_sent,
            bytes_sent,
            queue_drops,
            write_errors,
            queue_wait_us,
            send_time_us,
        } = report;
        self.set_flowing(flowing);
        self.frames_sent
            .fetch_add(frames_sent.saturating_sub(self.engine_frames_sent.swap(frames_sent, Ordering::Relaxed)), Ordering::Relaxed);
        self.bytes_sent
            .fetch_add(bytes_sent.saturating_sub(self.engine_bytes_sent.swap(bytes_sent, Ordering::Relaxed)), Ordering::Relaxed);
        self.queue_drops
            .fetch_add(queue_drops.saturating_sub(self.engine_queue_drops.swap(queue_drops, Ordering::Relaxed)), Ordering::Relaxed);
        self.write_errors
            .fetch_add(write_errors.saturating_sub(self.engine_write_errors.swap(write_errors, Ordering::Relaxed)), Ordering::Relaxed);
        self.queue_wait_us.store(queue_wait_us, Ordering::Relaxed);
        self.send_time_us.store(send_time_us, Ordering::Relaxed);
    }

    pub(crate) fn snapshot(&self) -> VideoFeedbackSnapshot {
        VideoFeedbackSnapshot {
            flowing: self.flowing.load(Ordering::Acquire),
            frames_sent: self.frames_sent.load(Ordering::Relaxed),
            bytes_sent: self.bytes_sent.load(Ordering::Relaxed),
            queue_drops: self.queue_drops.load(Ordering::Relaxed),
            write_errors: self.write_errors.load(Ordering::Relaxed),
            queue_wait_us: self.queue_wait_us.load(Ordering::Relaxed),
            send_time_us: self.send_time_us.load(Ordering::Relaxed),
        }
    }
}

fn update_ewma(cell: &AtomicU64, micros: u64) {
    let previous = cell.load(Ordering::Relaxed);
    // 指数滑动平均(1/2 新值), 与拆分前实现同口径。
    let blended = if previous == 0 {
        micros
    } else {
        (previous + micros) / 2
    };
    cell.store(blended, Ordering::Relaxed);
}

// ---------------------------------------------------------------- //
// 写入面(writer 保持原语义)
// ---------------------------------------------------------------- //

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WriteOutcome {
    pub(crate) delivered: bool,
    pub(crate) dropped: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct IceServerSpec {
    pub(crate) urls: Vec<String>,
    pub(crate) username: String,
    pub(crate) credential: String,
}

#[derive(Clone)]
pub(crate) struct VideoWriter {
    frames: mpsc::SyncSender<VideoSample>,
    feedback: Arc<VideoFeedback>,
}

struct VideoSample {
    data: Vec<u8>,
    duration: Duration,
    enqueued_at: Instant,
}

impl VideoWriter {
    /// 队满 = 消费端(引擎)慢于采集源: 丢最新帧并有界控制延迟; 采集循环在
    /// drop 后等待下一个关键帧(上层既有语义)。未 flowing 的丢弃不计拥塞。
    pub(crate) fn write_h264(&self, data: Vec<u8>, duration: Duration) -> WriteOutcome {
        if data.is_empty() {
            return WriteOutcome::default();
        }
        let sample = VideoSample {
            data,
            duration,
            enqueued_at: Instant::now(),
        };
        match self.frames.try_send(sample) {
            Ok(()) => WriteOutcome {
                delivered: true,
                dropped: false,
            },
            Err(TrySendError::Full(_)) => {
                if self.feedback.flowing.load(Ordering::Acquire) {
                    self.feedback.record_queue_drop();
                    WriteOutcome {
                        delivered: false,
                        dropped: true,
                    }
                } else {
                    WriteOutcome {
                        delivered: false,
                        dropped: false,
                    }
                }
            }
            Err(TrySendError::Disconnected(_)) => WriteOutcome::default(),
        }
    }
}

// ---------------------------------------------------------------- //
// 事件面(与拆分前同形; 新增 RemoteOffer)
// ---------------------------------------------------------------- //

#[derive(Clone, Debug)]
pub(crate) enum VideoEvent {
    Offer { session_id: String, sdp: String },
    RemoteOffer { session_id: String, sdp: String },
    Connected,
    Disconnected,
    Error { message: String },
}

// ---------------------------------------------------------------- //
// transport 桥
// ---------------------------------------------------------------- //

pub(crate) struct VideoTransport {
    label: String,
    /// viewer 提供的 ICE 配置(Init 时经协议下发引擎)。
    ice_servers: Vec<IceServerSpecJson>,
    /// 引擎 stdin(命令发送); None = 已停。
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    child: Arc<Mutex<Option<Child>>>,
    frames_tx: mpsc::SyncSender<VideoSample>,
    feedback: Arc<VideoFeedback>,
    /// 引擎帧通道端口(Ready 事件写入; 写线程等待)。
    port: Arc<OnceLock<u16>>,
    /// RemoteOffer 的 sdp(RemoteInit 后由桥 reader 填充; manager 轮询等待)。
    remote_offer: Arc<Mutex<Option<String>>>,
    events: Option<mpsc::Receiver<VideoEvent>>,
    /// 停机标志: reader/写线程见到后尽快退出。
    stopped: Arc<AtomicBool>,
    shared: Arc<Mutex<TransportShared>>,
    reader: Option<std::thread::JoinHandle<()>>,
    frame_writer: Option<std::thread::JoinHandle<()>>,
    /// 生命周期接管权(初始 false): 仅首个 Drop 执行 kill/join;
    /// 引用克隆(manager 锁外等待用)的 Drop 直接跳过。
    owner: Arc<AtomicBool>,
}

impl VideoTransport {
    pub(crate) fn start(&self, session_id: &str) -> Result<(), String> {
        if let Ok(mut guard) = self.shared.lock() {
            guard.session_id = Some(session_id.to_string());
        }
        self.send_command(&VideoCommand::Init {
            v: VIDEO_PROTOCOL_VERSION,
            session_id: session_id.to_string(),
            label: self.label.clone(),
            ice_servers: self.ice_servers.clone(),
        })
    }

    pub(crate) fn set_answer(&self, sdp: String) -> Result<(), String> {
        let session_id = self
            .current_session_id()
            .unwrap_or_else(|| "unknown".to_string());
        self.send_command(&VideoCommand::Answer {
            v: VIDEO_PROTOCOL_VERSION,
            session_id,
            sdp,
        })
    }

    pub(crate) fn writer(&self) -> VideoWriter {
        VideoWriter {
            frames: self.frames_tx.clone(),
            feedback: Arc::clone(&self.feedback),
        }
    }

    /// 本 transport 的队列与发送反馈(采集开始前即可组装自适应控制器)。
    pub(crate) fn feedback(&self) -> Option<Arc<VideoFeedback>> {
        Some(Arc::clone(&self.feedback))
    }

    pub(crate) fn take_events(&mut self) -> Result<mpsc::Receiver<VideoEvent>, String> {
        self.events
            .take()
            .ok_or_else(|| "视频传输事件已经被接管".to_string())
    }

    /// remote viewer 通道: 发起 RemoteInit 并等待远端 offer(桌面共享控制端接入时用)。
    pub(crate) fn start_remote_viewer(&self, session_id: &str) -> Result<(), String> {
        self.send_command(&VideoCommand::RemoteInit {
            v: VIDEO_PROTOCOL_VERSION,
            session_id: session_id.to_string(),
            ice_servers: Vec::new(),
        })
    }

    pub(crate) fn set_remote_answer(&self, session_id: &str, sdp: String) -> Result<(), String> {
        self.send_command(&VideoCommand::RemoteAnswer {
            v: VIDEO_PROTOCOL_VERSION,
            session_id: session_id.to_string(),
            sdp,
        })
    }

    pub(crate) fn stop_remote_viewer(&self, session_id: &str) -> Result<(), String> {
        self.send_command(&VideoCommand::RemoteStop {
            v: VIDEO_PROTOCOL_VERSION,
            session_id: session_id.to_string(),
        })
    }

    /// 等待远端 offer(桥 reader 收到 RemoteOffer 后填充; 超时返回错误文案)。
    pub(crate) fn wait_remote_offer(&self, timeout: Duration) -> Result<String, String> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(sdp) = self
                .remote_offer
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
            {
                return Ok(sdp);
            }
            if self.stopped.load(Ordering::Acquire) {
                return Err("视频引擎已停止".into());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("等待远程投屏 WebRTC offer 超时".into());
            }
            std::thread::sleep(Duration::from_millis(30).min(remaining));
        }
    }

    fn current_session_id(&self) -> Option<String> {
        self.shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .session_id
            .clone()
    }

    fn send_command(&self, command: &VideoCommand) -> Result<(), String> {
        let mut guard = self
            .stdin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(stdin) = guard.as_mut() else {
            return Err("视频引擎已停止".into());
        };
        let payload = match serde_json::to_vec(command) {
            Ok(payload) => payload,
            Err(error) => return Err(format!("视频命令序列化失败: {error}")),
        };
        if stdin.write_all(&payload).is_err() || stdin.write_all(b"\n").is_err() {
            *guard = None;
            return Err("视频引擎命令通道已断开".into());
        }
        stdin.flush().map_err(|error| format!("视频命令发送失败: {error}"))
    }
}

impl Clone for VideoTransport {
    /// 引用克隆: 共享底层句柄与状态, events/线程句柄不接管(None),
    /// Drop 不触发停机 —— 仅用于持锁外等待/调用 &self 方法。
    fn clone(&self) -> Self {
        Self {
            label: self.label.clone(),
            ice_servers: self.ice_servers.clone(),
            stdin: Arc::clone(&self.stdin),
            child: Arc::clone(&self.child),
            frames_tx: self.frames_tx.clone(),
            feedback: Arc::clone(&self.feedback),
            port: Arc::clone(&self.port),
            remote_offer: Arc::clone(&self.remote_offer),
            events: None,
            stopped: Arc::clone(&self.stopped),
            shared: Arc::clone(&self.shared),
            reader: None,
            frame_writer: None,
            owner: Arc::clone(&self.owner),
        }
    }
}

impl Drop for VideoTransport {
    fn drop(&mut self) {
        // 引用克隆不接管生命周期(首次 Drop 抢到 owner=false 才清理)。
        if self.owner.swap(true, Ordering::AcqRel) {
            return;
        }
        self.stopped.store(true, Ordering::Release);
        // 优雅停止: 发 Stop → 宽限 → kill(引擎挂死兜底) → 收尸防僵尸。
        let _ = self.send_command(&VideoCommand::Stop {
            v: VIDEO_PROTOCOL_VERSION,
        });
        std::thread::sleep(STOP_GRACE);
        if let Some(mut child) = self
            .child
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = self.stdin.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        if let Some(frame_writer) = self.frame_writer.take() {
            let _ = frame_writer.join();
        }
    }
}

/// 桥内会话状态: 最近一次 start 携带的 session_id(Answer/Remote 命令回用)。
struct TransportShared {
    session_id: Option<String>,
}

/// spawn 引擎进程并组装桥(reader/写线程)。
pub(crate) fn spawn(label: String) -> Result<VideoTransport, String> {
    spawn_with_ice(label, Vec::new())
}

pub(crate) fn spawn_with_ice(
    label: String,
    ice_servers: Vec<IceServerSpec>,
) -> Result<VideoTransport, String> {
    // 能力包懒加载: 引擎缺失时首用自动下载(与桌面共享链路同一获取路径)。
    let engine = crate::engine_pack::ensure_engine_resolved()
        .map_err(|error| format!("投屏引擎未就绪: {error}"))?;
    let ice_json: Vec<IceServerSpecJson> = ice_servers
        .iter()
        .map(|server| IceServerSpecJson {
            urls: server.urls.clone(),
            username: server.username.clone(),
            credential: server.credential.clone(),
        })
        .collect();

    let mut child = Command::new(engine)
        .arg("--video-host")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("启动投屏引擎失败: {error}"))?;
    let stdin = child.stdin.take().ok_or("引擎 stdin 不可用")?;
    let stdout = child.stdout.take().ok_or("引擎 stdout 不可用")?;
    let stderr = child.stderr.take();
    let child = Arc::new(Mutex::new(Some(child)));

    let (frames_tx, frames_rx) = mpsc::sync_channel::<VideoSample>(FRAME_QUEUE_CAPACITY);
    let (event_tx, event_rx) = mpsc::sync_channel::<VideoEvent>(EVENT_CAPACITY);
    let feedback = Arc::new(VideoFeedback::default());
    let port: Arc<OnceLock<u16>> = Arc::new(OnceLock::new());
    let remote_offer: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let shared = Arc::new(Mutex::new(TransportShared { session_id: None }));
    let stopped = Arc::new(AtomicBool::new(false));
    let owner = Arc::new(AtomicBool::new(false));

    // stderr 排空线程(防管道满阻塞引擎)。
    if let Some(stderr) = stderr {
        std::thread::Builder::new()
            .name("mirror-engine-stderr".into())
            .spawn(move || {
                let mut reader = BufReader::new(stderr);
                let mut line = Vec::new();
                loop {
                    line.clear();
                    match reader.read_until(b'\n', &mut line) {
                        Ok(0) | Err(_) => return,
                        Ok(_) => {}
                    }
                }
            })
            .map_err(|error| format!("引擎 stderr 线程启动失败: {error}"))?;
    }

    let reader = spawn_event_reader(
        stdout,
        event_tx.clone(),
        Arc::clone(&feedback),
        Arc::clone(&port),
        Arc::clone(&remote_offer),
        Arc::clone(&shared),
        Arc::clone(&stopped),
    )?;
    let frame_writer = spawn_frame_writer(
        frames_rx,
        Arc::clone(&port),
        Arc::clone(&feedback),
        Arc::clone(&stopped),
    )?;

    Ok(VideoTransport {
        label,
        ice_servers: ice_json,
        stdin: Arc::new(Mutex::new(Some(stdin))),
        child,
        frames_tx,
        feedback,
        port,
        remote_offer,
        events: Some(event_rx),
        stopped,
        shared,
        reader: Some(reader),
        frame_writer: Some(frame_writer),
        owner,
    })
}

/// stdout 桥: 引擎事件 → VideoEvent / feedback 更新 / 端口登记。
#[allow(clippy::too_many_arguments)]
fn spawn_event_reader(
    stdout: ChildStdinReader,
    event_tx: mpsc::SyncSender<VideoEvent>,

    feedback: Arc<VideoFeedback>,
    port: Arc<OnceLock<u16>>,
    remote_offer: Arc<Mutex<Option<String>>>,
    shared: Arc<Mutex<TransportShared>>,
    stopped: Arc<AtomicBool>,
) -> Result<std::thread::JoinHandle<()>, String> {
    std::thread::Builder::new()
        .name("mirror-engine-reader".into())
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            loop {
                if stopped.load(Ordering::Acquire) {
                    return;
                }
                line.clear();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => break, // 引擎退出
                    Ok(n) if n > crate::protocol::video_protocol::MAX_VIDEO_LINE => {
                        let _ = event_tx.send(VideoEvent::Error {
                            message: "视频引擎控制行超限".into(),
                        });
                        break;
                    }
                    Ok(_) => {}
                }
                let Ok(message) = serde_json::from_slice::<VideoEventMsg>(&line) else {
                    continue;
                };
                match message {
                    VideoEventMsg::Ready { port: value, .. } => {
                        let _ = port.set(value);
                    }
                    VideoEventMsg::Offer { session_id, sdp, .. } => {
                        if let Ok(mut guard) = shared.lock() {
                            guard.session_id = Some(session_id.clone());
                        }
                        if event_tx
                            .send(VideoEvent::Offer { session_id, sdp })
                            .is_err()
                        {
                            return;
                        }
                    }
                    VideoEventMsg::RemoteOffer { session_id, sdp, .. } => {
                        if let Ok(mut guard) = remote_offer.lock() {
                            *guard = Some(sdp.clone());
                        }
                        if event_tx
                            .send(VideoEvent::RemoteOffer { session_id, sdp })
                            .is_err()
                        {
                            return;
                        }
                    }
                    VideoEventMsg::Connected { peer, .. } => {
                        if peer == "local"
                            && event_tx.send(VideoEvent::Connected).is_err()
                        {
                            return;
                        }
                    }
                    VideoEventMsg::Disconnected { peer, .. } => {
                        if peer == "local" {
                            feedback.set_flowing(false);
                            if event_tx.send(VideoEvent::Disconnected).is_err() {
                                return;
                            }
                        }
                    }
                    VideoEventMsg::Feedback {
                        flowing,
                        frames_sent,
                        bytes_sent,
                        queue_drops,
                        write_errors,
                        queue_wait_us,
                        send_time_us,
                        ..
                    } => {
                        feedback.apply_engine_report(EngineReport {
                            flowing,
                            frames_sent,
                            bytes_sent,
                            queue_drops,
                            write_errors,
                            queue_wait_us,
                            send_time_us,
                        });
                    }
                    VideoEventMsg::Error { message, .. } => {
                        if event_tx
                            .send(VideoEvent::Error { message })
                            .is_err()
                        {
                            return;
                        }
                    }
                    VideoEventMsg::Exiting { .. } => return,
                }
            }
            // 引擎 EOF: 会话收敛为断开(状态机既有路径)。
            feedback.set_flowing(false);
            stopped.store(true, Ordering::Release);
            let _ = event_tx.send(VideoEvent::Disconnected);
        })
        .map_err(|error| format!("引擎事件线程启动失败: {error}"))
}

type ChildStdinReader = std::process::ChildStdout;

/// 帧写线程: 队列 → TCP(等 Ready 端口) → length-prefix 帧流。
/// 写失败/断链: 记 write_error 后退出(队列关闭, write_h264 转 Closed 语义)。
fn spawn_frame_writer(
    frames_rx: mpsc::Receiver<VideoSample>,
    port: Arc<OnceLock<u16>>,
    feedback: Arc<VideoFeedback>,
    stopped: Arc<AtomicBool>,
) -> Result<std::thread::JoinHandle<()>, String> {
    std::thread::Builder::new()
        .name("mirror-engine-frames".into())
        .spawn(move || {
            // 等端口(Init → Ready); 超时按无通道退出。
            let deadline = Instant::now() + Duration::from_secs(10);
            let port_value = loop {
                if let Some(value) = port.get() {
                    break *value;
                }
                if stopped.load(Ordering::Acquire) || Instant::now() > deadline {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            };
            let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port_value)) else {
                feedback.record_write_error();
                feedback.set_flowing(false);
                return;
            };
            let _ = stream.set_nodelay(true);
            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
            while !stopped.load(Ordering::Acquire) {
                let Ok(sample) = frames_rx.recv_timeout(Duration::from_secs(1)) else {
                    continue;
                };
                let queue_wait = sample.enqueued_at.elapsed().as_micros() as u64;
                feedback.record_queue_wait(queue_wait);
                let total_len = FRAME_HEADER_LEN + sample.data.len();
                if total_len > MAX_FRAME_BYTES {
                    feedback.record_queue_drop();
                    continue;
                }
                let mut header = [0u8; FRAME_HEADER_LEN];
                header[0..4].copy_from_slice(&(total_len as u32).to_le_bytes());
                header[4] = FRAME_KIND_VIDEO;
                let duration_us = sample.duration.as_micros() as u64;
                header[5..13].copy_from_slice(&duration_us.to_le_bytes());
                let mut frame = Vec::with_capacity(total_len);
                frame.extend_from_slice(&header);
                frame.extend_from_slice(&sample.data);
                if stream.write_all(&frame).is_err() {
                    feedback.record_write_error();
                    feedback.set_flowing(false);
                    return;
                }
            }
        })
        .map_err(|error| format!("帧写线程启动失败: {error}"))
}

#[cfg(test)]
mod bridge_tests {
    use super::*;

    /// 桥端到端(#[ignore]: 需要引擎二进制):
    ///   CCFLASH_ENGINE_PATH=<engine> cargo test -p wlan-flash-transfer-tauri \
    ///     --lib -- --ignored mirror_bridge_
    /// 覆盖: spawn 引擎 → Init → offer → TCP 帧写入(delivered) → 无效 answer 报错 → drop 清理。
    #[test]
    #[ignore]
    fn mirror_bridge_spawns_engine_and_exchanges_offer() {
        if std::env::var_os("CCFLASH_ENGINE_PATH").is_none() {
            panic!("请设置 CCFLASH_ENGINE_PATH=<ccflash-engine 二进制> 再跑本测试");
        }
        // dev 覆盖路径不走安装标记, data_dir 给临时目录即可满足初始化断言。
        crate::engine_pack::set_data_dir(std::env::temp_dir());
        let mut transport = spawn("bridge smoke".into()).expect("spawn 引擎桥");
        transport.start("bridge-smoke-1").expect("init 会话");
        let events = transport.take_events().expect("take events");
        let offer = wait_offer(&events, "bridge-smoke-1");
        assert!(offer.starts_with("v=0"), "offer 应为 SDP");

        // 帧写入: 引擎在 offer 后才连接 TCP, 此刻队列暂存 → delivered
        let writer = transport.writer();
        let frame = vec![0u8, 0, 0, 1, 0x65].into_iter().chain(std::iter::repeat(0u8).take(500)).collect::<Vec<_>>();
        let outcome = writer.write_h264(frame, Duration::from_millis(33));
        assert!(outcome.delivered, "帧应入队: {outcome:?}");

        // 无效 answer → 引擎报错 → Error 事件
        let _ = transport.set_answer("garbage".into());
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_error = false;
        while Instant::now() < deadline {
            match events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(VideoEvent::Error { .. }) => { saw_error = true; break; }
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        assert!(saw_error, "无效 answer 应产生 Error 事件");

        // Drop: 优雅停机(kill 兜底), 不悬挂
        drop(transport);
    }

    fn wait_offer(events: &std::sync::mpsc::Receiver<VideoEvent>, session_id: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let remain = deadline.saturating_duration_since(Instant::now());
            match events.recv_timeout(remain) {
                Ok(VideoEvent::Offer { session_id: sid, sdp }) if sid == session_id => return sdp,
                Ok(VideoEvent::Error { message }) => panic!("引擎报错: {message}"),
                Ok(_) => continue,
                Err(error) => panic!("等待 offer 失败: {error}"),
            }
        }
    }
}
