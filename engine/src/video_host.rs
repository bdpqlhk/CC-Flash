//! video-host: 手机投屏视频引擎进程外壳(--video-host)。
//!
//! 职责边界: 本模块只做进程间搬运(stdio 控制行 ↔ webrtc_video 的进程内 transport
//! ↔ TCP 帧流), 不理解业务语义。协议 = protocol/video_protocol.rs(两侧共享)。
//!
//! 线程模型:
//! - 主线程: stdin 命令循环(Init/Answer/RemoteInit/RemoteAnswer/RemoteStop/Stop)
//! - tokio runtime 线程 ×N: 进程内 VideoTransport(webrtc_video 自管)
//! - transport 事件桥 ×N: VideoEvent → stdout(Offer/RemoteOffer/Connected/Disconnected)
//! - TCP accept/读帧线程: 主进程喂 H.264 → merged writer 扇出给全部 peer
//! - 反馈线程: 500ms 汇总 local feedback → Feedback 事件
//! - stdout 写统一经 SharedOut 串行化; 任何写失败即退出(宿主已死)
//!
//! 退出纪律(与 worker_host 同口径): 任何路径退出前 drop transport(内部发 Stop +
//! join) + Exiting 事件 + flush stdout, 不让宿主悬挂等 EOF。
use crate::media::webrtc_video::{
    spawn_with_ice, VideoEvent, VideoTransport, VideoWriter,
};
use crate::protocol::video_protocol::{
    IceServerSpecJson, VideoCommand, VideoEventMsg, VIDEO_PROTOCOL_VERSION, MAX_VIDEO_LINE,
};
use crate::protocol::worker_protocol::encode_line;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// 反馈汇总周期。
const FEEDBACK_INTERVAL: Duration = Duration::from_millis(500);
/// TCP accept 等待上限(主进程通常在 offer 后立即连)。
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(30);
/// 单次 TCP 读超时(帧间隔通常 <100ms; 超时=宿主停滞或断链)。
const FRAME_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// stdout 写锁(命令/事件桥/反馈线程共用)。
type SharedOut = Arc<Mutex<BufWriter<std::io::Stdout>>>;

/// 帧写入目标(RemoteInit 到来时由 writer 扩为 merged, Mutex 保证原子替换)。
type SharedFrameWriter = Arc<Mutex<VideoWriter>>;

/// 进程内会话状态(单会话: 一个引擎进程服务一个手机投屏会话)。
struct VideoHostState {
    session_id: String,
    label: String,
    local: Option<VideoTransport>,
    /// remote viewer transport; 其 sink 并入 merged writer 后由帧流扇出。
    remote: Option<VideoTransport>,
    frame_writer: SharedFrameWriter,
}

fn send_event(out: &SharedOut, event: &VideoEventMsg) -> bool {
    let line = match encode_line(event) {
        Ok(line) => line,
        Err(_) => return false,
    };
    let mut guard = match out.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.write_all(&line).is_ok() && guard.flush().is_ok()
}

fn ice_spec(specs: &[IceServerSpecJson]) -> Vec<crate::media::webrtc_video::IceServerSpec> {
    specs
        .iter()
        .map(|server| crate::media::webrtc_video::IceServerSpec {
            urls: server.urls.clone(),
            username: server.username.clone(),
            credential: server.credential.clone(),
        })
        .collect()
}

/// 引擎入口: 读 stdin 命令直到 Stop/EOF; 返回即进程退出。
pub fn run_video_host() -> Result<(), String> {
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let out: SharedOut = Arc::new(Mutex::new(BufWriter::new(std::io::stdout())));

    let mut state: Option<VideoHostState> = None;
    let mut threads: Vec<std::thread::JoinHandle<()>> = Vec::new();

    let exit_reason = run_command_loop(&mut reader, &out, &mut state, &mut threads).to_string();

    // 统一退出: drop transport(内部 Stop + join) → Exiting 事件(最后尽力一发)。
    if let Some(mut host) = state.take() {
        host.remote.take();
        host.local.take();
    }
    let _ = send_event(
        &out,
        &VideoEventMsg::Exiting {
            v: VIDEO_PROTOCOL_VERSION,
            reason: exit_reason,
        },
    );
    Ok(())
}

