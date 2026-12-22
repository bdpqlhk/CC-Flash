use bytes::Bytes;
use rtc::media::Sample;
use rtc::peer_connection::configuration::media_engine::MIME_TYPE_H264;
use rtc::rtp_transceiver::rtp_sender::{
    RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters, RTCRtpEncodingParameters,
    RtpCodecKind,
};
use rtc::rtp_transceiver::PayloadType;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::sync::{mpsc as std_mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use webrtc::data_channel::{DataChannel, DataChannelEvent};
use webrtc::media_stream::track_local::static_sample::TrackLocalStaticSample;
use webrtc::media_stream::track_local::TrackLocal;
use webrtc::media_stream::MediaStreamTrack;
use webrtc::peer_connection::{
    PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCConfigurationBuilder,
    RTCIceGatheringState, RTCPeerConnectionState, RTCSessionDescription,
};

const VIDEO_PAYLOAD_TYPE: PayloadType = 102;
const GATHER_TIMEOUT: Duration = Duration::from_secs(6);
const TRANSPORT_EVENT_CAPACITY: usize = 256;
const MEDIA_QUEUE_CAPACITY: usize = 8;
const INPUT_QUEUE_CAPACITY: usize = 256;

type InputQueue = Arc<Mutex<VecDeque<(bool, Vec<u8>)>>>;

#[derive(Debug)]
pub(crate) enum TransportCommand {
    Start { session_id: String },
    BrowserAnswer { sdp: String },
    Stop,
}

#[derive(Debug)]
pub(crate) enum TransportEvent {
    Offer { session_id: String, sdp: String },
    Connected,
    Disconnected { reason: String },
    Error { message: String },
}

pub(crate) struct WebRtcHandle {
    tx: mpsc::UnboundedSender<TransportCommand>,
    media_tx: mpsc::Sender<(Vec<u8>, Duration)>,
    pub(crate) events: std_mpsc::Receiver<TransportEvent>,
    queued_inputs: InputQueue,
    /// 慢消费者队列满导致的丢帧计数(深检 P2-43): 丢的是码流中段 P 帧,
    /// 调用方须据此强制下一帧为 IDR, 否则 viewer 花屏最长持续到周期性 IDR(2s)。
    dropped_frames: AtomicU64,
    thread: Option<JoinHandle<()>>,
}

impl WebRtcHandle {
    pub(crate) fn start(&self, session_id: &str) -> Result<(), String> {
        self_send(
            &self.tx,
            TransportCommand::Start {
                session_id: session_id.to_string(),
            },
        )
    }

    pub(crate) fn set_browser_answer(&self, sdp: String) -> Result<(), String> {
        self_send(&self.tx, TransportCommand::BrowserAnswer { sdp })
    }

    /// Ok(true)=已入队; Ok(false)=队列满被丢弃(深检 P2-43): 调用方应随后强制
    /// 关键帧, 把慢消费者花屏窗口从"至下一个周期 IDR(≤2s)"缩到"下一帧"。
    pub(crate) fn write_h264(&self, data: Vec<u8>, duration: Duration) -> Result<bool, String> {
        match self.media_tx.try_send((data, duration)) {
            Ok(()) => Ok(true),
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.dropped_frames.fetch_add(1, Ordering::Relaxed);
                Ok(false)
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Err("WebRTC 媒体队列已关闭".to_string()),
        }
    }

    /// 累计队列满丢帧数(诊断用)。
    pub(crate) fn dropped_frames(&self) -> u64 {
        self.dropped_frames.load(Ordering::Relaxed)
    }

    pub(crate) fn stop(&self) {
        let _ = self.tx.send(TransportCommand::Stop);
    }

    pub(crate) fn drain_inputs(&self, max: usize) -> Vec<Vec<u8>> {
        let mut queue = self
            .queued_inputs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let count = max.min(queue.len());
        queue.drain(..count).map(|(_, data)| data).collect()
    }
}

impl Drop for WebRtcHandle {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            drop(thread);
        }
    }
}

