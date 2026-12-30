#![cfg_attr(target_os = "linux", allow(dead_code))] // Linux 目标: 消费端在其他平台门控内, 允许跨平台死代码(2026-12-21 CI)
use super::model::{PublicSnapshot, SHARE_PROTOCOL_VERSION};
use super::supervisor::{supervisor, ShareError};
use super::webrtc_signaling::{parse_browser_signal, BrowserSignal};
use super::worker;
use axum::{
    extract::{
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
        ConnectInfo, DefaultBodyLimit, Json,
    },
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Router,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const SHARE_COOKIE: &str = "ccshare_v5";
const MAX_CLAIM_BODY: usize = 4 * 1024;
const MAX_PAIR_BODY: usize = 16 * 1024;
const MAX_WS_TEXT: usize = 16 * 1024;
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const VIEWER_IDLE_PING: Duration = Duration::from_secs(20);

pub(crate) fn router() -> Router<PathBuf> {
    Router::new()
        .route("/share", get(share_page))
        .route(
            "/api/share/v5/claim",
            post(claim).layer(DefaultBodyLimit::max(MAX_CLAIM_BODY)),
        )
        .route(
            "/api/share/v6/pair/claim",
            post(pair_claim).layer(DefaultBodyLimit::max(MAX_PAIR_BODY)),
        )
        .route(
            "/api/share/v6/pair/status",
            post(pair_status).layer(DefaultBodyLimit::max(MAX_PAIR_BODY)),
        )
        .route(
            "/api/share/v6/devices/resolve",
            post(local_device_resolve).layer(DefaultBodyLimit::max(MAX_PAIR_BODY)),
        )
        .route(
            "/api/share/v6/pair/offer",
            post(local_pair_offer).layer(DefaultBodyLimit::max(MAX_PAIR_BODY)),
        )
        .route(
            "/api/share/v6/connect/request",
            post(local_connect_request).layer(DefaultBodyLimit::max(MAX_PAIR_BODY)),
        )
        .route(
            "/api/share/v6/connect/status",
            post(local_connect_status).layer(DefaultBodyLimit::max(MAX_PAIR_BODY)),
        )
        .route(
            "/api/share/v6/connect/session",
            post(local_connect_session).layer(DefaultBodyLimit::max(MAX_PAIR_BODY)),
        )
        .route("/ws/share", get(share_ws))
}

#[allow(clippy::result_large_err)]
fn lan_only(addr: SocketAddr) -> Result<(), Response> {
    if direct_lan_ip(addr.ip()) {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, Json(serde_json::json!({
            "ok": false, "code": "lan-only", "error": "连接码仅限局域网使用"
        }))).into_response())
    }
}

pub(crate) fn direct_lan_ip(ip: IpAddr) -> bool {
    match crate::server::discovery::normalize_peer(ip) {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local() || ip.is_loopback(),
    }
}

fn local_result(result: Result<Value, (u16, Value)>) -> Response {
    match result {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err((status, body)) => (
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
            Json(body),
        ).into_response(),
    }
}

async fn local_device_resolve(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(body): Json<Value>,
) -> Response {
    if let Err(response) = lan_only(addr) { return response; }
    let identity = match super::device_identity::load_shared_identity() {
        Ok(identity) => identity,
        Err(error) => return (StatusCode::SERVICE_UNAVAILABLE, Json(serde_json::json!({"ok": false, "error": error.message}))).into_response(),
    };
    // probe=true: 仅凭目标设备地址获取公开的签名设备登记(deviceId/公钥/名称/平台)。
    // 不涉及任何连接码, 供控制器在发码前核对指纹; 连接码仍必须经 connect/request 校验。
    let probe = body.get("probe").and_then(Value::as_bool) == Some(true);
    let code = body.get("controlCode").and_then(Value::as_str);
    let id = body.get("deviceId").and_then(Value::as_str);
    let probe_only = probe && code.is_none() && id.is_none();
    if !probe_only && code.is_some() && !access_code_admit(addr.ip(), code == Some(identity.access_code())) {
        return (StatusCode::TOO_MANY_REQUESTS, Json(serde_json::json!({"ok": false, "code": "code-rate-limited", "error": "连接码尝试过于频繁，请稍后重试"}))).into_response();
    }
    if !probe_only
        && ((code.is_none() && id.is_none())
            || code.is_some_and(|value| value != identity.access_code())
            || id.is_some_and(|value| value != identity.device_id()))
    {
        return (StatusCode::NOT_FOUND, Json(serde_json::json!({"ok": false, "code": "device-not-found", "error": "此设备的连接码不匹配"}))).into_response();
    }
    let issued = super::model::unix_ms();
    let name = super::pairing::local_device_name();
    let platform = super::pairing::local_platform();
    let signature = identity.sign_fields(
        b"CCFLASH-DEVICE-REGISTER-V1\0",
        &[
            identity.device_id().as_bytes(), identity.public_key().as_bytes(),
            identity.control_code().as_bytes(), name.as_bytes(), platform.as_bytes(),
            issued.to_string().as_bytes(),
        ],
    );
    // 码绑定证明(12-27 深检 P0): 应答方对自己 access_code 与查询方 nonce 的 HMAC
    // 再做设备签名 —— 客户端用"用户输入的码"重算 HMAC 后验签, 证明应答者持有该码。
    // 没有它, 恶意邻居可自签自洽登记冒充解析结果并截获用户填的授权码。
    let code_proof = code.as_ref().and_then(|code| {
        let nonce = body.get("nonce").and_then(Value::as_str)?;
        Some(identity.sign_fields(
            b"CCFLASH-CODE-PROOF-V1\0",
            &[code.as_bytes(), nonce.as_bytes()],
        ))
    });
    let mut response = serde_json::json!({
        "ok": true,
        "device": {
            "deviceId": identity.device_id(), "publicKey": identity.public_key(),
            "controlCode": identity.control_code(), "name": name,
            "platform": platform, "issuedAtMs": issued
        },
        "signature": signature
    });
    if let Some(proof) = code_proof {
        response["codeProof"] = Value::String(proof);
    }
    (StatusCode::OK, Json(response)).into_response()
}

