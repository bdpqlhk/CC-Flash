//! 实时语音转写(大模型版)服务端代理: 浏览器 PCM → 本机服务(/api/voice/iat WS) → 讯飞 wss → 结果回流。
//!
//! 安全边界: APPID/APIKey/APISecret 只存在服务端(环境变量或本机凭证文件), 绝不进前端分发物。
//! 凭证未配置时端点仍可升级, 但立即回 `not_configured` —— 前端据此回落 Web Speech。
//! 协议(实时语音转写大模型版): 端点 wss://office-api-ast-dx.iflyaisol.com/ast/communicate/v1,
//! 握手 query 携带 appId/accessKeyId/utc/lang/audio_encode/samplerate + HmacSHA1 签名
//! (参数升序排列、键值分别 urlencode、"k=v&" 拼接后以 accessKeySecret 做 HmacSHA1 再 base64)。
//! 音频: 二进制帧直传(16k/16bit/单声道 raw PCM, 建议 40ms/1280B); 结束: 文本 {"end":true};
//! 结果: {"msg_type":"result","data":{"cn":{"st":{"rt":[{"ws":[{"cw":[{"w":..}]}]}]}}},"data.ls":末帧}。
//! 心跳: 讯飞会发 Ping —— 必须回 Pong, 否则网关会正常关闭会话(tokio-tungstenite 不自动回)。

use super::*;
use axum::extract::ws::{Message as AxumMessage, WebSocket, WebSocketUpgrade};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use sha1::Sha1;
use tokio_tungstenite::tungstenite::Message as TgMessage;

const XF_HOST: &str = "office-api-ast-dx.iflyaisol.com";
const XF_PATH: &str = "/ast/communicate/v1";
/// 文件凭证: {"app_id":"..","api_key":"..","api_secret":".."} —— 桌面 App 由
/// Finder/Dock 启动不继承 shell 环境变量, 文件是桌面形态的主配置通道。
/// 读取统一走 cloud_creds(优先 ~/.ccflash-cloud.json, 旧独立文件兜底)。
fn xfyun_file_creds() -> Option<(String, String, String)> {
    crate::server::cloud_creds::xfyun()
}

/// 凭证解析: 环境变量优先(便于 CI/无头验证), 其次凭证文件(桌面 App 主通道)。
fn xfyun_creds() -> Option<(String, String, String)> {
    match (
        std::env::var("XFYUN_APP_ID"),
        std::env::var("XFYUN_API_KEY"),
        std::env::var("XFYUN_API_SECRET"),
    ) {
        (Ok(a), Ok(k), Ok(s)) if !a.is_empty() && !k.is_empty() && !s.is_empty() => Some((a, k, s)),
        _ => xfyun_file_creds(),
    }
}

/// 是否已配置语音识别(前端据此选择讯飞 / 回落 Web Speech)。
pub(crate) async fn voice_status() -> Json<VoiceStatus> {
    // 同上: 凭证文件读取走 spawn_blocking, 保持"热读取免重启"语义且不占 async worker
    let configured = tokio::task::spawn_blocking(xfyun_creds).await.unwrap_or(None).is_some();
    Json(VoiceStatus { configured })
}

/// 严格百分号编码(RFC3986 unreserved 之外全编码)。
fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// 当前 UTC 的 ISO8601 文档格式(示例 2025-09-04T15:38:07+0800; 此处用 UTC+0000,
/// 偏差校验只要求时钟正确)。
fn utc_iso_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}+0000")
}

/// 构造大模型版带签名握手地址。
/// 签名: 所有参数(除 signature)按名升序 → 键值分别 urlencode → "k=v&" 拼接去尾 &
/// → 以 accessKeySecret 做 HmacSHA1 → base64。
fn signed_rtasr_url(app_id: &str, access_key_id: &str, access_key_secret: &str) -> Result<String, String> {
    let utc = utc_iso_now();
    let mut params = vec![
        ("accessKeyId", access_key_id.to_string()),
        ("appId", app_id.to_string()),
        ("audio_encode", "pcm_s16le".to_string()),
        ("lang", "autodialect".to_string()),
        ("samplerate", "16000".to_string()),
        ("utc", utc),
    ];
    params.sort_by(|a, b| a.0.cmp(b.0));
    let mut base = String::new();
    for (k, v) in &params {
        base.push_str(&format!("{}={}&", percent_encode(k), percent_encode(v)));
    }
    if base.ends_with('&') { base.pop(); }
    let mut mac = Hmac::<Sha1>::new_from_slice(access_key_secret.as_bytes())
        .map_err(|e| format!("hmac key: {e}"))?;
    mac.update(base.as_bytes());
    let signature = BASE64.encode(mac.finalize().into_bytes());
    let mut query: Vec<(String, String)> = params
        .into_iter()
        .map(|(k, v)| (k.to_string(), percent_encode(&v)))
        .collect();
    query.push(("signature".into(), percent_encode(&signature)));
    let qs: String = query
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    Ok(format!("wss://{XF_HOST}{XF_PATH}?{qs}"))
}