pub(crate) fn spawn() -> Result<WebRtcHandle, String> {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (media_tx, media_rx) = mpsc::channel(MEDIA_QUEUE_CAPACITY);
    let (event_tx, event_rx) = std_mpsc::sync_channel(TRANSPORT_EVENT_CAPACITY);
    let queued_inputs: InputQueue =
        Arc::new(Mutex::new(VecDeque::with_capacity(INPUT_QUEUE_CAPACITY)));
    let handler_inputs = Arc::clone(&queued_inputs);
    let thread = thread::Builder::new()
        .name("share-webrtc".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = event_tx.send(TransportEvent::Error {
                        message: format!("创建 WebRTC runtime 失败: {error}"),
                    });
                    return;
                }
            };
            runtime.block_on(async move {
                if let Err(error) =
                    transport_loop(cmd_rx, media_rx, event_tx.clone(), handler_inputs).await
                {
                    let _ = event_tx.send(TransportEvent::Error { message: error });
                }
            });
        })
        .map_err(|error| format!("启动 WebRTC 线程失败: {error}"))?;
    Ok(WebRtcHandle {
        tx: cmd_tx,
        media_tx,
        events: event_rx,
        queued_inputs,
        dropped_frames: AtomicU64::new(0),
        thread: Some(thread),
    })
}

fn self_send(
    tx: &mpsc::UnboundedSender<TransportCommand>,
    command: TransportCommand,
) -> Result<(), String> {
    tx.send(command)
        .map_err(|_| "WebRTC 传输线程已停止".to_string())
}

#[derive(Clone)]
struct Handler {
    gather_tx: mpsc::UnboundedSender<()>,
    state_tx: mpsc::UnboundedSender<RTCPeerConnectionState>,
    queued_inputs: InputQueue,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            let _ = self.gather_tx.send(());
        }
    }

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        let _ = self.state_tx.send(state);
    }

    async fn on_data_channel(&self, data_channel: Arc<dyn DataChannel>) {
        let queued_inputs = Arc::clone(&self.queued_inputs);
        tokio::spawn(async move {
            let label = data_channel.label().await.unwrap_or_default();
            if label == "cc-control" {
                spawn_data_channel_listener(data_channel, queued_inputs);
            }
        });
    }
}