fn run_command_loop(
    reader: &mut BufReader<std::io::StdinLock<'static>>,
    out: &SharedOut,
    state: &mut Option<VideoHostState>,
    threads: &mut Vec<std::thread::JoinHandle<()>>,
) -> String {
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => return "宿主关闭 stdin".into(),
            Ok(n) if n > MAX_VIDEO_LINE => return "控制行超限".into(),
            Ok(_) => {}
            Err(_) => return "stdin 读取失败".into(),
        }
        let command: VideoCommand = match serde_json::from_slice(&line) {
            Ok(command) => command,
            Err(_) => {
                let _ = send_event(
                    out,
                    &VideoEventMsg::Error {
                        v: VIDEO_PROTOCOL_VERSION,
                        message: "控制指令无法解析，请重新开始投屏".into(),
                    },
                );
                continue;
            }
        };
        match command {
            VideoCommand::Init {
                v,
                session_id,
                label,
                ice_servers,
                frame_token,
            } => {
                if v != VIDEO_PROTOCOL_VERSION {
                    let _ = send_event(
                        out,
                        &VideoEventMsg::Error {
                            v: VIDEO_PROTOCOL_VERSION,
                            message: "投屏引擎协议版本不匹配，请升级应用到最新版".into(),
                        },
                    );
                    return "协议版本不匹配".into();
                }
                if state.is_some() {
                    let _ = send_event(
                        out,
                        &VideoEventMsg::Error {
                            v: VIDEO_PROTOCOL_VERSION,
                            message: "视频会话已初始化，请重启投屏".into(),
                        },
                    );
                    continue;
                }
                match init_session(&session_id, &label, &ice_servers, out) {
                    Ok((host, listener, mut host_threads)) => {
                        threads.append(&mut host_threads);
                        *state = Some(host);
                        // 鉴权 token 随 Init 下发: 非空且长度合法才武装 accept
                        let init_token = frame_token
                            .filter(|token| !token.is_empty() && token.len() <= 128);
                        spawn_frame_accept(listener, state, out.clone(), threads, init_token);
                    }
                    Err(message) => {
                        let _ = send_event(
                            out,
                            &VideoEventMsg::Error {
                                v: VIDEO_PROTOCOL_VERSION,
                                message,
                            },
                        );
                        return "初始化视频会话失败".into();
                    }
                }
            }
            VideoCommand::Answer { v, session_id, sdp } => {
                if let Err(message) = forward_answer(state, &session_id, sdp, v, false) {
                    let _ = send_event(
                        out,
                        &VideoEventMsg::Error {
                            v: VIDEO_PROTOCOL_VERSION,
                            message,
                        },
                    );
                }
            }
            VideoCommand::RemoteInit { v, session_id, ice_servers } => {
                if let Err(message) =
                    init_remote(state, out, threads, &session_id, &ice_servers, v)
                {
                    let _ = send_event(
                        out,
                        &VideoEventMsg::Error {
                            v: VIDEO_PROTOCOL_VERSION,
                            message,
                        },
                    );
                }
            }
            VideoCommand::RemoteAnswer { v, session_id, sdp } => {
                if let Err(message) = forward_answer(state, &session_id, sdp, v, true) {
                    let _ = send_event(
                        out,
                        &VideoEventMsg::Error {
                            v: VIDEO_PROTOCOL_VERSION,
                            message,
                        },
                    );
                }
            }
            VideoCommand::RemoteStop { v, session_id } => {
                if v != VIDEO_PROTOCOL_VERSION {
                    continue;
                }
                if let Some(host) = state.as_mut() {
                    if host.session_id == session_id {
                        // remote transport drop = 其 sink 关闭; write_h264 对
                        // Closed sink 静默跳过(既有语义), 本地画面不受影响。
                        detach_remote_writer(host);
                        host.remote.take();
                    }
                }
            }
            VideoCommand::Stop { .. } => return "宿主请求停止".into(),
        }
    }
}