/// 控制码只有六位；按来源限速，成功也不能绕过正在生效的锁定窗口。
fn access_code_admit(ip: IpAddr, valid: bool) -> bool {
    static ATTEMPTS: OnceLock<Mutex<HashMap<IpAddr, (u32, Instant)>>> = OnceLock::new();
    let ip = match crate::server::discovery::normalize_peer(ip) {
        IpAddr::V6(v6) => {
            let s = v6.segments();
            IpAddr::V6(std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
        }
        ip => ip,
    };
    let mut attempts = ATTEMPTS.get_or_init(|| Mutex::new(HashMap::new()))
        .lock().unwrap_or_else(|error| error.into_inner());
    let now = Instant::now();
    attempts.retain(|_, (_, seen)| now.duration_since(*seen) < Duration::from_secs(15 * 60));
    let entry = attempts.entry(ip).or_insert((0, now));
    if entry.0 >= 5 && now.duration_since(entry.1) < Duration::from_secs(15 * 60) {
        return false;
    }
    if valid {
        attempts.remove(&ip);
        return true;
    }
    entry.0 = entry.0.saturating_add(1);
    entry.1 = now;
    true
}

#[cfg(test)]
mod access_code_tests {
    use super::*;

    #[test]
    fn access_code_limits_attempts_and_ipv6_address_rotation() {
        let ip: IpAddr = "192.0.2.231".parse().unwrap();
        for _ in 0..4 { assert!(access_code_admit(ip, false)); }
        assert!(access_code_admit(ip, false));
        assert!(!access_code_admit(ip, true));
        let first: IpAddr = "fd12:3456:789a:1::1".parse().unwrap();
        let second: IpAddr = "fd12:3456:789a:1::2".parse().unwrap();
        for _ in 0..5 { assert!(access_code_admit(first, false)); }
        assert!(!access_code_admit(second, true));
    }

    #[test]
    fn direct_lan_boundary_excludes_overlay_networks() {
        assert!(direct_lan_ip("192.168.1.2".parse().unwrap()));
        assert!(!direct_lan_ip("100.64.1.2".parse().unwrap()));
        assert!(!direct_lan_ip("8.8.8.8".parse().unwrap()));
    }
}

async fn local_pair_offer(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(response) = lan_only(addr) { return response; }
    let origin = headers.get(header::HOST).and_then(|host| host.to_str().ok())
        .map(|host| format!("http://{host}"));
    let Some(origin) = origin.filter(|origin| local_origin_is_ours(origin)) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let result = (|| {
        let identity = super::device_identity::load_shared_identity()?;
        if body.get("hostDeviceId").and_then(Value::as_str) != Some(identity.device_id()) {
            return Err(super::device_identity::DeviceIdentityError::new("pair-host-mismatch", "目标设备身份不匹配"));
        }
        let offer = super::pairing::create_remote_offer(&identity)?;
        let link = super::pairing::encode_invite(&identity, &offer, &origin)?;
        Ok::<_, super::device_identity::DeviceIdentityError>(serde_json::json!({
            "ok": true, "pairingLink": link,
            "pairingId": offer.get("pairingId"), "code": offer.get("code"),
            "expiresAtMs": offer.get("expiresAtMs"), "expiresInSec": offer.get("expiresInSec")
        }))
    })();
    match result {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({"ok": false, "code": error.code, "error": error.message}))).into_response(),
    }
}

fn local_origin_is_ours(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw) else { return false; };
    let Some(ip) = url.host_str().and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok()) else { return false; };
    let (_, port, _) = crate::server::status();
    url.scheme() == "http" && url.port_or_known_default() == Some(port)
        && url.path() == "/" && url.query().is_none() && url.fragment().is_none()
        && url.username().is_empty() && url.password().is_none()
        && direct_lan_ip(ip)
        && if_addrs::get_if_addrs().is_ok_and(|ifs| ifs.iter().any(|interface| interface.ip() == ip))
}

