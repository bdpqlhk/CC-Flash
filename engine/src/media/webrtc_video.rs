//! 进程内 WebRTC H.264 推流实现(由 video_host 外壳驱动; 按进程组合存在结构性死代码)。
#![allow(dead_code)]

use bytes::Bytes;
use rtc::media::Sample;
use rtc::peer_connection::configuration::media_engine::MIME_TYPE_H264;
use rtc::rtp_transceiver::rtp_sender::{
    RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters, RTCRtpEncodingParameters,
    RtpCodecKind,
};
use rtc::rtp_transceiver::PayloadType;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use webrtc::media_stream::track_local::static_sample::TrackLocalStaticSample;
use webrtc::media_stream::track_local::TrackLocal;
use webrtc::media_stream::MediaStreamTrack;
use webrtc::peer_connection::{
    PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCConfigurationBuilder,
    RTCIceGatheringState, RTCPeerConnectionState, RTCSessionDescription,
};

const VIDEO_PAYLOAD_TYPE: PayloadType = 102;
const GATHER_TIMEOUT: Duration = Duration::from_secs(6);
const SETUP_TIMEOUT: Duration = Duration::from_secs(6);
const NEGOTIATION_TIMEOUT: Duration = Duration::from_secs(5);
const SAMPLE_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const EVENT_CAPACITY: usize = 64;
const SAMPLE_CAPACITY: usize = 4;
const EWMA_WEIGHT: u64 = 4;

#[derive(Debug)]
enum Command {
    Start(String),
    Answer(String),
    Stop,
}

#[derive(Debug)]
/// ICE 服务器中性描述（urls/username/credential），由调用方（share）填充。
#[derive(Clone)]
pub(crate) struct IceServerSpec {
    pub(crate) urls: Vec<String>,
    pub(crate) username: String,
    pub(crate) credential: String,
}

pub(crate) struct VideoSample {
    pub(crate) data: Vec<u8>,
    pub(crate) duration: Duration,
    enqueued_at: Instant,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct VideoFeedbackSnapshot {
    pub(crate) flowing: bool,
    pub(crate) frames_sent: u64,
    pub(crate) bytes_sent: u64,
    pub(crate) queue_drops: u64,
    pub(crate) write_errors: u64,
    pub(crate) queue_wait_us: u64,
    pub(crate) send_time_us: u64,
}

/// 每个视频 sink 一份共享反馈，供投屏自适应控制器读取真实的队列与发送耗时。
/// 仅 WebRTC 进入 Connected 后标记 flowing，未连接时积压/丢弃不计入网络质量。
#[derive(Debug, Default)]
pub(crate) struct VideoFeedback {
    flowing: AtomicBool,
    frames_sent: AtomicU64,
    bytes_sent: AtomicU64,
    queue_drops: AtomicU64,
    write_errors: AtomicU64,
    queue_wait_us: AtomicU64,
    send_time_us: AtomicU64,
}

impl VideoFeedback {
    pub(crate) fn set_flowing(&self, flowing: bool) {
        self.flowing.store(flowing, Ordering::Release);
    }