async fn transport_loop(
    mut commands: mpsc::UnboundedReceiver<TransportCommand>,
    mut media_commands: mpsc::Receiver<(Vec<u8>, Duration)>,
    event_tx: std_mpsc::SyncSender<TransportEvent>,
    queued_inputs: InputQueue,
) -> Result<(), String> {
    let first = commands
        .recv()
        .await
        .ok_or_else(|| "WebRTC 命令通道已关闭".to_string())?;
    let session_id = match first {
        TransportCommand::Start { session_id } => session_id,
        TransportCommand::Stop => return Ok(()),
        _ => return Err("WebRTC 必须先收到 Start".into()),
    };

    let mut media_engine = webrtc::peer_connection::MediaEngine::default();
    let video_codec = RTCRtpCodecParameters {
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
        .register_codec(video_codec.clone(), RtpCodecKind::Video)
        .map_err(|error| format!("注册 H.264 codec 失败: {error}"))?;
    let registry = webrtc::peer_connection::register_default_interceptors(
        webrtc::peer_connection::Registry::new(),
        &mut media_engine,
    )
    .map_err(|error| format!("初始化 WebRTC interceptor 失败: {error}"))?;
    let (gather_tx, mut gather_rx) = mpsc::unbounded_channel();
    let (state_tx, mut state_rx) = mpsc::unbounded_channel();
    let handler = Arc::new(Handler {
        gather_tx,
        state_tx,
        queued_inputs: Arc::clone(&queued_inputs),
    });
    let config = RTCConfigurationBuilder::new().build();
    let pc = PeerConnectionBuilder::new()
        .with_configuration(config)
        .with_media_engine(media_engine)
        .with_interceptor_registry(registry)
        .with_handler(handler)
        .with_udp_addrs(vec!["0.0.0.0:0".to_string()])
        .build()
        .await
        .map_err(|error| format!("创建 PeerConnection 失败: {error}"))?;

    let mut ssrc_bytes = [0u8; 4];
    crate::media::fill_random(&mut ssrc_bytes);
    let ssrc = u32::from_le_bytes(ssrc_bytes);
    let stream_id = format!("ccflash-{session_id}");
    let track = Arc::new(
        TrackLocalStaticSample::new(
            Instant::now(),
            MediaStreamTrack::new(
                stream_id.clone(),
                format!("{stream_id}-video"),
                "CC Flash Desktop".into(),
                RtpCodecKind::Video,
                vec![RTCRtpEncodingParameters {
                    rtp_coding_parameters: RTCRtpCodingParameters {
                        ssrc: Some(ssrc),
                        ..Default::default()
                    },
                    codec: video_codec.rtp_codec.clone(),
                    ..Default::default()
                }],
            ),
        )
        .map_err(|error| format!("创建本地视频轨道失败: {error}"))?,
    );
    let sender = pc
        .add_track(track.clone() as Arc<dyn TrackLocal>)
        .await
        .map_err(|error| format!("添加视频轨道失败: {error}"))?;
    let control = pc
        .create_data_channel("cc-control", None)
        .await
        .map_err(|error| format!("创建控制 DataChannel 失败: {error}"))?;
    spawn_data_channel_listener(control, queued_inputs);

    let offer = pc
        .create_offer(None)
        .await
        .map_err(|error| format!("创建 SDP offer 失败: {error}"))?;
    pc.set_local_description(offer)
        .await
        .map_err(|error| format!("应用本地 SDP 失败: {error}"))?;
    let _ = tokio::time::timeout(GATHER_TIMEOUT, gather_rx.recv()).await;
    let local = pc
        .local_description()
        .await
        .ok_or_else(|| "无法获取本地 SDP".to_string())?;
    event_tx
        .send(TransportEvent::Offer {
            session_id: session_id.clone(),
            sdp: local.sdp,
        })
        .map_err(|_| "WebRTC 事件接收端已关闭".to_string())?;

    let mut connected = false;
    let mut media_open = true;
    let mut payload_type: Option<PayloadType> = None;
    loop {
        tokio::select! {
            command = commands.recv() => {
                match command {
                    Some(TransportCommand::BrowserAnswer { sdp }) => {
                        // 解析/应用失败不杀传输线程(深检 P2-50): 与 video 路径同语义 ——
                        // 上报 Error 交给主进程退避重建; `?` 会让 handle 残留死 transport。
                        let applied = async {
                            let answer = RTCSessionDescription::answer(sdp)
                                .map_err(|error| format!("WebRTC answer 无效: {error}"))?;
                            pc.set_remote_description(answer)
                                .await
                                .map_err(|error| format!("应用浏览器 answer 失败: {error}"))
                        }
                        .await;
                        if let Err(message) = applied {
                            let _ = event_tx.send(TransportEvent::Error { message });
                        }
                    }
                    Some(TransportCommand::Stop) | None => {
                        let _ = pc.close().await;
                        return Ok(());
                    }
                    Some(TransportCommand::Start { .. }) => {}
                }
            }
            media = media_commands.recv(), if media_open => {
                let Some((data, duration)) = media else {
                    media_open = false;
                    continue;
                };
                if !connected {
                    continue;
                }
                if payload_type.is_none() {
                    payload_type = sender
                        .get_parameters()
                        .await
                        .map_err(|error| format!("读取协商 codec 失败: {error}"))?
                        .rtp_parameters
                        .codecs
                        .first()
                        .map(|codec| codec.payload_type);
                }
                let pt = payload_type.ok_or_else(|| "H.264 payload type 未协商".to_string())?;
                // write_sample 无超时会卡死整个 transport 任务(遍2 低-8): 媒体通道
                // 挂死时命令/连接状态分支都得不到轮询, stop 也停不掉。限时 2s,
                // 超时按断连处理并上报(宿主据此走 webrtc-disconnected 重建)。
                let sample = Sample {
                    data: Bytes::from(data),
                    duration,
                    ..Sample::new(Instant::now())
                };
                if tokio::time::timeout(
                    Duration::from_secs(2),
                    track.sample_writer(ssrc, pt).write_sample(&sample),
                )
                .await
                .is_err()
                {
                    connected = false;
                    let _ = event_tx.send(TransportEvent::Disconnected {
                        reason: "write-sample-timeout".into(),
                    });
                    continue;
                }
            }
            state = state_rx.recv() => {
                match state {
                    Some(RTCPeerConnectionState::Connected) => {
                        connected = true;
                        let _ = event_tx.send(TransportEvent::Connected);
                    }
                    Some(RTCPeerConnectionState::Failed | RTCPeerConnectionState::Disconnected | RTCPeerConnectionState::Closed) => {
                        connected = false;
                        let _ = event_tx.send(TransportEvent::Disconnected {
                            reason: "peer-connection-state".into(),
                        });
                    }
                    _ => {}
                }
            }
        }
    }
}

fn spawn_data_channel_listener(data_channel: Arc<dyn DataChannel>, queued_inputs: InputQueue) {
    tokio::spawn(async move {
        while let Some(event) = data_channel.poll().await {
            if let DataChannelEvent::OnMessage(message) = event {
                if message.is_string
                    && !message.data.is_empty()
                    && message.data.len() <= super::input_gate::MAX_INPUT_MESSAGE_BYTES
                {
                    enqueue_input(&queued_inputs, message.data.to_vec());
                }
            }
        }
    });
}

fn enqueue_input(queue: &InputQueue, data: Vec<u8>) {
    let critical = super::input_gate::wire_input_is_critical(&data);
    let mut queue = queue
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if queue.len() >= INPUT_QUEUE_CAPACITY {
        if let Some(index) = queue.iter().position(|(is_critical, _)| !is_critical) {
            queue.remove(index);
        } else if !critical {
            return;
        } else {
            queue.pop_front();
        }
    }
    queue.push_back((critical, data));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pointer_move(seq: u64) -> Vec<u8> {
        format!(
            r#"{{"v":5,"type":"input","epoch":1,"seq":{seq},"event":{{"type":"pointer-move","x":0.5,"y":0.5}}}}"#
        )
        .into_bytes()
    }

    #[test]
    fn input_queue_preserves_key_release_under_pointer_backpressure() {
        let queue: InputQueue = Arc::new(Mutex::new(VecDeque::new()));
        for seq in 1..=INPUT_QUEUE_CAPACITY as u64 {
            enqueue_input(&queue, pointer_move(seq));
        }
        let release = br#"{"v":5,"type":"input","epoch":1,"seq":999,"event":{"type":"key","code":"KeyA","down":false}}"#.to_vec();
        enqueue_input(&queue, release.clone());
        let guarded = queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(guarded.len(), INPUT_QUEUE_CAPACITY);
        assert!(guarded
            .iter()
            .any(|(critical, data)| *critical && data == &release));
        assert!(
            guarded.iter().filter(|(critical, _)| !*critical).count() == INPUT_QUEUE_CAPACITY - 1
        );
    }

    #[test]
    fn input_queue_drops_only_noncritical_messages_when_full_of_releases() {
        let queue: InputQueue = Arc::new(Mutex::new(VecDeque::new()));
        let release = |seq: u64| {
            format!(
                r#"{{"v":5,"type":"input","epoch":1,"seq":{seq},"event":{{"type":"key","code":"KeyA","down":false}}}}"#
            )
            .into_bytes()
        };
        for seq in 1..=INPUT_QUEUE_CAPACITY as u64 {
            enqueue_input(&queue, release(seq));
        }
        enqueue_input(&queue, pointer_move(999));
        let guarded = queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(guarded.len(), INPUT_QUEUE_CAPACITY);
        assert!(guarded.iter().all(|(critical, _)| *critical));
    }
}
