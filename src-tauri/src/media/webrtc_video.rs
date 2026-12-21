use bytes::Bytes;
use rtc::media::Sample;
use rtc::peer_connection::configuration::media_engine::MIME_TYPE_H264;
use rtc::rtp_transceiver::rtp_sender::{
    RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters, RTCRtpEncodingParameters,
    RtpCodecKind,
};
use rtc::rtp_transceiver::PayloadType;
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
}

#[derive(Debug)]
pub(crate) enum VideoEvent {
    Offer { session_id: String, sdp: String },
    Connected,
    Disconnected,
    Error { message: String },
}

#[derive(Clone)]
pub(crate) struct VideoWriter {
    samples: Vec<mpsc::Sender<VideoSample>>,
}

impl VideoWriter {
    /// A full queue means the peer is slower than the capture source. Dropping
    /// the newest sample is bounded and avoids building an unbounded latency
    /// tail. The capture loop waits for the next keyframe after a drop.
    pub(crate) fn write_h264(&self, data: Vec<u8>, duration: Duration) -> bool {
        if data.is_empty() {
            return false;
        }
        let mut delivered = false;
        for tx in &self.samples {
            delivered |= tx.try_send(VideoSample { data: data.clone(), duration }).is_ok();
        }
        delivered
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

    /// 取本 transport 的帧通道（供扇出合并）。
    pub(crate) fn first_tx(&self) -> Option<mpsc::Sender<VideoSample>> {
        self.writer.samples.first().cloned()
    }

    /// 生成包含【本机 + 额外通道】的扇出 writer（远程 viewer 场景）。
    /// 必须在采集启动前调用；本 transport 自身不再持有 writer。
    pub(crate) fn merged_writer_with(
        &self,
        extra: &[mpsc::Sender<VideoSample>],
    ) -> VideoWriter {
        let mut samples = self.writer.samples.clone();
        samples.extend(extra.iter().cloned());
        VideoWriter { samples }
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
                if let Err(error) =
                    transport_loop(command_rx, sample_rx, event_tx.clone(), label, ice_servers).await
                {
                    let _ = event_tx.send(VideoEvent::Error { message: error });
                }
            });
        })
        .map_err(|error| format!("启动 WebRTC 线程失败: {error}"))?;
    Ok(VideoTransport {
        commands: command_tx,
        writer: VideoWriter { samples: vec![sample_tx] },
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
) -> Result<(), String> {
    let session_id = match commands.recv().await {
        Some(Command::Start(session_id)) => session_id,
        Some(Command::Stop) | None => return Ok(()),
        Some(Command::Answer(_)) => return Err("WebRTC 必须先建立 offer".into()),
    };
    #[cfg(feature = "share-webrtc")]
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
    crate::server::fill_random(&mut random);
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
    events
        .send(VideoEvent::Offer {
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
                        let _ = tokio::time::timeout(CLOSE_TIMEOUT, peer.close()).await;
                        return Ok(());
                    }
                    Some(Command::Start(_)) => {}
                }
            }
            sample = samples.recv(), if connected => {
                let Some(sample) = sample else {
                    let _ = tokio::time::timeout(CLOSE_TIMEOUT, peer.close()).await;
                    return Ok(());
                };
                if payload_type.is_none() {
                    payload_type = tokio::time::timeout(NEGOTIATION_TIMEOUT, sender.get_parameters())
                        .await
                        .map_err(|_| "读取手机投屏 codec 超时".to_string())?
                        .map_err(|error| format!("读取手机投屏 codec 失败: {error}"))?
                        .rtp_parameters
                        .codecs
                        .first()
                        .map(|codec| codec.payload_type);
                }
                let pt = payload_type.ok_or_else(|| "手机投屏 H.264 payload type 未协商".to_string())?;
                tokio::time::timeout(
                    SAMPLE_WRITE_TIMEOUT,
                    track.sample_writer(ssrc, pt).write_sample(&Sample {
                        data: Bytes::from(sample.data),
                        duration: sample.duration,
                        ..Sample::new(Instant::now())
                    }),
                )
                .await
                .map_err(|_| "写入手机投屏 H.264 sample 超时".to_string())?
                .map_err(|error| format!("写入手机投屏 H.264 sample 失败: {error}"))?;
            }
            state = state_rx.recv() => {
                match state {
                    Some(RTCPeerConnectionState::Connected) => {
                        connected = true;
                        let _ = events.send(VideoEvent::Connected);
                    }
                    Some(RTCPeerConnectionState::Failed | RTCPeerConnectionState::Disconnected | RTCPeerConnectionState::Closed) => {
                        connected = false;
                        let _ = events.send(VideoEvent::Disconnected);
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
        let writer = VideoWriter { samples: vec![local_tx, remote_tx] };
        assert!(writer.write_h264(vec![7], Duration::from_millis(33)));
        assert!(local_rx.try_recv().unwrap().data == vec![7]);
        assert!(remote_rx.try_recv().unwrap().data == vec![7]);
    }

    #[test]
    fn bounded_writer_rejects_after_capacity() {
        let (tx, _rx) = mpsc::channel(1);
        let writer = VideoWriter { samples: vec![tx] };
        assert!(writer.write_h264(vec![1], Duration::from_millis(33)));
        assert!(!writer.write_h264(vec![2], Duration::from_millis(33)));
        assert!(!writer.write_h264(Vec::new(), Duration::from_millis(33)));
    }
}