    pub(crate) fn record_queue_drop(&self) {
        self.queue_drops.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_write_error(&self) {
        self.write_errors.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_sent(&self, bytes: usize) {
        self.frames_sent.fetch_add(1, Ordering::Relaxed);
        self.bytes_sent
            .fetch_add(bytes as u64, Ordering::Relaxed);
    }

    pub(crate) fn record_queue_wait(&self, micros: u64) {
        update_ewma(&self.queue_wait_us, micros);
    }

    pub(crate) fn record_send_time(&self, micros: u64) {
        update_ewma(&self.send_time_us, micros);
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

fn update_ewma(slot: &AtomicU64, sample: u64) {
    let previous = slot.load(Ordering::Relaxed);
    let next = if previous == 0 {
        sample
    } else {
        previous
            .saturating_mul(EWMA_WEIGHT - 1)
            .saturating_add(sample)
            / EWMA_WEIGHT
    };
    slot.store(next, Ordering::Relaxed);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WriteOutcome {
    pub(crate) delivered: bool,
    pub(crate) dropped: bool,
}

#[derive(Debug)]
pub(crate) enum VideoEvent {
    Offer { session_id: String, sdp: String },
    Connected,
    Disconnected,
    Error { message: String },
}

#[derive(Clone)]
pub(crate) struct VideoSink {
    samples: mpsc::Sender<VideoSample>,
    feedback: Arc<VideoFeedback>,
}

#[derive(Clone)]
pub(crate) struct VideoWriter {
    sinks: Vec<VideoSink>,
}

impl VideoWriter {
    /// A full queue means the peer is slower than the capture source. Dropping
    /// the newest sample is bounded and avoids building an unbounded latency
    /// tail. The capture loop waits for the next keyframe after a drop.
    pub(crate) fn write_h264(&self, data: Vec<u8>, duration: Duration) -> WriteOutcome {
        if data.is_empty() {
            return WriteOutcome::default();
        }
        let enqueued_at = Instant::now();
        let mut outcome = WriteOutcome::default();
        for sink in &self.sinks {
            let sample = VideoSample {
                data: data.clone(),
                duration,
                enqueued_at,
            };
            match sink.samples.try_send(sample) {
                Ok(()) => outcome.delivered = true,
                Err(mpsc::error::TrySendError::Full(_)) => {
                    if sink.feedback.flowing.load(Ordering::Acquire) {
                        sink.feedback.record_queue_drop();
                        outcome.dropped = true;
                    }
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {}
            }
        }
        outcome
    }
}

pub(crate) struct VideoTransport {
    commands: mpsc::UnboundedSender<Command>,
    writer: VideoWriter,
    events: Option<std_mpsc::Receiver<VideoEvent>>,
    thread: Option<JoinHandle<()>>,
}

impl VideoTransport {
    pub(crate) fn start(&self, session_id: &str) -> Result<(), String> {
        self.commands
            .send(Command::Start(session_id.to_string()))
            .map_err(|_| "视频传输线程已停止".to_string())
    }

    pub(crate) fn set_answer(&self, sdp: String) -> Result<(), String> {
        self.commands
            .send(Command::Answer(sdp))
            .map_err(|_| "视频传输线程已停止".to_string())
    }

    pub(crate) fn writer(&self) -> VideoWriter {
        self.writer.clone()
    }

    /// 取本 transport 的 sink（供 remote viewer 扇出合并）。
    pub(crate) fn sink(&self) -> Option<VideoSink> {
        self.writer.sinks.first().cloned()
    }

    /// 生成包含【本机 + 额外 sink】的扇出 writer（remote viewer 场景）。
    /// 必须在帧源启动前调用；本 transport 自身不再持有 writer。
    pub(crate) fn merged_writer_with(&self, extra: &[VideoSink]) -> VideoWriter {
        let mut sinks = self.writer.sinks.clone();
        sinks.extend(extra.iter().cloned());
        VideoWriter { sinks }
    }

    /// 本 transport 的队列与发送反馈（采集开始前可用于组装自适应控制器）。
    pub(crate) fn feedback(&self) -> Option<Arc<VideoFeedback>> {
        self.writer.sinks.first().map(|sink| Arc::clone(&sink.feedback))
    }

    pub(crate) fn take_events(&mut self) -> Result<std_mpsc::Receiver<VideoEvent>, String> {
        self.events
            .take()
            .ok_or_else(|| "视频传输事件已经被接管".to_string())
    }
}

impl Drop for VideoTransport {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(crate) fn spawn(label: String) -> Result<VideoTransport, String> {
    spawn_with_ice(label, Vec::new())
}

/// viewer 可以传入 ICE 配置；局域网模式使用空列表建立直连。
pub(crate) fn spawn_with_ice(
    label: String,
    ice_servers: Vec<IceServerSpec>,
) -> Result<VideoTransport, String> {
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    let (sample_tx, sample_rx) = mpsc::channel(SAMPLE_CAPACITY);
    let feedback = Arc::new(VideoFeedback::default());
    let transport_feedback = Arc::clone(&feedback);
    let (event_tx, event_rx) = std_mpsc::sync_channel(EVENT_CAPACITY);
    let thread = thread::Builder::new()
        .name("phone-mirror-webrtc".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = event_tx.send(VideoEvent::Error {
                        message: format!("创建 WebRTC runtime 失败: {error}"),
                    });
                    return;
                }
            };
            runtime.block_on(async move {
                if let Err(error) = transport_loop(
                    command_rx,
                    sample_rx,
                    event_tx.clone(),
                    label,
                    ice_servers,
                    transport_feedback,
                )
                .await
                {
                    let _ = event_tx.try_send(VideoEvent::Error { message: error });
                }
            });
        })
        .map_err(|error| format!("启动 WebRTC 线程失败: {error}"))?;
    Ok(VideoTransport {
        commands: command_tx,
        writer: VideoWriter {
            sinks: vec![VideoSink {
                samples: sample_tx,
                feedback,
            }],
        },
        events: Some(event_rx),
        thread: Some(thread),
    })
}

#[derive(Clone)]
struct Handler {
    gathered: mpsc::UnboundedSender<()>,
    states: mpsc::UnboundedSender<RTCPeerConnectionState>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            let _ = self.gathered.send(());
        }
    }

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        let _ = self.states.send(state);
    }
}

async fn transport_loop(
    mut commands: mpsc::UnboundedReceiver<Command>,
    mut samples: mpsc::Receiver<VideoSample>,
    events: std_mpsc::SyncSender<VideoEvent>,
    label: String,
    ice_servers: Vec<IceServerSpec>,
    feedback: Arc<VideoFeedback>,
) -> Result<(), String> {
    let session_id = match commands.recv().await {
        Some(Command::Start(session_id)) => session_id,
        Some(Command::Stop) | None => return Ok(()),
        Some(Command::Answer(_)) => return Err("WebRTC 必须先建立 offer".into()),
    };
    // 本模块随 phone-mirror 编译(webrtc/rtc 由其 deps 提供), 与 share-webrtc 无关;
    // 原 cfg(feature="share-webrtc") 在 share-v6 关闭组合下导致 376 行引用未定义(既有缺口)。
    let rtc_ice_servers: Vec<rtc::peer_connection::configuration::RTCIceServer> = ice_servers
        .iter()
        .map(|server| rtc::peer_connection::configuration::RTCIceServer {
            urls: server.urls.clone(),
            username: server.username.clone(),
            credential: server.credential.clone(),
        })
        .collect();
    #[cfg(not(feature = "share-webrtc"))]
    let _ = ice_servers;

    let mut media_engine = webrtc::peer_connection::MediaEngine::default();
    let codec = RTCRtpCodecParameters {
        rtp_codec: RTCRtpCodec {
            mime_type: MIME_TYPE_H264.to_owned(),
            clock_rate: 90_000,
            channels: 0,
            sdp_fmtp_line: "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"
                .into(),
            rtcp_feedback: vec![],
        },
        payload_type: VIDEO_PAYLOAD_TYPE,
    };
    media_engine
        .register_codec(codec.clone(), RtpCodecKind::Video)
        .map_err(|error| format!("注册 H.264 codec 失败: {error}"))?;
    let registry = webrtc::peer_connection::register_default_interceptors(
        webrtc::peer_connection::Registry::new(),
        &mut media_engine,
    )
    .map_err(|error| format!("初始化 WebRTC interceptor 失败: {error}"))?;
    let (gather_tx, mut gather_rx) = mpsc::unbounded_channel();
    let (state_tx, mut state_rx) = mpsc::unbounded_channel();
    let peer = tokio::time::timeout(
        SETUP_TIMEOUT,
        PeerConnectionBuilder::new()
            .with_configuration(
                RTCConfigurationBuilder::new()
                    .with_ice_servers(rtc_ice_servers)
                    .build(),
            )
            .with_media_engine(media_engine)
            .with_interceptor_registry(registry)
            .with_handler(Arc::new(Handler {
                gathered: gather_tx,
                states: state_tx,
            }))
            .with_udp_addrs(vec!["0.0.0.0:0".to_string()])
            .build(),
    )
    .await
    .map_err(|_| "创建 PeerConnection 超时".to_string())?
    .map_err(|error| format!("创建 PeerConnection 失败: {error}"))?;

    let mut random = [0u8; 4];
    crate::media::fill_random(&mut random);
    let ssrc = u32::from_le_bytes(random);
    let stream_id = format!("ccflash-phone-{session_id}");
    let track = Arc::new(
        TrackLocalStaticSample::new(
            Instant::now(),
            MediaStreamTrack::new(
                stream_id.clone(),
                format!("{stream_id}-video"),
                label,
                RtpCodecKind::Video,
                vec![RTCRtpEncodingParameters {
                    rtp_coding_parameters: RTCRtpCodingParameters {
                        ssrc: Some(ssrc),
                        ..Default::default()
                    },
                    codec: codec.rtp_codec.clone(),
                    ..Default::default()
                }],
            ),
        )
        .map_err(|error| format!("创建手机视频轨道失败: {error}"))?,
    );
    let sender = tokio::time::timeout(
        SETUP_TIMEOUT,
        peer.add_track(track.clone() as Arc<dyn TrackLocal>),
    )
    .await
    .map_err(|_| "添加手机视频轨道超时".to_string())?
    .map_err(|error| format!("添加手机视频轨道失败: {error}"))?;

    let offer = tokio::time::timeout(SETUP_TIMEOUT, peer.create_offer(None))
        .await
        .map_err(|_| "创建手机投屏 SDP offer 超时".to_string())?
        .map_err(|error| format!("创建手机投屏 SDP offer 失败: {error}"))?;
    tokio::time::timeout(SETUP_TIMEOUT, peer.set_local_description(offer))
        .await
        .map_err(|_| "应用手机投屏本地 SDP 超时".to_string())?
        .map_err(|error| format!("应用手机投屏本地 SDP 失败: {error}"))?;
    let _ = tokio::time::timeout(GATHER_TIMEOUT, gather_rx.recv()).await;
    let local = tokio::time::timeout(SETUP_TIMEOUT, peer.local_description())
        .await
        .map_err(|_| "读取手机投屏本地 SDP 超时".to_string())?
        .ok_or_else(|| "无法获取手机投屏本地 SDP".to_string())?;
    // try_send: 主进程停读 stdout(管道满)时阻塞 send 会拖死 transport 线程,
    // 引擎退出悬挂(2027-01-01 深检 P2, Connected/Disconnected 同款残留)
    events
        .try_send(VideoEvent::Offer {
            session_id,
            sdp: local.sdp,
        })
        .map_err(|_| "手机投屏事件接收端已关闭".to_string())?;

    let mut connected = false;
    let mut payload_type: Option<PayloadType> = None;
    loop {
        tokio::select! {
            command = commands.recv() => {
                match command {
                    Some(Command::Answer(sdp)) => {
                        let answer = RTCSessionDescription::answer(sdp)
                            .map_err(|error| format!("手机投屏 answer 无效: {error}"))?;
                        tokio::time::timeout(NEGOTIATION_TIMEOUT, peer.set_remote_description(answer))
                            .await
                            .map_err(|_| "应用手机投屏 answer 超时".to_string())?
                            .map_err(|error| format!("应用手机投屏 answer 失败: {error}"))?;
                    }
                    Some(Command::Stop) | None => {
                        feedback.set_flowing(false);
                        let _ = tokio::time::timeout(CLOSE_TIMEOUT, peer.close()).await;
                        return Ok(());
                    }
                    Some(Command::Start(_)) => {}
                }
            }
            sample = samples.recv(), if connected => {
                let Some(sample) = sample else {
                    feedback.set_flowing(false);
                    let _ = tokio::time::timeout(CLOSE_TIMEOUT, peer.close()).await;
                    return Ok(());
                };
                if payload_type.is_none() {
                    match tokio::time::timeout(NEGOTIATION_TIMEOUT, sender.get_parameters()).await {
                        Ok(Ok(parameters)) => {
                            payload_type = parameters
                                .rtp_parameters
                                .codecs
                                .first()
                                .map(|codec| codec.payload_type);
                        }
                        Ok(Err(_)) | Err(_) => {
                            feedback.record_write_error();
                            continue;
                        }
                    }
                }
                let Some(pt) = payload_type else {
                    feedback.record_write_error();
                    continue;
                };
                let queue_wait_us = sample
                    .enqueued_at
                    .elapsed()
                    .as_micros()
                    .min(u128::from(u64::MAX)) as u64;
                feedback.record_queue_wait(queue_wait_us);
                let bytes = sample.data.len();
                let started = Instant::now();
                let write = tokio::time::timeout(
                    SAMPLE_WRITE_TIMEOUT,
                    track.sample_writer(ssrc, pt).write_sample(&Sample {
                        data: Bytes::from(sample.data),
                        duration: sample.duration,
                        ..Sample::new(Instant::now())
                    }),
                )
                .await;
                feedback.record_send_time(
                    started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64,
                );
                match write {
                    Ok(Ok(())) => feedback.record_sent(bytes),
                    Ok(Err(_)) | Err(_) => feedback.record_write_error(),
                }
            }
            state = state_rx.recv() => {
                match state {
                    Some(RTCPeerConnectionState::Connected) => {
                        connected = true;
                        // 连接前积压的旧帧已失去时效，清空后再开始统计队列等待。
                        while samples.try_recv().is_ok() {}
                        feedback.set_flowing(true);
                        // 诊断事件不阻塞 transport 线程(深检 P2-48): stdout 桥卡死时
                        // 阻塞 send 会连带卡死 Stop 命令消费 → drop join 永等; 满则丢。
                        let _ = events.try_send(VideoEvent::Connected);
                    }
                    Some(RTCPeerConnectionState::Failed | RTCPeerConnectionState::Disconnected | RTCPeerConnectionState::Closed) => {
                        connected = false;
                        feedback.set_flowing(false);
                        let _ = events.try_send(VideoEvent::Disconnected);
                    }
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fanout_writer_delivers_to_both_peers() {
        let (local_tx, mut local_rx) = mpsc::channel(4);
        let (remote_tx, mut remote_rx) = mpsc::channel(4);
        let writer = VideoWriter {
            sinks: vec![
                VideoSink {
                    samples: local_tx,
                    feedback: Arc::new(VideoFeedback::default()),
                },
                VideoSink {
                    samples: remote_tx,
                    feedback: Arc::new(VideoFeedback::default()),
                },
            ],
        };
        let outcome = writer.write_h264(vec![7], Duration::from_millis(33));
        assert!(outcome.delivered);
        assert!(!outcome.dropped);
        assert!(local_rx.try_recv().unwrap().data == vec![7]);
        assert!(remote_rx.try_recv().unwrap().data == vec![7]);
    }

    #[test]
    fn bounded_writer_rejects_after_capacity() {
        let (tx, _rx) = mpsc::channel(1);
        let feedback = Arc::new(VideoFeedback::default());
        let writer = VideoWriter {
            sinks: vec![VideoSink {
                samples: tx,
                feedback: Arc::clone(&feedback),
            }],
        };
        assert!(writer.write_h264(vec![1], Duration::from_millis(33)).delivered);
        let outcome = writer.write_h264(vec![2], Duration::from_millis(33));
        assert!(!outcome.delivered);
        assert!(!outcome.dropped, "not flowing yet: queue backlog must not count");
        assert_eq!(feedback.snapshot().queue_drops, 0);
        assert!(
            !writer
                .write_h264(Vec::new(), Duration::from_millis(33))
                .delivered
        );
    }

    #[test]
    fn flowing_sink_queue_full_counts_drop() {
        let (tx, _rx) = mpsc::channel(1);
        let feedback = Arc::new(VideoFeedback::default());
        feedback.set_flowing(true);
        let writer = VideoWriter {
            sinks: vec![VideoSink {
                samples: tx,
                feedback: Arc::clone(&feedback),
            }],
        };
        assert!(writer.write_h264(vec![1], Duration::from_millis(33)).delivered);
        let outcome = writer.write_h264(vec![2], Duration::from_millis(33));
        assert!(!outcome.delivered);
        assert!(outcome.dropped);
        assert_eq!(feedback.snapshot().queue_drops, 1);
    }

    #[test]
    fn feedback_tracks_send_totals_and_ewma() {
        let feedback = VideoFeedback::default();
        assert_eq!(feedback.snapshot(), VideoFeedbackSnapshot::default());
        feedback.record_sent(1200);
        feedback.record_sent(800);
        feedback.record_queue_wait(400);
        feedback.record_queue_wait(800);
        assert_eq!(feedback.snapshot().queue_wait_us, 500);
        feedback.record_send_time(200);
        feedback.record_send_time(400);
        assert_eq!(feedback.snapshot().send_time_us, 250);
        feedback.record_write_error();
        let snapshot = feedback.snapshot();
        assert_eq!(snapshot.frames_sent, 2);
        assert_eq!(snapshot.bytes_sent, 2000);
        assert_eq!(snapshot.write_errors, 1);
    }
}
