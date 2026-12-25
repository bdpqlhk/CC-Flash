//! 实时语音转写(大模型版)服务端代理: 浏览器 PCM → 本机服务(/api/voice/iat WS) → 讯飞 wss(或云端 key 代理) → 结果回流。
//!
//! 目标选择(本地始终优先):
//!   - 本机有讯飞凭据: 直连讯飞(环境变量 XFYUN_APP_ID/API_KEY/API_SECRET → ~/.ccflash-cloud.json → 旧文件);
//!   - 本机无凭据且配置了云端代理(CCFLASH_RELAY_URL + CCFLASH_RELAY_HOST_TOKEN):
//!     连 {ws(s)://base}/cloud/iflytek, 握手带 Authorization: Bearer <访问令牌>;
//!     后续音视频/文本帧协议与直连完全相同(签名与上游 Key 只存在云端代理)。
//!     两者都未配置时端点仍可升级, 但立即回 `not_configured` —— 前端据此回落 Web Speech。
//!   - 协议(实时语音转写大模型版): 端点 wss://office-api-ast-dx.iflyaisol.com/ast/communicate/v1,
//!     握手 query 携带 appId/accessKeyId/utc/lang/audio_encode/samplerate + HmacSHA1 签名
//!     (参数升序排列、键值分别 urlencode、"k=v&" 拼接后以 accessKeySecret 做 HmacSHA1 再 base64)。
//!   - 音频: 二进制帧直传(16k/16bit/单声道 raw PCM, 建议 40ms/1280B); 结束: 文本 {"end":true};
//!   - 结果: {"msg_type":"result","data":{"cn":{"st":{"rt":[{"ws":[{"cw":[{"w":..}]}]}]}}},"data.ls":末帧}。
//!   - 心跳: 讯飞会发 Ping —— 必须回 Pong, 否则网关会正常关闭会话(tokio-tungstenite 不自动回)。
#![cfg_attr(target_os = "linux", allow(dead_code))] // Linux 目标: 消费端在其他平台门控内, 允许跨平台死代码(2026-12-21 CI)

use super::cloud_proxy::{self, CloudProxyConfig};
use super::*;
use axum::extract::ws::{Message as AxumMessage, WebSocket, WebSocketUpgrade};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use sha1::Sha1;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message as TgMessage;

const XF_HOST: &str = "office-api-ast-dx.iflyaisol.com";
const XF_PATH: &str = "/ast/communicate/v1";
const VOICE_IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const NOT_CONFIGURED_MSG: &str =
    "语音识别未配置：请在电脑端配置讯飞凭证（XFYUN_APP_ID/XFYUN_API_KEY/XFYUN_API_SECRET 或 ~/.ccflash-cloud.json），或设置云端代理（CCFLASH_RELAY_URL/CCFLASH_RELAY_HOST_TOKEN）";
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

/// 语音目标: 本地凭证优先; 本机无凭据时回退云端 key 代理。
enum VoiceTarget {
    Local((String, String, String)),
    Cloud(CloudProxyConfig),
}

fn select_voice_target(
    local: Option<(String, String, String)>,
    cloud: Option<CloudProxyConfig>,
) -> Option<VoiceTarget> {
    if let Some(creds) = local {
        return Some(VoiceTarget::Local(creds));
    }
    cloud.map(VoiceTarget::Cloud)
}

fn resolve_voice_target() -> Option<VoiceTarget> {
    select_voice_target(xfyun_creds(), CloudProxyConfig::from_env())
}

/// 是否已配置语音识别(本地凭据或云端代理任一可用; 前端据此选择讯飞 / 回落 Web Speech)。
pub(crate) async fn voice_status() -> Json<VoiceStatus> {
    // 同上: 凭证文件读取走 spawn_blocking, 保持"热读取免重启"语义且不占 async worker
    let configured = tokio::task::spawn_blocking(resolve_voice_target)
        .await
        .unwrap_or(None)
        .is_some();
    Json(VoiceStatus { configured })
}