/// RemoteStop 后把帧 writer 缩回 local 单 sink(避免死 sink 滞留 merged 列表)。
fn detach_remote_writer(host: &mut VideoHostState) {
    let Some(local) = host.local.as_ref() else {
        return;
    };
    *host
        .frame_writer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = local.writer();
}

fn init_session(
    session_id: &str,
    label: &str,
    ice_servers: &[IceServerSpecJson],
    out: &SharedOut,
) -> Result<(VideoHostState, TcpListener, Vec<std::thread::JoinHandle<()>>), String> {
    // TCP 先监听(127.0.0.1 动态端口): Ready 携带端口, 主进程在 offer 后连接。
    let listener =
        TcpListener::bind(("127.0.0.1", 0)).map_err(|error| format!("帧通道监听失败: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("读取帧端口失败: {error}"))?
        .port();

    let mut transport = spawn_with_ice(label.to_string(), ice_spec(ice_servers))
        .map_err(|error| format!("初始化 WebRTC 失败: {error}"))?;
    transport
        .start(session_id)
        .map_err(|error| format!("启动 WebRTC 会话失败: {error}"))?;
    let frame_writer: SharedFrameWriter = Arc::new(Mutex::new(transport.writer()));
    let events = transport
        .take_events()
        .map_err(|error| format!("接管视频事件失败: {error}"))?;
    let _ = send_event(
        out,
        &VideoEventMsg::Ready {
            v: VIDEO_PROTOCOL_VERSION,
            port,
        },
    );

    let threads = vec![
        spawn_transport_event_bridge(events, out.clone(), session_id.to_string(), false),
        spawn_feedback(out.clone(), session_id, &transport),
    ];

    let host = VideoHostState {
        session_id: session_id.to_string(),
        label: label.to_string(),
        local: Some(transport),
        remote: None,
        frame_writer,
    };
    Ok((host, listener, threads))
}

/// RemoteInit: 建第二个 transport, 其 sink 并入 merged writer(帧一次写入扇出两 peer)。
fn init_remote(
    state: &mut Option<VideoHostState>,
    out: &SharedOut,
    threads: &mut Vec<std::thread::JoinHandle<()>>,
    session_id: &str,
    ice_servers: &[IceServerSpecJson],
    v: u8,
) -> Result<(), String> {
    if v != VIDEO_PROTOCOL_VERSION {
        return Err("投屏引擎协议版本不匹配，请升级应用到最新版".into());
    }
    let Some(host) = state else {
        return Err("session-not-init".into());
    };
    if host.session_id != session_id {
        return Err("session-mismatch".into());
    }
    if host.remote.is_some() {
        return Err("remote-already-init".into());
    }
    let Some(local) = host.local.as_ref() else {
        return Err("session-not-init".into());
    };
    let mut remote = spawn_with_ice(format!("{} remote", host.label), ice_spec(ice_servers))
        .map_err(|error| format!("初始化远端 WebRTC 失败: {error}"))?;
    remote
        .start(&format!("{session_id}-remote"))
        .map_err(|error| format!("启动远端会话失败: {error}"))?;
    let Some(sink) = remote.sink() else {
        return Err("远端通道不可用".into());
    };
    let remote_events = remote
        .take_events()
        .map_err(|error| format!("接管远端事件失败: {error}"))?;
    // merged writer: [local sink, remote sink]。Mutex 替换原子; 帧源已在写的
    // 竞态窗口内最多丢几帧(waiting_keyframe 语义自恢复)。
    let merged = local.merged_writer_with(&[sink]);
    *host
        .frame_writer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = merged;

    threads.push(spawn_transport_event_bridge(
        remote_events,
        out.clone(),
        session_id.to_string(),
        true,
    ));
    host.remote = Some(remote);
    Ok(())
}

fn forward_answer(
    state: &Option<VideoHostState>,
    session_id: &str,
    sdp: String,
    v: u8,
    remote: bool,
) -> Result<(), String> {
    if v != VIDEO_PROTOCOL_VERSION {
        return Err("投屏引擎协议版本不匹配，请升级应用到最新版".into());
    }
    let Some(host) = state else {
        return Err("session-not-init".into());
    };
    if host.session_id != session_id {
        return Err("session-mismatch".into());
    }
    if sdp.is_empty() || sdp.len() > 128 * 1024 || !sdp.starts_with("v=0") {
        return Err("sdp-invalid".into());
    }
    let transport = if remote {
        host.remote.as_ref()
    } else {
        host.local.as_ref()
    };
    let Some(transport) = transport else {
        return Err("peer-not-init".into());
    };
    transport.set_answer(sdp)
}

/// transport 事件桥: VideoEvent → stdout(VideoEventMsg)。remote=true 时 Offer→RemoteOffer。
fn spawn_transport_event_bridge(
    events: std::sync::mpsc::Receiver<VideoEvent>,
    out: SharedOut,
    session_id: String,
    remote: bool,
) -> std::thread::JoinHandle<()> {
    let peer = if remote { "remote" } else { "local" };
    std::thread::Builder::new()
        .name(format!("video-host-events-{peer}"))
        .spawn(move || {
            for event in events {
                let message = match event {
                    VideoEvent::Offer { sdp, .. } => {
                        if remote {
                            VideoEventMsg::RemoteOffer {
                                v: VIDEO_PROTOCOL_VERSION,
                                session_id: session_id.clone(),
                                sdp,
                            }
                        } else {
                            VideoEventMsg::Offer {
                                v: VIDEO_PROTOCOL_VERSION,
                                session_id: session_id.clone(),
                                sdp,
                            }
                        }
                    }
                    VideoEvent::Connected => VideoEventMsg::Connected {
                        v: VIDEO_PROTOCOL_VERSION,
                        session_id: session_id.clone(),
                        peer: peer.into(),
                    },
                    VideoEvent::Disconnected => VideoEventMsg::Disconnected {
                        v: VIDEO_PROTOCOL_VERSION,
                        session_id: session_id.clone(),
                        peer: peer.into(),
                        reason: "peer connection closed".into(),
                    },
                    VideoEvent::Error { message } => VideoEventMsg::Error {
                        v: VIDEO_PROTOCOL_VERSION,
                        message,
                    },
                };
                if !send_event(&out, &message) {
                    return; // 宿主已死
                }
            }
        })
        .expect("spawn transport event bridge")
}

/// TCP accept + 帧读循环: 单帧头校验(长度/kind) → merged writer 扇出。
/// 断链即发 Error 事件(宿主据此终止会话)。
fn spawn_frame_accept(
    listener: TcpListener,
    state: &mut Option<VideoHostState>,
    out: SharedOut,
    threads: &mut Vec<std::thread::JoinHandle<()>>,
    frame_token: Option<String>,
) {
    let frame_writer = match state.as_ref() {
        Some(host) => host.frame_writer.clone(),
        None => return,
    };
    threads.push(
        std::thread::Builder::new()
            .name("video-host-frames".into())
            .spawn(move || {
                // accept 用非阻塞轮询(带总超时); 建链后回阻塞模式+读超时(不忙等)。
                // 鉴权失败不占坑: 断开并继续 accept, 直到总 deadline 或拿到合法连接 ——
                // 本机恶意进程无法用一次抢先连接把合法帧写端拒之门外。
                let _ = listener.set_nonblocking(true);
                let deadline = std::time::Instant::now() + ACCEPT_TIMEOUT;
                let mut stream: Option<TcpStream> = None;
                while stream.is_none() {
                    if std::time::Instant::now() > deadline {
                        break;
                    }
                    match listener.accept() {
                        Ok((mut socket, _)) => {
                            let _ = socket.set_nonblocking(false);
                            if let Some(expected) = frame_token.as_deref() {
                                if verify_frame_peer(&mut socket, expected).is_err() {
                                    // 拒绝不发 Error 事件: 主进程 watchdog 对 Error 一律
                                    // 终止会话, 发了反而给本机恶意进程一条"一次垃圾连接
                                    // 拆掉整场投屏"的通路(P2-2)。stderr 留痕即可, accept
                                    // 循环继续等合法连接直到总 deadline。
                                    eprintln!(
                                        "[video-host] frame channel rejected unauthorized connection"
                                    );
                                    continue;
                                }
                            }
                            stream = Some(socket);
                        }
                        Err(ref error) if would_block(error) => {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        Err(_) => break,
                    }
                }
                let Some(mut stream) = stream else {
                    let _ = send_event(
                        &out,
                        &VideoEventMsg::Error {
                            v: VIDEO_PROTOCOL_VERSION,
                            message: "画面通道连接超时，请重新开始投屏".into(),
                        },
                    );
                    return;
                };
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(FRAME_READ_TIMEOUT));
                let _ = stream.set_nodelay(true);
                // 断链/超时/畸形流任一发生即收敛退出(断链事件在循环外统一上报)。
                loop {
                    let frame_deadline =
                        std::time::Instant::now() + FRAME_READ_TIMEOUT;
                    let Ok(frame) = read_frame(&mut stream, frame_deadline) else {
                        break;
                    };
                    // 保活空帧: 采集静默期主进程的心跳, 不入帧管线(循环重置读超时)。
                    let FrameIn::Video(duration, data) = frame else {
                        continue;
                    };
                    let writer = frame_writer
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .clone();
                    let _ = writer.write_h264(data, duration);
                }
                let _ = send_event(
                    &out,
                    &VideoEventMsg::Error {
                        v: VIDEO_PROTOCOL_VERSION,
                        message: "画面通道已断开，请重新开始投屏".into(),
                    },
                );
            })
            .expect("spawn frame thread"),
    );
}

/// 帧通道首包鉴权: 连接方必须先发等长 token 字节(常数时间比较)。
/// stdin 是唯一可信下发通道 —— argv/环境变量同机进程可读, 管道不可读。
fn verify_frame_peer(stream: &mut TcpStream, expected: &str) -> std::io::Result<()> {
    // 2s 硬 deadline: 半发停滞的连接不得挂死 accept 循环(P2-1)
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    let mut got = vec![0u8; expected.len()];
    read_exact(stream, &mut got, deadline)?;
    let diff = got.iter().zip(expected.as_bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b));
    if diff == 0 && expected.len() >= crate::protocol::video_protocol::FRAME_TOKEN_LEN {
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "frame channel token mismatch",
        ))
    }
}