async fn local_connect_request(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(body): Json<Value>,
) -> Response {
    if let Err(response) = lan_only(addr) { return response; }
    let Some(admission) = crate::server::ShareAdmission::capture() else {
        return local_result(Err((
            503,
            serde_json::json!({"ok": false, "code": "service-stopped", "error": "共享服务已停止"}),
        )));
    };
    if body.get("authorization").and_then(Value::as_str) == Some("control-code") {
        let identity = match super::device_identity::load_shared_identity() {
            Ok(identity) => identity,
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        };
        let valid = body.get("hostControlCode").and_then(Value::as_str) == Some(identity.access_code());
        if !access_code_admit(addr.ip(), valid) {
            return (StatusCode::TOO_MANY_REQUESTS, Json(serde_json::json!({"ok": false, "code": "code-rate-limited", "error": "连接码尝试过于频繁，请稍后重试"}))).into_response();
        }
    }
    match tokio::task::spawn_blocking(move || {
        super::local_connect::handle_connect_request(body, admission)
    })
    .await
    {
        Ok(result) => local_result(result),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn local_connect_status(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(response) = lan_only(addr) { return response; }
    let origin = headers.get(header::HOST).and_then(|host| host.to_str().ok())
        .map(|host| format!("http://{host}"));
    let Some(origin) = origin.filter(|origin| local_origin_is_ours(origin)) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match tokio::task::spawn_blocking(move || super::local_connect::handle_connect_status_request(body)).await {
        Ok(Ok(mut value)) => {
            if let Ok(identity) = super::device_identity::load_shared_identity() {
                if let Err(error) = super::active_connect::retarget_status_response(&mut value, &identity, &origin) {
                    return (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({"ok": false, "code": error.code, "error": error.message}))).into_response();
                }
            } else { return StatusCode::SERVICE_UNAVAILABLE.into_response(); }
            local_result(Ok(value))
        }
        Ok(result) => local_result(result),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// 发起端自动重连监测(2026-12-30): 查询/结束创建者自己的会话, 不返回任何 URL,
/// 无需 status 端点那样的 origin 改写。
async fn local_connect_session(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(response) = lan_only(addr) { return response; }
    let origin = headers.get(header::HOST).and_then(|host| host.to_str().ok())
        .map(|host| format!("http://{host}"));
    if !origin.as_deref().is_some_and(local_origin_is_ours) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    match tokio::task::spawn_blocking(move || super::local_connect::handle_connect_session_request(body)).await {
        Ok(result) => local_result(result),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn share_page() -> Response {
    let html = include_str!("viewer.html");
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self' ws: wss:; img-src 'self' data:; font-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
            ),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        Html(html),
    )
        .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaimRequest {
    ticket: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ClaimResponse {
    ok: bool,
    session: PublicSnapshot,
}

async fn claim(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<ClaimRequest>,
) -> Response {
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("浏览器");
    let name = browser_name(user_agent);
    // Set-Cookie 构建必须先于票据消费校验(遍4低6): resume token 为 URL_SAFE
    // base64(A-Za-z0-9_-), 模板段为常量 —— 先用模板预检头值合法性, 构建"成功才
    // 消费"; SHARE_COOKIE 常量若被改出非法字符, 直接 500 且票据未动。
    if HeaderValue::from_str(&format!(
        "{SHARE_COOKIE}=; HttpOnly; SameSite=Strict; Path=/"
    ))
    .is_err()
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({
                "ok": false,
                "code": "claim-internal",
                "error": "共享响应构建失败，请重试"
            })),
        )
            .into_response();
    }
    match supervisor().claim(&body.ticket, name, user_agent, &addr.ip().to_string()) {
        Ok(claimed) => {
            let cookie = format!(
                "{SHARE_COOKIE}={}; HttpOnly; SameSite=Strict; Path=/",
                claimed.resume_token
            );
            let Ok(cookie_value) = HeaderValue::from_str(&cookie) else {
                // 双保险(实际不可达: token 为 URL_SAFE base64 且模板已预检)。
                // 旧行为回 ok:true + 清码 cookie —— 票据已消费却宣称成功, 恢复
                // 凭证永远发不出去。改为回滚票据并回 500。
                supervisor().unclaim(
                    &claimed.snapshot.session_id,
                    &body.ticket,
                    &claimed.resume_token,
                );
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    [(header::CACHE_CONTROL, "no-store")],
                    Json(serde_json::json!({
                        "ok": false,
                        "code": "claim-internal",
                        "error": "共享响应构建失败，共享链接仍有效，请重试"
                    })),
                )
                    .into_response();
            };
            let mut response = Json(ClaimResponse {
                ok: true,
                session: claimed.snapshot,
            })
            .into_response();
            response
                .headers_mut()
                .insert(header::SET_COOKIE, cookie_value);
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        Err(error) => share_error_response(error),
    }
}

async fn pair_claim(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(body): Json<Value>,
) -> Response {
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        if !allow_pair_claim(addr.ip()) {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::CACHE_CONTROL, "no-store")],
                Json(serde_json::json!({
                    "ok": false,
                    "code": "pairing-rate-limited",
                    "error": "配对请求过于频繁，请稍后再试"
                })),
            )
                .into_response();
        }
        let result = tokio::task::spawn_blocking(move || {
            let identity = super::device_identity::load_shared_identity()
                .map_err(|error| (error.code, error.message))?;
            let claim = serde_json::from_value::<super::pairing::PairingClaim>(body)
                .map_err(|_| ("pairing-claim-invalid", "配对请求格式无效".to_string()))?;
            super::pairing::verify_claim(&identity, claim)
                .map_err(|error| (error.code, error.message))
        })
        .await
        .unwrap_or_else(|error| Err(("pairing-task-failed", format!("配对任务执行失败: {error}"))));
        match result {
            Ok(mut value) => {
                super::supervisor().record_identity_audit(
                    "pair-verify",
                    "ok",
                    format!(
                        "pairing={} device={}",
                        value
                            .get("pairingId")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown"),
                        value
                            .get("device")
                            .and_then(|device| device.get("deviceId"))
                            .and_then(Value::as_str)
                            .unwrap_or("unknown")
                    ),
                );
                if let Some(object) = value.as_object_mut() {
                    object.insert("ok".into(), Value::Bool(true));
                }
                (
                    StatusCode::OK,
                    [(header::CACHE_CONTROL, "no-store")],
                    Json(value),
                )
                    .into_response()
            }
            Err((code, message)) => (
                StatusCode::CONFLICT,
                [(header::CACHE_CONTROL, "no-store")],
                Json(serde_json::json!({
                    "ok": false,
                    "code": code,
                    "error": message
                })),
            )
                .into_response(),
        }
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        let _ = (addr, body);
        (
            StatusCode::NOT_FOUND,
            [(header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({
                "ok": false,
                "code": "identity-feature-unavailable",
                "error": "当前构建未启用设备身份能力"
            })),
        )
            .into_response()
    }
}