/// 严格百分号编码(RFC3986 unreserved 之外全编码)。
fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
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
fn signed_rtasr_url(
    app_id: &str,
    access_key_id: &str,
    access_key_secret: &str,
) -> Result<String, String> {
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
    if base.ends_with('&') {
        base.pop();
    }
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
#[allow(deprecated)] // ring 虽被标弃(主推 aws-lc-rs), 体积更小且满足本项目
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

/// WebSocket 流类型与拆分后的读写半部(本地直连与云端代理共用, 下游转发零差异)。
type TgSocket = tokio_tungstenite::WebSocketStream<
    tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
>;
type TgSink = futures_util::stream::SplitSink<TgSocket, TgMessage>;
type TgReader = futures_util::stream::SplitStream<TgSocket>;

/// 建连失败的统一结果: code/message 回给浏览器(不含签名 URL/令牌原文), log 仅记服务端。
struct ConnectError {
    code: &'static str,
    message: String,
    log: String,
}

/// 本地直连讯飞失败的归类(沿用原逻辑): 401/403 引导检查凭证, 其余引导检查网络。
/// 原始错误 Display 可能携带带签名/凭证的完整 URL, 日志剥掉查询串后才允许输出。
fn local_connect_failure(raw: &str) -> ConnectError {
    let brief = raw.split('?').next().unwrap_or("").to_string();
    let auth_fail = raw.contains("401")
        || raw.contains("403")
        || raw.contains("Unauthorized")
        || raw.contains("Forbidden");
    if auth_fail {
        ConnectError {
            code: "xf_auth",
            message: "讯飞鉴权失败，请检查语音识别凭证配置（APP_ID/API_KEY/API_SECRET）".to_string(),
            log: brief,
        }
    } else {
        ConnectError {
            code: "xf_network",
            message: "连接讯飞识别服务失败，请检查网络后重试".to_string(),
            log: brief,
        }
    }
}

/// 云端代理建连失败归类: 401/403=访问令牌有误; 503=服务端令牌或上游凭据未就绪; 404=基址错。
fn cloud_connect_failure(status: Option<u16>, raw: &str) -> ConnectError {
    let brief = raw.split('?').next().unwrap_or("").to_string();
    match status {
        Some(code @ (401 | 403)) => ConnectError {
            code: "xf_auth",
            message: "云端语音代理鉴权失败，请检查访问令牌配置（CCFLASH_RELAY_HOST_TOKEN）"
                .to_string(),
            log: format!("连接云端语音代理鉴权失败(HTTP {code}): {brief}"),
        },
        Some(503) => ConnectError {
            code: "xf_network",
            message: "云端语音代理未就绪，请稍后重试或检查服务端令牌与讯飞语音凭证配置"
                .to_string(),
            log: format!("云端语音代理未就绪(HTTP 503): {brief}"),
        },
        Some(404) => ConnectError {
            code: "xf_network",
            message: "云端语音代理地址不可用（HTTP 404），请检查服务基址配置（CCFLASH_RELAY_URL）"
                .to_string(),
            log: format!("云端语音代理地址不可用(HTTP 404): {brief}"),
        },
        Some(code) => ConnectError {
            code: "xf_network",
            message: format!("连接云端语音识别服务失败（HTTP {code}），请检查服务配置后重试"),
            log: format!("连接云端语音代理失败(HTTP {code}): {brief}"),
        },
        None => ConnectError {
            code: "xf_network",
            message: "连接云端语音识别服务失败，请检查网络和服务地址后重试".to_string(),
            log: format!("连接云端语音代理失败: {brief}"),
        },
    }
}

fn classify_cloud_connect_error(
    err: &tokio_tungstenite::tungstenite::Error,
) -> ConnectError {
    let status = match err {
        tokio_tungstenite::tungstenite::Error::Http(resp) => Some(resp.status().as_u16()),
        _ => None,
    };
    cloud_connect_failure(status, &err.to_string())
}

/// 建连 + 拆分: sink 供音频上行与 Pong, stream 交独立下行任务(本地直连讯飞)。
async fn connect_xfyun(
    creds: &(String, String, String),
) -> Result<(TgSink, TgReader), String> {
    let url = signed_rtasr_url(&creds.0, &creds.1, &creds.2)
        .map_err(|error| format!("生成讯飞连接签名失败: {error}"))?;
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

/// 建连 + 拆分(云端代理): `{ws(s)://base}/cloud/iflytek` + `Authorization: Bearer <token>`。
/// 返回类型与 connect_xfyun 完全一致, 后续转发循环无需区分目标。
async fn connect_cloud_ws(cfg: &CloudProxyConfig) -> Result<(TgSink, TgReader), ConnectError> {
    let address_err = |log: String| ConnectError {
        code: "xf_network",
        message: "云端语音代理地址无效，请检查服务基址配置（CCFLASH_RELAY_URL）".to_string(),
        log,
    };
    let ws_url = cfg
        .ws_url(cloud_proxy::IFLYTEK_PATH)
        .map_err(|e| address_err(format!("生成云端语音代理地址失败: {e}")))?;
    let mut req = ws_url
        .as_str()
        .into_client_request()
        .map_err(|e| address_err(format!("构造云端语音代理握手请求失败: {e}")))?;
    let auth = axum::http::HeaderValue::from_str(&format!("Bearer {}", cfg.token())).map_err(
        |e| ConnectError {
            code: "xf_auth",
            message: "云端语音代理访问令牌格式非法，请检查 CCFLASH_RELAY_HOST_TOKEN".to_string(),
            log: format!("云端语音代理令牌无法写入请求头: {e}"),
        },
    )?;
    req.headers_mut()
        .insert(axum::http::header::AUTHORIZATION, auth);
    // 与直连同口径: 握手限时 30s, 防止代理/网络挂起时占死语音会话与并发名额
    let connect = tokio_tungstenite::connect_async(req);
    let (stream, resp) = tokio::time::timeout(std::time::Duration::from_secs(30), connect)
        .await
        .map_err(|_| ConnectError {
            code: "xf_network",
            message: "连接云端语音识别服务超时(30s)，请检查网络后重试".to_string(),
            log: "连接云端语音代理超时(30s)".to_string(),
        })?
        .map_err(|e| classify_cloud_connect_error(&e))?;
    eprintln!("[voice] 云端代理升级响应: {:?}", resp.status());
    let (sink, rstream) = stream.split();
    Ok((sink, rstream))
}

/// 讯飞语音转写代理: 浏览器上行二进制帧(16k/16bit/单声道 raw PCM 小端, 二进制直传),
/// 下行文本帧(JSON: ready/result/end/error)。一个 WS 连接 = 一个讯飞会话。
/// 上游发送失败回 `error/xf_send`；未录音收尾回 `end/no_audio`；`end/done` 仅随最终结果。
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
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "该设备语音连接过多，请稍后再试",
        );
    };
    let kick = ws_kick().subscribe();
    let ws = ws.max_message_size(64 * 1024).max_frame_size(16 * 1024);
    ws.on_upgrade(move |socket| async move {
        let _voice_permit = voice_permit;
        let _voice_peer_slot = voice_peer_slot;
        voice_proxy(socket, peer, kick).await
    })
}