fn would_block(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
    )
}

/// 读一帧: 头(total_len/kind/duration) + payload; EOF/超时/畸形头均为 Err(断链)。
/// 帧通道输入: 视频帧或保活空帧(2026-12-26 空闲静默误杀回归修复)。
enum FrameIn {
    Video(Duration, Vec<u8>),
    Ping,
}

fn read_frame(stream: &mut TcpStream, deadline: std::time::Instant) -> std::io::Result<FrameIn> {
    let mut header = [0u8; crate::protocol::video_protocol::FRAME_HEADER_LEN];
    read_exact(stream, &mut header, deadline)?;
    let total_len =
        u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
    let kind = header[4];
    let duration_us = u64::from_le_bytes([
        header[5], header[6], header[7], header[8], header[9], header[10], header[11],
        header[12],
    ]);
    if kind == crate::protocol::video_protocol::FRAME_KIND_PING {
        if total_len != crate::protocol::video_protocol::FRAME_HEADER_LEN {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "invalid ping frame length",
            ));
        }
        return Ok(FrameIn::Ping);
    }
    if kind != crate::protocol::video_protocol::FRAME_KIND_VIDEO {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "unknown frame kind",
        ));
    }
    if !(crate::protocol::video_protocol::FRAME_HEADER_LEN
        ..=crate::protocol::video_protocol::MAX_FRAME_BYTES)
        .contains(&total_len)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "frame size out of range",
        ));
    }
    let mut data = vec![0u8; total_len - crate::protocol::video_protocol::FRAME_HEADER_LEN];
    read_exact(stream, &mut data, deadline)?;
    Ok(FrameIn::Video(Duration::from_micros(duration_us), data))
}