async fn pair_status(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(body): Json<Value>,
) -> Response {
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        if !allow_pair_status(addr.ip()) {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::CACHE_CONTROL, "no-store")],
                Json(serde_json::json!({
                    "ok": false,
                    "code": "pair-status-rate-limited",
                    "error": "配对状态查询过于频繁，请稍后再试"
                })),
            )
                .into_response();
        }
        match serde_json::from_value::<super::pairing::PairStatusRequest>(body)
            .map_err(|_| ("pair-status-invalid", "配对状态请求格式无效".to_string()))
            .and_then(|request| {
                super::pairing::pair_status(request).map_err(|error| (error.code, error.message))
            }) {
            Ok(mut value) => {
                if let Some(object) = value.as_object_mut() {
                    object.insert("ok".into(), Value::Bool(true));
                }
                (
                    StatusCode::OK,
                    [(header::CACHE_CONTROL, "no-store")],
                    Json(value),
                )
                    .into_response()
            }
            Err((code, message)) => (
                StatusCode::CONFLICT,
                [(header::CACHE_CONTROL, "no-store")],
                Json(serde_json::json!({
                    "ok": false,
                    "code": code,
                    "error": message
                })),
            )
                .into_response(),
        }
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        let _ = (addr, body);
        (
            StatusCode::NOT_FOUND,
            [(header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({
                "ok": false,
                "code": "identity-feature-unavailable",
                "error": "当前构建未启用设备身份能力"
            })),
        )
            .into_response()
    }
}

#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
fn allow_pair_claim(ip: std::net::IpAddr) -> bool {
    static WINDOWS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<std::net::IpAddr, MessageBudget>>,
    > = std::sync::OnceLock::new();
    let windows = WINDOWS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let now = Instant::now();
    let mut windows = windows
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if windows.len() > 4096 {
        windows.retain(|_, budget| {
            now.saturating_duration_since(budget.started) < Duration::from_secs(60)
        });
    }
    windows
        .entry(ip)
        .or_insert_with(|| MessageBudget::new(10, Duration::from_secs(60)))
        .allow(now)
}

#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
fn allow_pair_status(ip: std::net::IpAddr) -> bool {
    static WINDOWS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<std::net::IpAddr, MessageBudget>>,
    > = std::sync::OnceLock::new();
    let windows = WINDOWS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let now = Instant::now();
    let mut windows = windows
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if windows.len() > 4096 {
        windows.retain(|_, budget| {
            now.saturating_duration_since(budget.started) < Duration::from_secs(60)
        });
    }
    windows
        .entry(ip)
        .or_insert_with(|| MessageBudget::new(120, Duration::from_secs(60)))
        .allow(now)
}