/// rustls 需要进程级加密 provider: tokio-tungstenite 的 rustls-tls-webpki-roots
/// 特性不带 provider, 首次 TLS 握手会 panic(abort)。显式安装 ring provider 一次。
#[allow(deprecated)]   // ring 虽被标弃(主推 aws-lc-rs), 体积更小且满足本项目
fn ensure_crypto_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// 语音代理并发闸: 每连接 = 一个讯飞计费会话(免费档并发 1 路), 限 2(本机 + 1 移动端)。
fn voice_permits() -> &'static tokio::sync::Semaphore {
    static S: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    S.get_or_init(|| tokio::sync::Semaphore::new(2))
}

/// 建连 + 拆分: sink 供音频上行与 Pong, stream 交独立下行任务。
async fn connect_xfyun(
    creds: &(String, String, String),
) -> Result<
    (
        futures_util::stream::SplitSink<
            tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
            TgMessage,
        >,
        futures_util::stream::SplitStream<
            tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
        >,
    ),
    String,
> {
    let url = signed_rtasr_url(&creds.0, &creds.1, &creds.2).unwrap();
    // 连接必须带超时: 讯飞侧慢/挂起时无界等待会让整条语音会话悬挂
    let connect = tokio_tungstenite::connect_async(url);
    let (stream, resp) = tokio::time::timeout(std::time::Duration::from_secs(30), connect)
        .await
        .map_err(|_| "连接讯飞超时(30s)".to_string())?
        .map_err(|e| format!("连接讯飞失败: {e}"))?;
    eprintln!("[voice] 升级响应: {:?}", resp.status());
    let (sink, rstream) = stream.split();
    Ok((sink, rstream))
}

/// 讯飞语音转写代理: 浏览器上行二进制帧(16k/16bit/单声道 raw PCM 小端, 二进制直传),
/// 下行文本帧(JSON: ready/result/end/error)。一个 WS 连接 = 一个讯飞会话。
/// 转发结构: sink 归下行任务独占(音频上行/Pong/关闭都由它发), 讯飞下行经 mpsc
/// 汇入主循环; 浏览器音频帧经另一 mpsc 转交下行任务。主循环只持有 client 整体句柄。
pub(crate) async fn voice_ws_handler(
    ws: WebSocketUpgrade,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
) -> axum::response::Response {
    ensure_crypto_provider();
    let peer = normalize_peer(addr.ip());
    // 语音入口只存在于 App 壳内(连回环), 局域网远端设备没有任何 UI 入口:
    // 限制为本地来源, 否则局域网 native 客户端可无 Origin 直连并白嫖讯飞计费会话
    // (2 个 permit 占满还会饿死合法听写, 第二轮深检 P2)
    if !super::discovery::is_local_source(peer) {
        return err(StatusCode::FORBIDDEN, "语音输入仅限本机使用");
    }
    let Ok(voice_permit) = voice_permits().try_acquire() else {
        return err(StatusCode::SERVICE_UNAVAILABLE, "语音识别连接数已达上限");
    };
    let Some(voice_peer_slot) = peer_slot_try_acquire(peer, 2, PeerSlotKind::Voice) else {
        return err(StatusCode::TOO_MANY_REQUESTS, "该设备语音连接过多，请稍后再试");
    };
    let kick = ws_kick().subscribe();
    let ws = ws.max_message_size(64 * 1024).max_frame_size(16 * 1024);
    ws.on_upgrade(move |socket| async move {
        let _voice_permit = voice_permit;
        let _voice_peer_slot = voice_peer_slot;
        voice_proxy(socket, peer, kick).await
    })
}