#[cfg(test)]
mod frame_tests {
    use super::*;
    use crate::protocol::video_protocol::{FRAME_HEADER_LEN, FRAME_KIND_PING, FRAME_KIND_VIDEO};
    use std::io::Write;

    fn pair() -> (TcpStream, TcpStream) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let client = TcpStream::connect(addr).expect("connect");
        let (server, _) = listener.accept().expect("accept");
        (client, server)
    }

    fn header(kind: u8, total_len: u32) -> [u8; FRAME_HEADER_LEN] {
        let mut header = [0u8; FRAME_HEADER_LEN];
        header[0..4].copy_from_slice(&total_len.to_le_bytes());
        header[4] = kind;
        header
    }

    #[test]
    fn ping_frame_is_accepted_without_payload() {
        let (mut tx, mut rx) = pair();
        tx.write_all(&header(FRAME_KIND_PING, FRAME_HEADER_LEN as u32))
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        assert!(matches!(read_frame(&mut rx, deadline), Ok(FrameIn::Ping)));
    }

    #[test]
    fn ping_with_payload_is_rejected() {
        let (mut tx, mut rx) = pair();
        tx.write_all(&header(
            FRAME_KIND_PING,
            (FRAME_HEADER_LEN + 4) as u32,
        ))
        .unwrap();
        tx.write_all(b"junk!").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        assert!(read_frame(&mut rx, deadline).is_err());
    }

    #[test]
    fn video_frame_still_parses_after_ping() {
        let (mut tx, mut rx) = pair();
        tx.write_all(&header(FRAME_KIND_PING, FRAME_HEADER_LEN as u32))
            .unwrap();
        let payload = b"abcd";
        let total = (FRAME_HEADER_LEN + payload.len()) as u32;
        tx.write_all(&header(FRAME_KIND_VIDEO, total)).unwrap();
        tx.write_all(payload).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        assert!(matches!(read_frame(&mut rx, deadline), Ok(FrameIn::Ping)));
        match read_frame(&mut rx, deadline) {
            Ok(FrameIn::Video(duration, data)) => {
                assert_eq!(data, payload);
                assert_eq!(duration, Duration::ZERO);
            }
            _ => panic!("video frame expected after ping"),
        }
    }

    #[test]
    fn unknown_kind_is_rejected() {
        let (mut tx, mut rx) = pair();
        tx.write_all(&header(9, FRAME_HEADER_LEN as u32)).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        assert!(read_frame(&mut rx, deadline).is_err());
    }
}