async fn share_ws(
    ws: WebSocketUpgrade,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let Ok(ws_permit) = crate::server::ws_permits().try_acquire() else {
        return crate::server::err(StatusCode::SERVICE_UNAVAILABLE, "共享连接数已达上限");
    };
    let Some(peer_slot) =
        crate::server::peer_slot_try_acquire(addr.ip(), 4, crate::server::PeerSlotKind::Ws)
    else {
        return crate::server::err(
            StatusCode::TOO_MANY_REQUESTS,
            "该设备共享连接过多，请稍后再试",
        );
    };
    let resume = cookie_value(&headers, SHARE_COOKIE);
    ws.max_message_size(MAX_WS_TEXT)
        .max_frame_size(MAX_WS_TEXT)
        .on_upgrade(move |socket| async move {
            let _ws_permit = ws_permit;
            let _peer_slot = peer_slot;
            handle_viewer_socket(socket, resume, addr).await;
        })
}

#[cfg(all(feature = "share-desktop", feature = "phone-mirror", not(target_os = "android")))]
struct PhoneLink {
    target: crate::phone_mirror::manager::RemotePhone,
    epoch: u64,
    offer: Option<tokio::sync::oneshot::Receiver<String>>,
    deadline: Option<Instant>,
}

async fn handle_viewer_socket(
    mut socket: WebSocket,
    resume_token: Option<String>,
    addr: SocketAddr,
) {
    let Some(resume_token) = resume_token else {
        send_error(
            &mut socket,
            "resume-missing",
            "请重新使用共享链接加入",
            true,
        )
        .await;
        return;
    };
    let hello = match tokio::time::timeout(HELLO_TIMEOUT, wait_for_hello(&mut socket)).await {
        Ok(Ok(hello)) => hello,
        Ok(Err(message)) => {
            send_error(&mut socket, "hello-invalid", &message, true).await;
            return;
        }
        Err(_) => {
            send_error(&mut socket, "hello-timeout", "连接握手超时", true).await;
            return;
        }
    };
    let auth = match supervisor().authenticate(&hello.session_id, &resume_token) {
        Ok(auth) => auth,
        Err(error) => {
            send_error_with_reason(
                &mut socket,
                &error.code,
                &error.message,
                error.reason.as_deref(),
                true,
            )
            .await;
            return;
        }
    };
    let mut events = supervisor().subscribe();
    let mut realtime = supervisor().subscribe_realtime();
    if send_state(&mut socket, &auth.snapshot).await.is_err() {
        supervisor().viewer_disconnected(&hello.session_id, &auth.viewer_id, auth.connection_seq);
        return;
    }
    if let Some(offer) = supervisor().current_webrtc_offer(&hello.session_id) {
        if socket.send(Message::Text(offer)).await.is_err() {
            supervisor().viewer_disconnected(&hello.session_id, &auth.viewer_id, auth.connection_seq);
            return;
        }
    }
    let mut ping = tokio::time::interval(VIEWER_IDLE_PING);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut message_budget = MessageBudget::new(120, Duration::from_secs(1));
    #[cfg(all(feature = "share-desktop", feature = "phone-mirror", not(target_os = "android")))]
    let mut phone: Option<PhoneLink> = None;
    let mut phone_tick = tokio::time::interval(Duration::from_millis(100));
    phone_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        #[cfg(all(feature = "share-desktop", feature = "phone-mirror", not(target_os = "android")))]
        let watching_phone = phone.is_some();
        #[cfg(not(all(feature = "share-desktop", feature = "phone-mirror", not(target_os = "android"))))]
        let watching_phone = false;
        tokio::select! {
            _ = phone_tick.tick(), if watching_phone => {
                #[cfg(all(feature = "share-desktop", feature = "phone-mirror", not(target_os = "android")))]
                if let Some(link) = phone.as_mut() {
                    let epoch = supervisor().phone_control_epoch(&hello.session_id, &auth.viewer_id, auth.connection_seq);
                    if epoch != Some(link.epoch) || link.target.stopped()
                        || link.deadline.is_some_and(|d| Instant::now() >= d)
                    {
                        phone = None;
                        send_error(&mut socket, "phone-mirror-ended", "手机投屏已结束、授权失效或协商超时", false).await;
                    } else if let Some(rx) = &mut link.offer {
                        if let Ok(sdp) = rx.try_recv() {
                            link.offer = None;
                            link.deadline = Some(Instant::now() + Duration::from_secs(10));
                            let payload = serde_json::json!({
                                "v": SHARE_PROTOCOL_VERSION, "type": "phone-mirror-offer",
                                "sdp": sdp, "ice": [],
                            });
                            if socket.send(Message::Text(payload.to_string())).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            }
            message = socket.recv() => {
                match message {
                    Some(Ok(Message::Text(text))) => {
                        if text.len() > MAX_WS_TEXT {
                            send_error(&mut socket, "message-too-large", "消息超过限制", false).await;
                            continue;
                        }
                        if !message_budget.allow(Instant::now()) {
                            #[cfg(all(feature = "share-desktop", feature = "phone-mirror", not(target_os = "android")))]
                            if phone.take().is_some() {
                                send_error(&mut socket, "phone-mirror-ended", "消息过于频繁，手机投屏已停止", false).await;
                            }
                            send_error(
                                &mut socket,
                                "rate-limited",
                                "该观看会话消息过于频繁",
                                false,
                            )
                            .await;
                            continue;
                        }
                        if !handle_viewer_message(
                            &mut socket,
                            &auth.viewer_id,
                            &hello.session_id,
                            text.as_str(),
                            #[cfg(all(feature = "share-desktop", feature = "phone-mirror", not(target_os = "android")))]
                            (auth.connection_seq, &mut phone),
                        ).await {
                            break;
                        }
                    }
                    Some(Ok(Message::Binary(_))) => {
                        send_error(&mut socket, "binary-unsupported", "不支持的二进制消息", false).await;
                    }
                    Some(Ok(Message::Ping(data))) => {
                        let _ = socket.send(Message::Pong(data)).await;
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
            event = events.recv() => {
                match event {
                    Ok(snapshot) if snapshot.session_id == hello.session_id => {
                        if send_state(&mut socket, &snapshot).await.is_err()
                            || snapshot.state.is_terminal()
                        {
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        if let Some(snapshot) = supervisor().current_snapshot() {
                            if snapshot.session_id == hello.session_id
                                && send_state(&mut socket, &snapshot).await.is_err()
                            {
                                break;
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
            message = realtime.recv() => {
                match message {
                    Ok(payload) => {
                        if socket.send(Message::Text(payload)).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = ping.tick() => {
                if !supervisor().touch_viewer(&hello.session_id, &auth.viewer_id) {
                    send_error(&mut socket, "viewer-expired", "观看会话已过期", true).await;
                    break;
                }
                let payload = serde_json::json!({
                    "v": SHARE_PROTOCOL_VERSION,
                    "type": "ping",
                    "peer": addr.ip().to_string(),
                });
                if socket.send(Message::Text(payload.to_string())).await.is_err() {
                    break;
                }
            }
        }
    }
    #[cfg(all(feature = "share-desktop", feature = "phone-mirror", not(target_os = "android")))]
    drop(phone);
    supervisor().viewer_disconnected(&hello.session_id, &auth.viewer_id, auth.connection_seq);
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code: 1000,
            reason: "closed".into(),
        })))
        .await;
}

struct MessageBudget {
    limit: u32,
    window: Duration,
    started: Instant,
    used: u32,
}

impl MessageBudget {
    fn new(limit: u32, window: Duration) -> Self {
        Self {
            limit,
            window,
            started: Instant::now(),
            used: 0,
        }
    }

    fn allow(&mut self, now: Instant) -> bool {
        if now.saturating_duration_since(self.started) >= self.window {
            self.started = now;
            self.used = 0;
        }
        if self.used >= self.limit {
            return false;
        }
        self.used = self.used.saturating_add(1);
        true
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HelloMessage {
    #[serde(default)]
    v: u8,
    #[serde(rename = "type")]
    kind: String,
    session_id: String,
}

async fn wait_for_hello(socket: &mut WebSocket) -> Result<HelloMessage, String> {
    loop {
        match socket.recv().await {
            Some(Ok(Message::Text(text))) => {
                if text.len() > MAX_WS_TEXT {
                    return Err("握手消息超过限制".into());
                }
                let hello: HelloMessage =
                    serde_json::from_str(text.as_str()).map_err(|_| "握手格式无效")?;
                if hello.v != SHARE_PROTOCOL_VERSION {
                    return Err("协议版本不匹配".into());
                }
                if hello.kind != "hello" || hello.session_id.len() < 8 {
                    return Err("首包必须包含 sessionId".into());
                }
                return Ok(hello);
            }
            Some(Ok(Message::Ping(data))) => {
                let _ = socket.send(Message::Pong(data)).await;
            }
            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                return Err("连接在握手前关闭".into());
            }
            _ => {}
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ViewerMessage {
    #[serde(default)]
    v: u8,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    session_id: String,
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    epoch: u64,
}

async fn handle_viewer_message(
    socket: &mut WebSocket,
    viewer_id: &str,
    session_id: &str,
    text: &str,
    #[cfg(all(feature = "share-desktop", feature = "phone-mirror", not(target_os = "android")))]
    (connection_seq, phone): (u64, &mut Option<PhoneLink>),
) -> bool {
    let message: ViewerMessage = match serde_json::from_str(text) {
        Ok(message) => message,
        Err(_) => {
            send_error(socket, "message-invalid", "消息格式无效", false).await;
            return true;
        }
    };
    if message.v != SHARE_PROTOCOL_VERSION {
        send_error(socket, "version-mismatch", "协议版本不匹配", false).await;
        return true;
    }
    if !message.session_id.is_empty() && message.session_id != session_id {
        send_error(socket, "session-mismatch", "会话标识不匹配", false).await;
        return true;
    }
    match message.kind.as_str() {
        "ping" => {
            if !supervisor().touch_viewer(session_id, viewer_id) {
                send_error(socket, "viewer-expired", "观看会话已过期", true).await;
                return false;
            }
            let payload = serde_json::json!({
                "v": SHARE_PROTOCOL_VERSION,
                "type": "pong"
            });
            socket
                .send(Message::Text(payload.to_string()))
                .await
                .is_ok()
        }
        "request-control" => {
            match supervisor().request_control(session_id, viewer_id, message.revision) {
                Ok(snapshot) => send_state(socket, &snapshot).await.is_ok(),
                Err(error) => {
                    send_error_with_reason(
                        socket,
                        &error.code,
                        &error.message,
                        error.reason.as_deref(),
                        false,
                    )
                    .await;
                    true
                }
            }
        }
        // 观看端主动断开 = 结束会话(AirHand 式: 控制端离开即断开, 不留可恢复占位)
        "end" => {
            supervisor().viewer_end(session_id, viewer_id);
            true
        }
        "release-control" => match supervisor().release_control(session_id, viewer_id) {
            Ok(snapshot) => send_state(socket, &snapshot).await.is_ok(),
            Err(error) => {
                send_error_with_reason(
                    socket,
                    &error.code,
                    &error.message,
                    error.reason.as_deref(),
                    false,
                )
                .await;
                true
            }
        },
        #[cfg(all(feature = "share-desktop", feature = "phone-mirror", not(target_os = "android")))]
        "phone-mirror-start" | "phone-mirror-answer" | "phone-mirror-input" | "phone-mirror-stop" => {
            let Some(epoch) = supervisor().phone_control_epoch(session_id, viewer_id, connection_seq)
                .filter(|epoch| phone.as_ref().is_none_or(|link| link.epoch == *epoch))
            else {
                *phone = None;
                send_error(
                    socket,
                    "phone-control-not-granted",
                    "手机投屏远程操控未获批准：请先取得对宿主的控制权",
                    false,
                )
                .await;
                return true;
            };
            if message.kind == "phone-mirror-stop" {
                *phone = None;
                let payload = serde_json::json!({
                    "v": SHARE_PROTOCOL_VERSION, "type": "phone-mirror-stopped"
                });
                return socket.send(Message::Text(payload.to_string())).await.is_ok();
            }
            if message.kind == "phone-mirror-start" {
                if phone.is_some() {
                    return true;
                }
                match crate::phone_mirror::manager::RemotePhone::start() {
                    Ok((target, offer)) => *phone = Some(PhoneLink {
                        target, epoch, offer: Some(offer),
                        deadline: Some(Instant::now() + Duration::from_secs(8)),
                    }),
                    Err(error) => send_error(socket, "phone-mirror-offer-failed", &error, false).await,
                }
                return true;
            }
            let Some(link) = phone.as_mut() else {
                send_error(socket, "phone-mirror-inactive", "请先启动手机画面", false).await;
                return true;
            };
            if link.offer.is_some() || link.deadline.is_some_and(|d| Instant::now() >= d) {
                *phone = None;
                send_error(socket, "phone-mirror-inactive", "手机投屏尚未就绪或已超时", false).await;
                return true;
            }
            let value = serde_json::from_str::<Value>(text).unwrap_or_default();
            if message.kind == "phone-mirror-input" {
                if let Err(error) = link.target.input(&value["event"]) {
                    *phone = None;
                    send_error(socket, "phone-mirror-input-failed", &error, false).await;
                }
                return true;
            }
            let sdp = value["sdp"].as_str().unwrap_or_default();
            match link.target.answer(sdp) {
                Ok(()) => {
                    link.deadline = None;
                    let payload = serde_json::json!({
                        "v": SHARE_PROTOCOL_VERSION,
                        "type": "phone-mirror-answer-accepted"
                    });
                    socket.send(Message::Text(payload.to_string())).await.is_ok()
                }
                Err(error) => {
                    *phone = None;
                    send_error(socket, "phone-mirror-answer-failed", &error, false).await;
                    true
                }
            }
        }
        "start-input" => match supervisor().start_input(session_id, viewer_id, message.epoch) {
            Ok(snapshot) => send_state(socket, &snapshot).await.is_ok(),
            Err(error) => {
                send_error_with_reason(
                    socket,
                    &error.code,
                    &error.message,
                    error.reason.as_deref(),
                    false,
                )
                .await;
                true
            }
        },
        "media-answer" => match parse_browser_signal(text, session_id) {
            Ok(BrowserSignal::Answer { sdp }) => {
                if !supervisor().media_signal_allowed(session_id) {
                    send_error(
                        socket,
                        "media-signal-not-allowed",
                        "当前会话尚未获准建立媒体连接",
                        false,
                    )
                    .await;
                    return true;
                }
                match worker::submit_browser_answer(session_id, sdp) {
                    Ok(()) => {
                        let payload = serde_json::json!({
                            "v": SHARE_PROTOCOL_VERSION,
                            "type": "webrtc-answer-accepted"
                        });
                        socket
                            .send(Message::Text(payload.to_string()))
                            .await
                            .is_ok()
                    }
                    Err(error) => {
                        send_error(socket, "media-worker-unavailable", &error, false).await;
                        true
                    }
                }
            }
            Ok(_) => {
                send_error(socket, "signal-unsupported", "仅接受 SDP answer", false).await;
                true
            }
            Err(error) => {
                send_error(socket, error.code, error.message, false).await;
                true
            }
        },
        "ice" => match parse_browser_signal(text, session_id) {
            Ok(_) => {
                send_error(
                    socket,
                    "trickle-ice-unsupported",
                    "当前使用完整 SDP，不接受 trickle ICE",
                    false,
                )
                .await;
                true
            }
            Err(error) => {
                send_error(socket, error.code, error.message, false).await;
                true
            }
        },
        "telemetry" => match parse_browser_signal(text, session_id) {
            Ok(BrowserSignal::Telemetry(sample)) => {
                if let Some(quality) = supervisor().viewer_telemetry(
                    session_id,
                    viewer_id,
                    sample.frames_decoded,
                    sample.frames_dropped,
                    sample.queue_ms,
                    sample.rtt_ms,
                    sample.bitrate_bps,
                ) {
                    let _ = worker::set_quality(session_id, quality);
                }
                true
            }
            Ok(_) => {
                send_error(socket, "signal-unsupported", "遥测消息格式无效", false).await;
                true
            }
            Err(error) => {
                send_error(socket, error.code, error.message, false).await;
                true
            }
        },
        "media-offer" => {
            match parse_browser_signal(text, session_id) {
                Err(error) => send_error(socket, error.code, error.message, false).await,
                Ok(_) => {
                    send_error(socket, "signal-unsupported", "浏览器 offer 不被接受", false).await
                }
            }
            true
        }
        _ => {
            send_error(socket, "message-unsupported", "不支持的消息类型", false).await;
            true
        }
    }
}

async fn send_state(socket: &mut WebSocket, snapshot: &PublicSnapshot) -> Result<(), ()> {
    let payload = serde_json::json!({
        "v": SHARE_PROTOCOL_VERSION,
        "type": "state",
        "session": snapshot
    });
    socket
        .send(Message::Text(payload.to_string()))
        .await
        .map_err(|_| ())
}

async fn send_error(socket: &mut WebSocket, code: &str, message: &str, close: bool) {
    send_error_with_reason(socket, code, message, None, close).await;
}

/// 带机器可读原因的错误帧(session-ended 携带宿主 ended_reason 等), 观看端据此
/// 给出可操作文案; 无原因时与 send_error 等价(reason 为 null)。
async fn send_error_with_reason(
    socket: &mut WebSocket,
    code: &str,
    message: &str,
    reason: Option<&str>,
    close: bool,
) {
    let payload = serde_json::json!({
        "v": SHARE_PROTOCOL_VERSION,
        "type": "error",
        "code": code,
        "message": message,
        "reason": reason,
        "close": close
    });
    let _ = socket.send(Message::Text(payload.to_string())).await;
    if close {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: 1008,
                reason: code.to_string().into(),
            })))
            .await;
    }
}

fn share_error_response(error: ShareError) -> Response {
    let status = match error.code.as_str() {
        "ticket-invalid" | "ticket-consumed" => StatusCode::UNAUTHORIZED,
        _ => StatusCode::CONFLICT,
    };
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "ok": false,
            "code": error.code,
            "error": error.message
        })),
    )
        .into_response()
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    for header in headers.get_all(header::COOKIE).iter() {
        let Ok(raw) = header.to_str() else {
            continue;
        };
        for part in raw.split(';') {
            let Some((key, value)) = part.trim().split_once('=') else {
                continue;
            };
            if key == name
                && (20..=256).contains(&value.len())
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn browser_name(user_agent: &str) -> &'static str {
    let ua = user_agent.to_ascii_lowercase();
    if ua.contains("edg/") {
        "Edge 浏览器"
    } else if ua.contains("chrome/") || ua.contains("crios/") {
        "Chrome 浏览器"
    } else if ua.contains("firefox/") || ua.contains("fxios/") {
        "Firefox 浏览器"
    } else if ua.contains("safari/") {
        "Safari 浏览器"
    } else {
        "浏览器会话"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn websocket_message_budget_resets_by_window() {
        let now = Instant::now();
        let mut budget = MessageBudget::new(2, Duration::from_secs(1));
        assert!(budget.allow(now));
        assert!(budget.allow(now));
        assert!(!budget.allow(now));
        assert!(budget.allow(now + Duration::from_secs(2)));
    }

    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    #[test]
    fn pairing_http_budget_rate_limits_by_source() {
        let ip = "203.0.113.219".parse().expect("ip");
        for _ in 0..10 {
            assert!(allow_pair_claim(ip));
        }
        assert!(!allow_pair_claim(ip));
    }

    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    #[test]
    fn pairing_status_budget_allows_polling() {
        let ip = "203.0.113.220".parse().expect("ip");
        for _ in 0..120 {
            assert!(allow_pair_status(ip));
        }
        assert!(!allow_pair_status(ip));
    }
}