fn upstream_send_failure() -> String {
    serde_json::json!({
        "type": "error",
        "code": "xf_send",
        "message": "语音数据未能完整发送至识别服务，请重试"
    })
    .to_string()
}

async fn send_upstream_frame<S>(
    sink: &mut S,
    frame: TgMessage,
    timeout: std::time::Duration,
) -> bool
where
    S: futures_util::Sink<TgMessage> + Unpin,
{
    matches!(
        tokio::time::timeout(timeout, sink.send(frame)).await,
        Ok(Ok(()))
    )
}

fn final_voice_result(v: &serde_json::Value) -> bool {
    v["msg_type"].as_str() == Some("result")
        && v.pointer("/data/ls").and_then(|x| x.as_bool()) == Some(true)
}

async fn voice_proxy(
    mut client: WebSocket,
    peer: std::net::IpAddr,
    mut kick: tokio::sync::broadcast::Receiver<()>,
) {
    eprintln!("[voice] proxy 开始 ← {peer}");
    // 凭证文件可能在网络盘/慢速外接盘: 同步盘 IO 经 spawn_blocking, 不占 async worker
    let target = tokio::task::spawn_blocking(resolve_voice_target)
        .await
        .unwrap_or(None);
    let Some(target) = target else {
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.send(AxumMessage::Text(
                serde_json::json!({"type": "error", "code": "not_configured",
                "message": NOT_CONFIGURED_MSG})
                .to_string(),
            )),
        )
        .await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), client.close()).await;
        return;
    };
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        client.send(AxumMessage::Text(
            serde_json::json!({"type": "ready"}).to_string(),
        )),
    )
    .await;

    // 讯飞下行 → 主循环; 浏览器音频 → 下行任务。空 Vec = 结束标识(发 {"end":true})。
    // bounded(64) + await 背压: unbounded 在讯飞侧消费停摆时内存无界增长,
    // release 为 panic=abort → OOM 直接杀死整个服务(2026-12-07 审查 P2)
    let (to_client, mut from_xf) = tokio::sync::mpsc::channel::<String>(64);
    let (to_xf, from_audio) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
    // 移交唯一的发送端，任务退出时主循环才能检测到通道关闭。
    let mut channels = Some((to_client, from_audio));
    let mut xf_connected = false;
    let mut stop_sent = false;
    let mut last_client_activity = std::time::Instant::now();
    const IDLE_CLIENT_SECS: std::time::Duration = std::time::Duration::from_secs(30);

    loop {
        tokio::select! {
            frame = client.recv() => {
                let Some(frame) = frame else { break; };
                last_client_activity = std::time::Instant::now();
                match frame {
                    Ok(AxumMessage::Binary(bytes)) if !bytes.is_empty() && !stop_sent => {
                        if !xf_connected {
                            // connect_async 最长 30s: 不与 kick 竞争时, 服务停运/踢出
                            // 必须等连接超时才被处理(遍2 P2-5) —— kick 先到则放弃连接
                            let connect_fut = async {
                                match &target {
                                    VoiceTarget::Local(creds) => connect_xfyun(creds)
                                        .await
                                        .map_err(|raw| local_connect_failure(&raw)),
                                    VoiceTarget::Cloud(cfg) => connect_cloud_ws(cfg).await,
                                }
                            };
                            tokio::pin!(connect_fut);
                            let connected = tokio::select! {
                                res = &mut connect_fut => Some(res),
                                _ = kick.recv() => None,
                            };
                            match connected {
                                None => {
                                    eprintln!("[voice] 服务停运/踢出, 放弃讯飞连接");
                                    break;
                                }
                                Some(Ok((mut sink, mut rstream))) => {
                                    xf_connected = true;
                                    // 下行+上行共用任务: sink 独占(音频/结束/Pong 都由它发)
                                    let Some((to_client, mut audio_rx)) = channels.take() else { break; };
                                    tokio::spawn(async move {
                                        loop {
                                            if to_client.is_closed() { break; }
                                            let frame = tokio::select! {
                                                _ = to_client.closed() => break,
                                                msg = rstream.next() => {
                                                    match msg {
                                                        Some(Ok(TgMessage::Text(text))) => {
                                                            if to_client.send(text).await.is_err() { break; }
                                                            continue;
                                                        }
                                                        Some(Ok(TgMessage::Ping(payload))) => {
                                                            // 讯飞心跳必须回 Pong, 否则网关正常关闭会话
                                                            TgMessage::Pong(payload)
                                                        }
                                                        Some(Ok(TgMessage::Close(_))) => {
                                                            let _ = to_client.send(serde_json::json!({"type": "end", "reason": "xf_closed"}).to_string()).await;
                                                            break;
                                                        }
                                                        Some(Ok(_)) => continue,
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
                                                            TgMessage::Text(end)
                                                        }
                                                        Some(bytes) => TgMessage::Binary(bytes),
                                                        None => break,
                                                    }
                                                }
                                            };
                                            if !send_upstream_frame(&mut sink, frame, VOICE_IO_TIMEOUT).await {
                                                eprintln!("[voice] 讯飞发送失败或超时");
                                                let _ = to_client.send(upstream_send_failure()).await;
                                                break;
                                            }
                                        }
                                        // close 无超时会因讯飞侧 TCP 半开永久挂起(task+TLS 会话泄漏, 遍3中4)
                                        drop(to_client);
                                        let _ = tokio::time::timeout(VOICE_IO_TIMEOUT, sink.close()).await;
                                    });
                                }
                                Some(Err(e)) => {
                                    // 失败原因已按目标归类: e.log 仅含脱敏描述, e.code/e.message 回给浏览器
                                    eprintln!("[voice] {}", e.log);
                                    let _ = tokio::time::timeout(
                                        std::time::Duration::from_secs(5),
                                        client.send(AxumMessage::Text(
                                            serde_json::json!({
                                                "type": "error",
                                                "code": e.code,
                                                "message": e.message
                                            })
                                            .to_string(),
                                        )),
                                    )
                                    .await;
                                    break;
                                }
                            }
                        }
                        // Keep the main loop responsive, but fail the session instead of dropping PCM.
                        if to_xf.try_send(bytes.to_vec()).is_err() {
                            let _ = tokio::time::timeout(
                                VOICE_IO_TIMEOUT,
                                client.send(AxumMessage::Text(upstream_send_failure())),
                            ).await;
                            break;
                        }
                    }
                    Ok(AxumMessage::Text(text)) if text == "stop" && !stop_sent => {
                        // 尚未连上讯飞: 直接结束，不伪造识别完成。
                        // 否则客户端要等 8s 兜底才释放麦克风(第三轮深检)
                        if !xf_connected {
                            let _ = tokio::time::timeout(
                                VOICE_IO_TIMEOUT,
                                client.send(AxumMessage::Text(
                                    serde_json::json!({"type": "end", "reason": "no_audio"}).to_string())),
                            )
                            .await;
                            break;
                        }
                        // Queue the end marker after all accepted PCM; no completion until the final result.
                        if !matches!(tokio::time::timeout(
                            VOICE_IO_TIMEOUT,
                            to_xf.send(Vec::new()),
                        ).await, Ok(Ok(()))) {
                            let _ = tokio::time::timeout(
                                VOICE_IO_TIMEOUT,
                                client.send(AxumMessage::Text(upstream_send_failure())),
                            ).await;
                            break;
                        }
                        stop_sent = true;
                    }
                    Ok(AxumMessage::Close(_)) => break,
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            _ = kick.recv() => {
                eprintln!("[voice] 服务停运/踢出, 关闭语音会话");
                break;
            }
            _ = tokio::time::sleep_until(tokio::time::Instant::from(last_client_activity + IDLE_CLIENT_SECS)) => {
                eprintln!("[voice] 客户端空闲超时, 关闭语音会话");
                break;
            }
            line = from_xf.recv(), if xf_connected => {
                let Some(line) = line else { break; };   // 下行任务结束
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else { continue; };
                if !matches!(tokio::time::timeout(VOICE_IO_TIMEOUT, client.send(AxumMessage::Text(v.to_string()))).await, Ok(Ok(()))) {
                    break;
                }
                // 讯飞回最终结果(data.ls=true)后会话即完成: 显式发 end(done) 再停收上行。
                // 不发的话前端只能靠 ws.onclose 判断, 会把"正常说完"误报为连接中断
                // (第二轮深检 P2)
                if matches!(v["type"].as_str(), Some("error" | "end")) {
                    break;
                }
                if final_voice_result(&v) {
                    let _ = tokio::time::timeout(
                        VOICE_IO_TIMEOUT,
                        client.send(AxumMessage::Text(
                            serde_json::json!({"type": "end", "reason": "done"}).to_string(),
                        )),
                    )
                    .await;
                    break;
                }
            }
        }
    }
    drop(from_xf);
    drop(to_xf);
    let _ = tokio::time::timeout(VOICE_IO_TIMEOUT, client.close()).await;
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
        let pos = wav
            .windows(4)
            .position(|w| w == b"data")
            .expect("WAV 缺少 data 块");
        let pcm = &wav[pos + 8..]; // RIFF+fmt+FLLR 头之后为真实 PCM

        eprintln!("连接讯飞...");
        let (mut sink, mut rstream) = connect_xfyun(&creds).await.unwrap();
        use tokio_tungstenite::tungstenite::Message;
        // 首块音频(1280B) + 实时节奏(40ms/1280B)
        sink.send(Message::Binary(pcm[..1280].to_vec()))
            .await
            .unwrap();
        eprintln!("首块已发, 开始读响应...");
        let mut final_text = String::new();
        let mut saw_result = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(25);
        let mut sent = 1280usize;
        loop {
            if std::time::Instant::now() > deadline {
                eprintln!("超时退出");
                break;
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    #[tokio::test]
    async fn voice_upstream_write_rejects_error_and_timeout() {
        let pcm = || TgMessage::Binary(vec![1, 2]);
        let mut healthy = Box::pin(futures_util::sink::unfold((), |(), frame| async move {
            assert_eq!(frame, TgMessage::Binary(vec![1, 2]));
            Ok::<_, std::io::Error>(())
        }));
        assert!(send_upstream_frame(&mut healthy, pcm(), VOICE_IO_TIMEOUT).await);

        let mut disconnected = Box::pin(futures_util::sink::unfold((), |(), _| async {
            Err::<(), _>(std::io::ErrorKind::BrokenPipe)
        }));
        assert!(!send_upstream_frame(&mut disconnected, pcm(), VOICE_IO_TIMEOUT).await);

        let mut stalled = Box::pin(futures_util::sink::unfold((), |(), _| {
            std::future::pending::<Result<(), std::io::Error>>()
        }));
        assert!(
            !send_upstream_frame(&mut stalled, pcm(), std::time::Duration::from_millis(1)).await
        );
    }

    #[test]
    fn voice_done_requires_final_transcription_result() {
        let frame = |kind, last| serde_json::json!({"msg_type": kind, "data": {"ls": last}});
        assert!(final_voice_result(&frame("result", true)));
        assert!(!final_voice_result(&frame("result", false)));
        assert!(!final_voice_result(&frame("status", true)));
        let error = serde_json::from_str::<serde_json::Value>(&upstream_send_failure()).unwrap();
        assert_eq!(error["type"], "error");
        assert!(!final_voice_result(&error));
    }

    fn cloud_cfg(base: &str) -> CloudProxyConfig {
        CloudProxyConfig::from_parts(base, &"z".repeat(32)).unwrap()
    }

    #[test]
    fn local_xfyun_credentials_take_priority_over_cloud() {
        let local = Some(("app".into(), "key".into(), "secret".into()));
        match select_voice_target(local, Some(cloud_cfg("https://cloud.example.com"))) {
            Some(VoiceTarget::Local((a, k, s))) => {
                assert_eq!(
                    (a.as_str(), k.as_str(), s.as_str()),
                    ("app", "key", "secret")
                );
            }
            _ => panic!("有本地凭证时必须直连讯飞"),
        }
        assert!(matches!(
            select_voice_target(None, Some(cloud_cfg("https://cloud.example.com"))),
            Some(VoiceTarget::Cloud(_))
        ));
        assert!(select_voice_target(None, None).is_none());
    }

    #[test]
    fn cloud_connect_failure_maps_status_codes() {
        for status in [401u16, 403] {
            let auth = cloud_connect_failure(Some(status), "HTTP error: Unauthorized");
            assert_eq!(auth.code, "xf_auth");
            assert!(auth.message.contains("CCFLASH_RELAY_HOST_TOKEN"));
            assert!(auth.log.contains(&format!("HTTP {status}")));
        }
        let unready = cloud_connect_failure(Some(503), "HTTP error: 503 Service Unavailable");
        assert_eq!(unready.code, "xf_network");
        assert!(unready.message.contains("未就绪"));
        let not_found = cloud_connect_failure(Some(404), "HTTP error: 404 Not Found");
        assert_eq!(not_found.code, "xf_network");
        assert!(not_found.message.contains("CCFLASH_RELAY_URL"));
        let other = cloud_connect_failure(Some(500), "HTTP error: 500 Internal Server Error");
        assert_eq!(other.code, "xf_network");
        assert!(other.message.contains("500"));
        let net = cloud_connect_failure(None, "IO error: connection refused");
        assert_eq!(net.code, "xf_network");
        assert!(net.message.contains("网络"));
        // 脱敏: 即使原始错误带查询串, 日志与回给前端的 message 也不含其中内容
        let signed = cloud_connect_failure(None, "connect failed wss://host/ast?signature=SECRET");
        assert!(!signed.log.contains("SECRET"));
        assert!(!signed.message.contains("SECRET"));
    }

    #[test]
    fn local_connect_failure_keeps_auth_split_and_strips_signed_query() {
        let auth = local_connect_failure(
            "连接讯飞失败: HTTP error: 401 Unauthorized wss://x/ast?signature=abc",
        );
        assert_eq!(auth.code, "xf_auth");
        assert!(auth.message.contains("APP_ID/API_KEY/API_SECRET"));
        assert!(!auth.log.contains("signature") && !auth.log.contains("abc"));
        let net = local_connect_failure("连接讯飞失败: IO error: refused");
        assert_eq!(net.code, "xf_network");
        assert!(net.message.contains("网络"));
    }

    async fn spawn_status_responder(response: &'static str) -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf).await;
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        addr
    }

    #[tokio::test]
    async fn cloud_connect_http_errors_are_classified() {
        let auth_addr = spawn_status_responder(
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await;
        let err = match connect_cloud_ws(&cloud_cfg(&format!("http://{auth_addr}"))).await {
            Ok(_) => panic!("401 握手不应成功"),
            Err(e) => e,
        };
        assert_eq!(err.code, "xf_auth");
        assert!(err.message.contains("访问令牌"));

        let unready_addr = spawn_status_responder(
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await;
        let err = match connect_cloud_ws(&cloud_cfg(&format!("http://{unready_addr}"))).await {
            Ok(_) => panic!("503 握手不应成功"),
            Err(e) => e,
        };
        assert_eq!(err.code, "xf_network");
        assert!(err.message.contains("未就绪"));
    }

    #[tokio::test]
    async fn cloud_connect_sends_bearer_to_prefixed_ws_path() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let token = "t".repeat(32);
        let (tx, rx) = tokio::sync::oneshot::channel::<(String, String)>();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut captured_path = String::new();
            let mut captured_auth = String::new();
            let ws = tokio_tungstenite::accept_hdr_async(stream, |req: &Request, resp: Response| {
                captured_path = req.uri().path().to_string();
                captured_auth = req
                    .headers()
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                Ok(resp)
            })
            .await
            .expect("服务端握手失败");
            let _ = tx.send((captured_path, captured_auth));
            // 保持连接存活, 等客户端拿到握手结果并检查鉴权头后再释放
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            drop(ws);
        });

        let cfg = CloudProxyConfig::from_parts(&format!("http://{addr}/ccflash"), &token).unwrap();
        let connected = connect_cloud_ws(&cfg).await;
        let (path, auth) = rx.await.unwrap();
        assert_eq!(path, "/ccflash/cloud/iflytek");
        assert_eq!(auth, format!("Bearer {token}"));
        match connected {
            Ok((mut sink, _reader)) => {
                sink.send(TgMessage::Text(r#"{"end":true}"#.to_string()))
                    .await
                    .unwrap();
            }
            Err(e) => panic!("云端握手应成功: {} / {}", e.code, e.message),
        }
        let _ = server.await;
    }

    /// 从讯飞/云端代理的大模型版结果帧提取当前文本(data.cn.st.rt[].ws[].cw[].w)。
    fn result_text(v: &serde_json::Value) -> String {
        let mut seg = String::new();
        if let Some(rts) = v.pointer("/data/cn/st/rt").and_then(|x| x.as_array()) {
            for rt in rts {
                if let Some(wss) = rt.pointer("/ws").and_then(|x| x.as_array()) {
                    for w in wss {
                        if let Some(cws) = w.pointer("/cw").and_then(|x| x.as_array()) {
                            for c in cws {
                                if let Some(s) = c.get("w").and_then(|x| x.as_str()) {
                                    seg.push_str(s);
                                }
                            }
                        }
                    }
                }
            }
        }
        seg
    }

    /// 真实云端语音端到端冒烟(默认忽略; 需真实基址/令牌与 16k 单声道 PCM wav, 不打印令牌):
    /// ```bash
    /// CCFLASH_RELAY_URL=https://cloud.example.com CCFLASH_RELAY_HOST_TOKEN=... \
    /// CCFLASH_E2E_VOICE_WAV=/tmp/qc-fix/voice-test.wav \
    ///   cargo test --lib cloud_voice_live -- --ignored --nocapture
    /// ```
    /// 可选 CCFLASH_E2E_VOICE_EXPECT 断言最终文本包含指定内容。
    #[tokio::test]
    #[ignore = "需要真实 CCFLASH_RELAY_URL/CCFLASH_RELAY_HOST_TOKEN 与测试音频"]
    async fn cloud_voice_live_roundtrip() {
        ensure_crypto_provider();
        let cfg = CloudProxyConfig::from_env()
            .expect("缺少有效的 CCFLASH_RELAY_URL/CCFLASH_RELAY_HOST_TOKEN");
        let wav_path = std::env::var("CCFLASH_E2E_VOICE_WAV")
            .expect("需要 CCFLASH_E2E_VOICE_WAV 指向 16k 单声道 PCM wav");
        let wav = std::fs::read(&wav_path).expect("读取测试音频失败");
        let pos = wav
            .windows(4)
            .position(|w| w == b"data")
            .expect("WAV 缺少 data 块");
        let data_len =
            u32::from_le_bytes([wav[pos + 4], wav[pos + 5], wav[pos + 6], wav[pos + 7]]) as usize;
        let start = pos + 8;
        let end = (start + data_len).min(wav.len());
        let pcm = &wav[start..end];
        assert!(pcm.len() >= 1280, "测试音频过短(至少 40ms PCM)");

        let (mut sink, mut reader) = match connect_cloud_ws(&cfg).await {
            Ok(parts) => parts,
            Err(e) => panic!("连接云端语音代理失败: {} / {}", e.code, e.message),
        };
        // 首块即时发(触发云端建会话), 后续按 40ms/1280B 实时节奏, 发完再发 {"end":true}
        sink.send(TgMessage::Binary(pcm[..1280].to_vec()))
            .await
            .unwrap();
        let mut sent = 1280usize;
        let mut ended = false;
        // 与前端同口径累积: st.type "0"=已确定段(追加), "1"=中间段(覆盖), 最终文本=确定+中间
        let mut committed = String::new();
        let mut interim = String::new();
        let mut saw_result = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(25);
        loop {
            if std::time::Instant::now() > deadline {
                eprintln!("[cloud-voice-live] 超时退出");
                break;
            }
            tokio::select! {
                msg = reader.next() => {
                    match msg {
                        Some(Ok(TgMessage::Text(t))) => {
                            let v: serde_json::Value = serde_json::from_str(&t).unwrap_or_default();
                            let action = v.get("action").and_then(|a| a.as_str())
                                .or_else(|| v.get("msg_type").and_then(|a| a.as_str()))
                                .unwrap_or("");
                            match action {
                                "started" => eprintln!("[cloud-voice-live] 会话已开始"),
                                "result" => {
                                    saw_result = true;
                                    let seg = result_text(&v);
                                    let st_type = v.pointer("/data/cn/st/type").and_then(|x| x.as_str()).unwrap_or("");
                                    if st_type == "0" {
                                        committed.push_str(&seg);
                                        interim.clear();
                                    } else if !seg.is_empty() {
                                        interim = seg;
                                    }
                                    let is_last = v.pointer("/data/ls").and_then(|x| x.as_bool()).unwrap_or(false);
                                    eprintln!(
                                        "[cloud-voice-live] 转写: committed={committed:?} interim={interim:?} (last={is_last})"
                                    );
                                    if is_last {
                                        break;
                                    }
                                }
                                "error" => panic!("云端语音返回错误帧: {t}"),
                                _ => {}
                            }
                        }
                        Some(Ok(TgMessage::Ping(payload))) => {
                            let _ = sink.send(TgMessage::Pong(payload)).await;
                        }
                        Some(Ok(TgMessage::Close(c))) => {
                            eprintln!("[cloud-voice-live] 对端关闭: {c:?}");
                            break;
                        }
                        Some(Ok(_)) => {}
                        Some(Err(e)) => {
                            eprintln!("[cloud-voice-live] 读错误: {e}");
                            break;
                        }
                        None => {
                            eprintln!("[cloud-voice-live] 流结束");
                            break;
                        }
                    }
                }
                _ = tokio::time::sleep(std::time::Duration::from_millis(40)) => {
                    if sent < pcm.len() {
                        let end = (sent + 1280).min(pcm.len());
                        if let Err(e) = sink.send(TgMessage::Binary(pcm[sent..end].to_vec())).await {
                            eprintln!("[cloud-voice-live] 发送音频失败: {e}");
                            break;
                        }
                        sent = end;
                    } else if !ended {
                        ended = true;
                        let f = serde_json::json!({"end": true});
                        if let Err(e) = sink.send(TgMessage::Text(f.to_string())).await {
                            eprintln!("[cloud-voice-live] 发送结束帧失败: {e}");
                            break;
                        }
                    }
                }
            }
        }
        let final_text = format!("{committed}{interim}");
        eprintln!("[cloud-voice-live] 最终转写: {final_text:?}");
        assert!(
            !final_text.trim().is_empty(),
            "真实云端语音未返回转写文本(收到结果帧={saw_result})"
        );
        if let Ok(expect) = std::env::var("CCFLASH_E2E_VOICE_EXPECT") {
            assert!(
                final_text.contains(&expect),
                "转写结果未包含期望文本 {expect:?}: {final_text:?}"
            );
        }
    }
}