/// 读满 buf; deadline 内未读满 → Err(断链由上层统一处理)。
/// WouldBlock(SO_RCVTIMEO 到期)不得无限重试 —— 否则读超时全是死代码,
/// 半发停滞的连接会把读线程永久挂死(2026-12-25 深检 P2-1)。
fn read_exact(stream: &mut TcpStream, buf: &mut [u8], deadline: std::time::Instant) -> std::io::Result<()> {
    let mut filled = 0;
    while filled < buf.len() {
        if std::time::Instant::now() >= deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "frame channel read deadline exceeded",
            ));
        }
        match stream.read(&mut buf[filled..]) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "frame channel closed",
                ))
            }
            Ok(n) => filled += n,
            Err(ref error) if would_block(error) => {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// 反馈线程: 周期汇总 local transport feedback → Feedback 事件。
fn spawn_feedback(
    out: SharedOut,
    session_id: &str,
    transport: &VideoTransport,
) -> std::thread::JoinHandle<()> {
    let session_id = session_id.to_string();
    let feedback = transport.feedback().unwrap_or_default();
    std::thread::Builder::new()
        .name("video-host-feedback".into())
        .spawn(move || loop {
            std::thread::sleep(FEEDBACK_INTERVAL);
            let snapshot = feedback.snapshot();
            let ok = send_event(
                &out,
                &VideoEventMsg::Feedback {
                    v: VIDEO_PROTOCOL_VERSION,
                    session_id: session_id.clone(),
                    flowing: snapshot.flowing,
                    frames_sent: snapshot.frames_sent,
                    bytes_sent: snapshot.bytes_sent,
                    queue_drops: snapshot.queue_drops,
                    write_errors: snapshot.write_errors,
                    queue_wait_us: snapshot.queue_wait_us,
                    send_time_us: snapshot.send_time_us,
                },
            );
            if !ok {
                return; // 宿主已死
            }
        })
        .expect("spawn feedback thread")
}