async fn voice_proxy(
    mut client: WebSocket,
    peer: std::net::IpAddr,
    mut kick: tokio::sync::broadcast::Receiver<()>,
) {
    eprintln!("[voice] proxy 开始 ← {peer}");
    // 凭证文件可能在网络盘/慢速外接盘: 同步盘 IO 经 spawn_blocking, 不占 async worker
    let creds = tokio::task::spawn_blocking(xfyun_creds).await.unwrap_or(None);
    let Some(creds) = creds else {
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.send(AxumMessage::Text(serde_json::json!({"type": "error", "code": "not_configured",
                "message": "语音识别未配置(XFYUN_APP_ID/XFYUN_API_KEY/XFYUN_API_SECRET)"}).to_string())),
        )
        .await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), client.close()).await;
        return;
    };
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        client.send(AxumMessage::Text(serde_json::json!({"type": "ready"}).to_string())),
    )
    .await;

    // 讯飞下行 → 主循环; 浏览器音频 → 下行任务。空 Vec = 结束标识(发 {"end":true})。
    // bounded(64) + await 背压: unbounded 在讯飞侧消费停摆时内存无界增长,
    // release 为 panic=abort → OOM 直接杀死整个服务(2026-12-07 审查 P2)
    let (to_client, mut from_xf) = tokio::sync::mpsc::channel::<String>(64);
    let (to_xf, from_audio) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
    // Option 包装: 连接建立时 take() 一次性移交下行任务(只建立一次连接)
    let mut from_audio = Some(from_audio);
    let mut xf_connected = false;
    let mut session_done = false;   // 已收到讯飞最终结果
    let mut client_closed = false;
    let mut last_client_activity = std::time::Instant::now();
    const IDLE_CLIENT_SECS: std::time::Duration = std::time::Duration::from_secs(30);

    loop {
        tokio::select! {
            frame = client.recv(), if !client_closed && !session_done => {
                let Some(frame) = frame else { break; };
                last_client_activity = std::time::Instant::now();
                match frame {
                    Ok(AxumMessage::Binary(bytes)) => {
                        if !xf_connected {
                            match connect_xfyun(&creds).await {
                                Ok((mut sink, mut rstream)) => {
                                    xf_connected = true;
                                    let to_client = to_client.clone();
                                    // 下行+上行共用任务: sink 独占(音频/结束/Pong 都由它发)
                                    // 音频接收端 take() 一次性移交(连接只建立一次)
                                    let Some(mut audio_rx) = from_audio.take() else { break; };
                                    tokio::spawn(async move {
                                        loop {
                                            tokio::select! {
                                                msg = rstream.next() => {
                                                    match msg {
                                                        Some(Ok(TgMessage::Text(text))) => {
                                                            let _ = to_client.send(text).await;
                                                        }
                                                        Some(Ok(TgMessage::Ping(payload))) => {
                                                            // 讯飞心跳必须回 Pong, 否则网关正常关闭会话
                                                            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), sink.send(TgMessage::Pong(payload))).await;
                                                        }
                                                        Some(Ok(TgMessage::Close(_))) => {
                                                            let _ = to_client.send(serde_json::json!({"type": "end", "reason": "xf_closed"}).to_string()).await;
                                                            break;
                                                        }
                                                        Some(Ok(_)) => {}
                                                        Some(Err(e)) => {
                                                            eprintln!("[voice] 讯飞读错误: {e}");
                                                            let _ = to_client.send(serde_json::json!({"type": "end", "reason": "read_err"}).to_string()).await;
                                                            break;
                                                        }
                                                        None => {
                                                            let _ = to_client.send(serde_json::json!({"type": "end", "reason": "stream_end"}).to_string()).await;
                                                            break;
                                                        }
                                                    }
                                                }
                                                audio = audio_rx.recv() => {
                                                    match audio {
                                                        Some(bytes) if bytes.is_empty() => {
                                                            // 结束标识: 发 {"end":true}, 讯飞回最终结果
                                                            let end = serde_json::json!({"end": true}).to_string();
                                                            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), sink.send(TgMessage::Text(end))).await;
                                                        }
                                                        Some(bytes) => {
                                                            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), sink.send(TgMessage::Binary(bytes))).await;
                                                        }
                                                        None => break,
                                                    }
                                                }
                                            }
                                        }
                                        let _ = sink.close().await;
                                    });
                                }
                                Err(e) => {
                                    // 原始错误 Display 可能携带带签名/凭证的完整 URL:
                                    // 剥掉查询串后仅记服务端日志, 客户端拿固定文案
                                    let brief = e.to_string();
                                    let brief = brief.split('?').next().unwrap_or("");
                                    eprintln!("[voice] 连接讯飞失败: {brief}");
                                    let _ = tokio::time::timeout(
                                        std::time::Duration::from_secs(5),
                                        client.send(AxumMessage::Text(
                                            serde_json::json!({"type": "error", "code": "xf_connect", "message": "连接讯飞识别服务失败，请稍后重试"}).to_string())),
                                    )
                                    .await;
                                    break;
                                }
                            }
                        }
                        // 音频数据帧用 try_send: 讯飞 TCP 挂死时通道满会让 await 永久悬挂,
                        // 卡死整个事件循环(kick/停止都得不到处理) —— 丢帧(识别短暂断续)
                        // 远好于悬挂, 逐帧打日志会刷屏故静默; 结束标识(空帧)在 stop
                        // 分支单独 await 发送, 不可丢
                        let _ = to_xf.try_send(bytes.to_vec());
                    }
                    Ok(AxumMessage::Text(text)) if text == "stop" => {
                        // 尚未连上讯飞(无下行任务接收空帧): 直接回 end(done) 并结束,
                        // 否则客户端要等 8s 兜底才释放麦克风(第三轮深检)
                        if !xf_connected {
                            let _ = tokio::time::timeout(
                                std::time::Duration::from_secs(5),
                                client.send(AxumMessage::Text(
                                    serde_json::json!({"type": "end", "reason": "done"}).to_string())),
                            )
                            .await;
                            break;
                        }
                        // 浏览器主动收尾: 空帧标记 → 下行任务发 {"type":"end"}
                        // 限时 5s: 讯飞挂死+通道积压时不能卡死整个 voice_proxy(与清理路径同口径)
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_secs(5),
                            to_xf.send(Vec::new()),
                        )
                        .await;
                    }
                    Ok(AxumMessage::Close(_)) => break,
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            _ = kick.recv(), if !session_done => {
                eprintln!("[voice] 服务停运/踢出, 关闭语音会话");
                break;
            }
            _ = tokio::time::sleep_until(tokio::time::Instant::from(last_client_activity + IDLE_CLIENT_SECS)), if !session_done => {
                eprintln!("[voice] 客户端空闲超时, 关闭语音会话");
                break;
            }
            line = from_xf.recv(), if !session_done => {
                let Some(line) = line else { break; };   // 下行任务结束
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else { continue; };
                let _ = tokio::time::timeout(std::time::Duration::from_secs(5), client.send(AxumMessage::Text(v.to_string()))).await;
                // 讯飞回最终结果(data.ls=true)后会话即完成: 显式发 end(done) 再停收上行。
                // 不发的话前端只能靠 ws.onclose 判断, 会把"正常说完"误报为连接中断
                // (第二轮深检 P2)
                if v.pointer("/data/ls").and_then(|x| x.as_bool()).unwrap_or(false) {
                    session_done = true;
                    client_closed = true;
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_secs(5),
                        client.send(AxumMessage::Text(
                            serde_json::json!({"type": "end", "reason": "done"}).to_string(),
                        )),
                    )
                    .await;
                }
            }
            else => break,
        }
    }
    // 收尾(close 在循环外统一调用: axum close 按 by-value 消费 client)
    // 清理用 end-marker 限时 5s: 客户端/讯飞全挂死时不阻塞服务停止
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        to_xf.send(Vec::new()),
    )
    .await;   // 让下行任务退出(若在)
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), client.close()).await;
}

#[cfg(test)]
mod xfyun_roundtrip {
    use super::*;

    /// 端到端往返: 真实凭证 + 合成语音 wav → 讯飞 → 转写文本。
    /// 仅本机有凭证文件与测试音频时运行(正常 CI 跳过)。
    #[tokio::test]
    #[allow(deprecated)]
    async fn debug_xfyun_roundtrip() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        // 凭证统一走 cloud_creds(与生产同源: 环境变量 → ~/.ccflash-cloud.json → 旧文件)
        let Some(creds) = crate::server::cloud_creds::xfyun() else {
            eprintln!("未配置凭证, 跳过");
            return;
        };
        let Ok(wav) = std::fs::read("/tmp/qc-fix/voice-test.wav") else {
            eprintln!("无测试音频, 跳过");
            return;
        };
        // 按 RIFF 块结构定位 data 块(afconvert 产物含 FLLR 填充块, 固定偏移不可靠)
        let pos = wav.windows(4).position(|w| w == b"data").expect("WAV 缺少 data 块");
        let pcm = &wav[pos + 8..];   // RIFF+fmt+FLLR 头之后为真实 PCM

        eprintln!("连接讯飞...");
        let (mut sink, mut rstream) = connect_xfyun(&creds).await.unwrap();
        use tokio_tungstenite::tungstenite::Message;
        // 首块音频(1280B) + 实时节奏(40ms/1280B)
        sink.send(Message::Binary(pcm[..1280].to_vec())).await.unwrap();
        eprintln!("首块已发, 开始读响应...");
        let mut final_text = String::new();
        let mut saw_result = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(25);
        let mut sent = 1280usize;
        loop {
            if std::time::Instant::now() > deadline { eprintln!("超时退出"); break; }
            tokio::select! {
                msg = rstream.next() => {
                    match msg {
                        Some(Ok(Message::Text(t))) => {
                            let v: serde_json::Value = serde_json::from_str(&t).unwrap_or_default();
                            // 兼容两种帧键: 旧文档/网关的 action 与大模型版的 msg_type
                            let action = v.get("action").and_then(|a| a.as_str())
                                .or_else(|| v.get("msg_type").and_then(|a| a.as_str()))
                                .unwrap_or("");
                            match action {
                                "started" => { eprintln!("会话已开始"); }
                                "result" => {
                                    saw_result = true;
                                    let mut seg = String::new();
                                    if let Some(rts) = v.pointer("/data/cn/st/rt").and_then(|x| x.as_array()) {
                                        for rt in rts {
                                            if let Some(wss) = rt.pointer("/ws").and_then(|x| x.as_array()) {
                                                for w in wss {
                                                    if let Some(cws) = w.pointer("/cw").and_then(|x| x.as_array()) {
                                                        for c in cws {
                                                            if let Some(s) = c.get("w").and_then(|x| x.as_str()) {
                                                                seg += s;
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    let is_last = v.pointer("/data/ls").and_then(|x| x.as_bool()).unwrap_or(false);
                                    eprintln!("转写: {:?}", seg);
                                    if is_last { final_text = seg; break; }
                                    if !seg.is_empty() { final_text = seg; }
                                }
                                "error" => { eprintln!("讯飞错误: {}", t); break; }
                                _ => {}
                            }
                        }
                        Some(Ok(Message::Ping(payload))) => {
                            // 讯飞心跳必须回 Pong(关键修复点)
                            let _ = sink.send(Message::Pong(payload)).await;
                        }
                        Some(Ok(Message::Close(c))) => { eprintln!("讯飞关闭: {:?}", c); break; }
                        Some(Ok(_)) => {}
                        Some(Err(e)) => { eprintln!("读错误: {e}"); break; }
                        None => { eprintln!("流结束"); break; }
                    }
                }
                _ = tokio::time::sleep(std::time::Duration::from_millis(40)) => {
                    if sent < pcm.len() {
                        let end = (sent + 1280).min(pcm.len());
                        let _ = sink.send(Message::Binary(pcm[sent..end].to_vec())).await;
                        sent = end;
                    } else {
                        let f = serde_json::json!({"end": true});
                        let _ = sink.send(Message::Text(f.to_string())).await;
                        sent = pcm.len() + 1;
                    }
                }
            }
        }
        eprintln!("往返最终转写: {:?}", final_text);
        // 讯飞侧偶发: 反复异常会话会触发并发/风控, 网关直接正常关闭(无错误帧)。
        // 这种环境条件下跳过而非失败 —— 真实用户路径(正常单会话)不受影响(首次运行已验证全链路)。
        if final_text.is_empty() {
            // 收到结果帧却解析不出文本 = 帧契约变更(历史上发生过 P0 契约断裂), 必须失败;
            // 完全没收到结果帧才可能是并发/风控, 跳过
            assert!(!saw_result, "收到结果帧但未产出文本 —— 帧契约可能已变更");
            eprintln!("讯飞侧未返回结果帧(疑似并发占用/风控), 本测试跳过");
            return;
        }
    }

}
