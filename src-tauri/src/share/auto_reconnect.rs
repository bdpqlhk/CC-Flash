//! 可信直连无感重连(2026-12-30 用户指令「做成和 AirHand 一样的机制」)。
//!
//! AirHand 模型: 一次配对长期有效, 控制端掉线后按退避自动重连, 只有宿主显式
//! 撤销(断开/忘记设备)才停。映射到 CC Flash:
//! - 「配对」= 可信设备库(连接码直连/可信设备连接已落地, 宿主自动批准);
//! - 「会话内重连」= 控制页自身按退避重连 WS/媒体(viewer.html), 同一会话续控;
//! - 「会话级重连」= 本模块: 控制窗口打开后每 2s 用签名请求查询宿主上"自己创建的
//!   那个会话", 会话因非用户意图结束(恢复窗口超时/宿主重启/引擎异常)或宿主不可达
//!   时, 自动用可信设备凭据重新发起直连(新会话)并把控制窗口导航过去;
//! - 「撤销」= 宿主结束共享 / 观看端主动断开 / 宿主拒绝信任 → 停止重连并提示。
//!
//! 用户关闭控制窗口 → 签名请求结束会话(controller-closed)并停止监测, 不留占位。
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(desktop)]
use tauri::Manager;

use super::{
    active_connect::{
        clear_outgoing, create_request, create_session_request, create_status_request,
        register_outgoing, runtime_generation, verify_response, ConnectLevel, ConnectResponse,
        ConnectSessionAction,
    },
    device_commands::{error_value, post_json_value_with_timeout, resolve_lan_device},
    device_identity::load_shared_identity,
    trust_store::{trust_store_lock, TrustLevel, TrustedDeviceStore},
};

/// 轮询间隔: 控制页掉线时 WS 自身按秒级重连, 这里只管会话级, 2s 足够
const POLL_INTERVAL: Duration = Duration::from_secs(2);
const POLL_TIMEOUT: Duration = Duration::from_secs(3);
/// 重新拨号超时: 重连时引擎已就绪, 不需要首连的 60s 窗口
const DIAL_TIMEOUT: Duration = Duration::from_secs(15);
/// 重连退避 2/4/8s(AirHand 网络错误退避上限同为 8s)
const RECONNECT_BACKOFF_SECS: [u64; 3] = [2, 4, 8];
/// 宿主连续不可达的最长等待: 超过即放弃并提示(合盖/重启一般 1~2 分钟内回来)
const GIVE_UP_AFTER: Duration = Duration::from_secs(10 * 60);
/// 宿主不可达多久后开始尝试重新拨号(短抖动交给控制页自身的 WS 重连)
const DIAL_AFTER_UNREACHABLE: Duration = Duration::from_secs(4);
/// 宿主可达却连续拨号/导航失败的次数上限(响应校验失败等, 不无限循环)
const MAX_CONSECUTIVE_FAILURES: usize = 5;
/// 旧版宿主(无 /connect/session 端点)直接返回 404: 静默停用会话级重连
const UNSUPPORTED_STATUS: u16 = 404;

/// 用户意图的结束原因: 不再自动重连(AirHand「撤销停止自动重连」)
const USER_INTENT_REASONS: &[&str] = &["host-ended", "viewer-ended", "host-denied", "controller-closed"];

/// 最近一次成功直连的目标信息(发起端自动重连的唯一凭据来源)。
#[derive(Clone, Debug)]
pub(crate) struct ReconnectTarget {
    pub(crate) host_device_id: String,
    pub(crate) host_public_key: String,
    pub(crate) host_url: String,
    pub(crate) request_id: String,
    pub(crate) host_name: String,
}

struct State {
    /// 成功直连后、控制窗口打开前暂存的目标(begin 时消费)
    pending: Option<ReconnectTarget>,
    /// 运行中的监测目标(控制窗口关闭时据此结束宿主会话)
    running: Option<ReconnectTarget>,
    cancel: Option<Arc<AtomicBool>>,
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(State {
        pending: None,
        running: None,
        cancel: None,
    }))
}

fn lock_state() -> std::sync::MutexGuard<'static, State> {
    state().lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 连接码直连/可信设备连接成功后记录目标(覆盖旧值; 新连接开始时旧监测已被 stop)。
pub(crate) fn remember_connect(target: ReconnectTarget) {
    lock_state().pending = Some(target);
}

/// 停止监测(不结束宿主会话): 新连接开始、关闭/切换控制窗口、撤销设备时调用。
pub(crate) fn stop() {
    let mut state = lock_state();
    state.pending = None;
    state.running = None;
    if let Some(cancel) = state.cancel.take() {
        cancel.store(true, Ordering::SeqCst);
    }
}

/// 控制窗口已打开: 若有暂存目标且与窗口 URL 同源则启动监测。返回是否启动。
#[cfg(desktop)]
pub(crate) fn begin(
    app: &tauri::AppHandle,
    controller_url: &str,
    device_name: Option<String>,
) -> bool {
    let Some(mut target) = lock_state().pending.take() else {
        return false;
    };
    let same_origin = reqwest::Url::parse(controller_url)
        .ok()
        .zip(reqwest::Url::parse(&target.host_url).ok())
        .is_some_and(|(a, b)| a.origin() == b.origin());
    if !same_origin {
        return false;
    }
    if let Some(name) = device_name.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
        target.host_name = name.to_string();
    }
    stop();
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut state = lock_state();
        state.running = Some(target.clone());
        state.cancel = Some(cancel.clone());
    }
    tauri::async_runtime::spawn(monitor(app.clone(), target, cancel));
    true
}

/// 控制窗口被用户关闭: 结束宿主会话(等价 AirHand 控制端窗口关闭即断开)并停止监测。
#[cfg(desktop)]
pub(crate) fn controller_closed() {
    let target = lock_state().running.take();
    stop();
    let Some(target) = target else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        if let Err(error) = end_session(&target).await {
            crate::server::push_log_warn(format!(
                "[share] 控制窗口已关闭，结束宿主会话未确认：code={}",
                error.get("code").and_then(Value::as_str).unwrap_or("unknown")
            ));
        }
    });
}

// ── 判定(纯函数, 单测覆盖) ─────────────────────────────────────────────

/// 一次轮询的归一化结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PollOutcome {
    /// 会话仍在(含观看端暂时掉线/Reconnecting)
    Alive,
    /// 会话已结束, 携带宿主 ended_reason
    Ended(String),
    /// 会话不存在/已被替换; active = 宿主当前是否有别人的活跃会话
    Missing { active: bool },
    /// 网络不可达/超时
    Unreachable,
    /// 宿主版本过旧没有该端点
    Unsupported,
    /// 宿主不再信任本机
    TrustDenied,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    /// 什么都不做, 继续轮询
    Continue,
    /// 立即(或按退避后)重新发起直连
    Reconnect,
    /// 停止监测; 文案用于主窗提示(None 静默)
    Stop(Option<&'static str>),
}

/// unreachable_for: 已连续不可达时长; attempt: 本轮已重连失败次数(决定退避)。
pub(crate) fn decide(outcome: &PollOutcome, unreachable_for: Duration) -> Action {
    match outcome {
        PollOutcome::Alive => Action::Continue,
        PollOutcome::Ended(reason) if USER_INTENT_REASONS.contains(&reason.as_str()) => {
            Action::Stop(None)
        }
        // 用户意图之外的结束(恢复窗口超时/媒体超时/引擎异常/服务重启) → 自动重连
        PollOutcome::Ended(_) => Action::Reconnect,
        PollOutcome::Missing { active: true } => {
            Action::Stop(Some("宿主正在被其他设备控制，已停止自动重连"))
        }
        PollOutcome::Missing { active: false } => Action::Reconnect,
        PollOutcome::Unreachable => {
            if unreachable_for >= GIVE_UP_AFTER {
                Action::Stop(Some("长时间无法连接到宿主，已停止自动重连"))
            } else if unreachable_for >= DIAL_AFTER_UNREACHABLE {
                Action::Reconnect
            } else {
                Action::Continue
            }
        }
        PollOutcome::Unsupported => Action::Stop(None),
        PollOutcome::TrustDenied => Action::Stop(Some("对方设备已取消对本机的信任，已停止自动重连")),
    }
}

/// 重新拨号失败后的退避秒数(attempt 从 1 起)。
pub(crate) fn backoff_secs(attempt: usize) -> u64 {
    RECONNECT_BACKOFF_SECS[attempt.saturating_sub(1).min(RECONNECT_BACKOFF_SECS.len() - 1)]
}

// ── 监测循环 ───────────────────────────────────────────────────────────

#[cfg(desktop)]
async fn monitor(app: tauri::AppHandle, mut target: ReconnectTarget, cancel: Arc<AtomicBool>) {
    let mut unreachable_since: Option<Instant> = None;
    let mut attempt = 0usize;
    let mut failures = 0usize;
    // 宿主不可达时只经发现刷新一次地址(DHCP 换址场景), 刷新后仍不通按退避直到放弃
    let mut refreshed_address = false;
    loop {
        if !sleep_unless_cancelled(POLL_INTERVAL, &cancel).await {
            return;
        }
        if app
            .get_webview_window(super::controller_window::CONTROLLER_WINDOW_LABEL)
            .is_none()
        {
            // 窗口销毁事件是主路径; 这里兜底(极少数平台不派发 Destroyed)
            controller_closed();
            return;
        }
        let outcome = poll(&target).await;
        match outcome {
            PollOutcome::Unreachable => {
                unreachable_since.get_or_insert_with(Instant::now);
            }
            _ => unreachable_since = None,
        }
        let unreachable_for = unreachable_since.map(|since| since.elapsed()).unwrap_or_default();
        match decide(&outcome, unreachable_for) {
            Action::Continue => {
                attempt = 0;
                failures = 0;
                continue;
            }
            Action::Stop(message) => {
                stop();
                if let Some(message) = message {
                    notify(&app, message, "error");
                }
                return;
            }
            Action::Reconnect => {}
        }
        // 首次立即拨号, 之后按退避; 退避期间可被取消
        if attempt > 0 {
            let delay = Duration::from_secs(backoff_secs(attempt));
            if !sleep_unless_cancelled(delay, &cancel).await {
                return;
            }
        }
        attempt = attempt.saturating_add(1);
        match reconnect(&target).await {
            Ok((share_url, request_id)) => {
                // reconnect 在飞期间(HTTP 最长 25s)可能已被 stop()/begin()(用户连了新设备)
                // 打断(cancel 置位): 此时无条件写 running 会覆盖新连接的运行目标,
                // 且会把控制窗口导航到旧宿主 —— 丢弃本次结果并退出
                // (2027-01-01 深检 P1: running 槽覆盖竞态)
                if cancel.load(Ordering::SeqCst) {
                    return;
                }
                target.request_id = request_id;
                lock_state().running = Some(target.clone());
                let window = app.get_webview_window(super::controller_window::CONTROLLER_WINDOW_LABEL);
                if window.is_some_and(|window| {
                    super::controller_window::navigate_controller(window, &share_url).is_ok()
                }) {
                    notify(&app, &format!("已自动重新连接「{}」", target.host_name), "success");
                    super::supervisor().record_identity_audit(
                        "auto-reconnect",
                        "ok",
                        format!("host={} request={}", target.host_device_id, target.request_id),
                    );
                    attempt = 0;
                    failures = 0;
                    unreachable_since = None;
                    refreshed_address = false;
                    continue;
                }
                failures += 1;
            }
            Err(error) => {
                let code = error.get("code").and_then(Value::as_str).unwrap_or("");
                let fatal = matches!(
                    code,
                    "connect-trust-denied"
                        | "connect-trust-revoked"
                        | "connect-device-revoked"
                        | "connect-control-not-trusted"
                        | "connect-public-key-mismatch"
                );
                if fatal {
                    stop();
                    notify(
                        &app,
                        error
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("对方设备已取消对本机的信任，已停止自动重连"),
                        "error",
                    );
                    return;
                }
                if code == "session-active" {
                    // 旧会话仍在(控制页已自行续上或他人刚接入): 不计失败, 回到轮询
                    attempt = 0;
                    failures = 0;
                    continue;
                }
                if code == "pairing-host-unreachable" {
                    // 宿主不可达(合盖/重启/换网): 不计失败, 由 decide() 的 GIVE_UP_AFTER
                    // 统一收尾; 地址只经发现刷新一次(DHCP 换址), 之后按退避继续拨号
                    if !refreshed_address {
                        refreshed_address = true;
                        if cancel.load(Ordering::SeqCst) {
                            return;
                        }
                        if let Ok(host_url) =
                            refresh_host_url(&target.host_device_id, &target.host_public_key).await
                        {
                            target.host_url = host_url;
                            lock_state().running = Some(target.clone());
                            attempt = 0;
                            continue;
                        }
                    }
                    continue;
                }
                failures += 1;
                super::supervisor().record_identity_audit(
                    "auto-reconnect",
                    "warn",
                    format!("host={} attempt={attempt} code={code}", target.host_device_id),
                );
            }
        }
        // 宿主可达却连续失败(响应校验/导航失败): 不无限循环
        if failures >= MAX_CONSECUTIVE_FAILURES {
            stop();
            notify(&app, "自动重连多次失败，已停止；请手动重新连接", "error");
        }
    }
}

#[cfg(desktop)]
async fn sleep_unless_cancelled(duration: Duration, cancel: &Arc<AtomicBool>) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(duration) => true,
        _ = wait_cancel(cancel) => false,
    }
}

#[cfg(desktop)]
async fn wait_cancel(cancel: &Arc<AtomicBool>) {
    let cancel = cancel.clone();
    while !cancel.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[cfg(desktop)]
fn notify(app: &tauri::AppHandle, message: &str, kind: &str) {
    use tauri::Emitter;
    let _ = app.emit("app-toast", json!({ "message": message, "type": kind }));
}

/// 轮询宿主会话状态。只有 JSON 响应才进入判定; 404 非 JSON = 旧版宿主。
pub(crate) async fn poll(target: &ReconnectTarget) -> PollOutcome {
    let Ok(identity) = load_shared_identity() else {
        return PollOutcome::TrustDenied;
    };
    let Ok(request) = create_session_request(
        &identity,
        &target.host_device_id,
        &target.request_id,
        ConnectSessionAction::Status,
    ) else {
        return PollOutcome::Unsupported;
    };
    let Ok(payload) = serde_json::to_value(&request) else {
        return PollOutcome::Unsupported;
    };
    let (status, value) = match post_json(
        &format!("{}/api/share/v6/connect/session", target.host_url),
        &payload,
        POLL_TIMEOUT,
    )
    .await
    {
        Ok(response) => response,
        Err(_) => return PollOutcome::Unreachable,
    };
    match value.get("code").and_then(Value::as_str) {
        Some("connect-session-missing") => {
            return PollOutcome::Missing {
                active: value.get("active").and_then(Value::as_bool).unwrap_or(false),
            };
        }
        Some("connect-trust-denied") => return PollOutcome::TrustDenied,
        _ => {}
    }
    let Some(session) = value.get("session").filter(|_| value.get("ok").and_then(Value::as_bool) == Some(true)) else {
        return if status == UNSUPPORTED_STATUS {
            PollOutcome::Unsupported
        } else {
            PollOutcome::Unreachable
        };
    };
    match session.get("state").and_then(Value::as_str) {
        Some("ended") => PollOutcome::Ended(
            session
                .get("endedReason")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ),
        _ if status == UNSUPPORTED_STATUS => PollOutcome::Unsupported,
        Some(_) => PollOutcome::Alive,
        None => PollOutcome::Unreachable,
    }
}

/// POST JSON, 返回 (HTTP 状态, JSON 或 null)。网络层失败才是 Err。
pub(crate) async fn post_json(url: &str, body: &Value, timeout: Duration) -> Result<(u16, Value), String> {
    let response = super::device_commands::shared_http_client()
        .post(url)
        .timeout(timeout)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(|error| error.to_string())?;
    let status = response.status().as_u16();
    let bytes = response.bytes().await.map_err(|error| error.to_string())?;
    if bytes.len() > 64 * 1024 {
        return Err("响应超过大小上限".into());
    }
    let value = serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null);
    Ok((status, value))
}

/// 重新发起可信直连(控制级): 返回 (share_url, 新 request_id)。
/// 失败返回发起端错误值(code 沿用既有口径: session-active / connect-trust-* / 网络)。
pub(crate) async fn reconnect(target: &ReconnectTarget) -> Result<(String, String), Value> {
    let generation = runtime_generation();
    let policy = {
        let _guard = trust_store_lock();
        let store = match TrustedDeviceStore::load_default() {
            Ok(store) => store,
            Err(error) => return Err(error_value(error.code, error.message)),
        };
        let Some(policy) = store.peer_policy(&target.host_device_id) else {
            return Err(error_value("connect-trust-denied", "目标设备不在可信设备库中"));
        };
        if policy.level != TrustLevel::Control {
            return Err(error_value("connect-control-not-trusted", "目标设备没有可信控制权限"));
        }
        policy
    };
    let identity = match load_shared_identity() {
        Ok(identity) => identity,
        Err(error) => return Err(error_value(error.code, error.message)),
    };
    // 地址以最近一次成功直连为准(宿主 IP 未变时零发现开销); 不可达再经发现刷新
    let mut host_url = target.host_url.clone();
    if reqwest::Url::parse(&host_url).is_err() {
        host_url = refresh_host_url(&target.host_device_id, &policy.public_key).await?;
    }
    let request = match create_request(&identity, &target.host_device_id, ConnectLevel::Control) {
        Ok(request) => request,
        Err(error) => return Err(error_value(error.code, error.message)),
    };
    let payload = match serde_json::to_value(&request) {
        Ok(payload) => payload,
        Err(_) => return Err(error_value("connect-request-encode-failed", "无法编码可信连接请求")),
    };
    if let Err(error) = register_outgoing(request.clone(), &policy.public_key, &host_url, generation) {
        return Err(error_value(error.code, error.message));
    }
    let request_id = request.request_id().to_string();
    let cleanup = |error: Value| {
        clear_outgoing(&request_id);
        error
    };
    let (success, value) = match post_json_value_with_timeout(
        &format!("{host_url}/api/share/v6/connect/request"),
        &payload,
        DIAL_TIMEOUT,
    )
    .await
    {
        Ok(response) => response,
        Err(error) => return Err(cleanup(error)),
    };
    if !success || value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(cleanup(value));
    }
    if value.get("state").and_then(Value::as_str) != Some("approved") {
        return Err(cleanup(error_value(
            "connect-code-not-approved",
            "目标设备未自动批准可信连接",
        )));
    }
    let status_request = match create_status_request(&identity, request.host_device_id(), request.request_id()) {
        Ok(request) => request,
        Err(error) => return Err(cleanup(error_value(error.code, error.message))),
    };
    let status_payload = match serde_json::to_value(status_request) {
        Ok(payload) => payload,
        Err(_) => return Err(cleanup(error_value("connect-status-encode-failed", "无法编码可信连接状态请求"))),
    };
    let (status_ok, status_value) = match post_json_value_with_timeout(
        &format!("{host_url}/api/share/v6/connect/status"),
        &status_payload,
        Duration::from_secs(10),
    )
    .await
    {
        Ok(response) => response,
        Err(error) => return Err(cleanup(error)),
    };
    if !status_ok || status_value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(cleanup(status_value));
    }
    let response = match status_value.get("response").cloned() {
        Some(response) => response,
        None => {
            return Err(cleanup(error_value(
                "connect-response-invalid",
                "目标设备未返回可信连接响应",
            )));
        }
    };
    let response = match serde_json::from_value::<ConnectResponse>(response) {
        Ok(response) => response,
        Err(_) => {
            return Err(cleanup(error_value(
                "connect-response-invalid",
                "可信连接响应格式无效",
            )));
        }
    };
    match verify_response(&target.host_public_key, &request, response, &host_url) {
        Ok(share_url) => {
            clear_outgoing(&request_id);
            Ok((share_url, request_id))
        }
        Err(error) => Err(cleanup(error_value(error.code, error.message))),
    }
}

/// 控制窗口关闭 → 结束宿主会话(controller-closed)。尽力而为, 失败只记日志。
pub(crate) async fn end_session(target: &ReconnectTarget) -> Result<(), Value> {
    let identity =
        load_shared_identity().map_err(|error| error_value(error.code, error.message))?;
    let request = create_session_request(
        &identity,
        &target.host_device_id,
        &target.request_id,
        ConnectSessionAction::End,
    )
    .map_err(|error| error_value(error.code, error.message))?;
    let payload = serde_json::to_value(&request)
        .map_err(|_| error_value("connect-session-encode-failed", "无法编码会话结束请求"))?;
    let (status, value) = post_json(
        &format!("{}/api/share/v6/connect/session", target.host_url),
        &payload,
        POLL_TIMEOUT,
    )
    .await
    .map_err(|message| error_value("pairing-host-unreachable", message))?;
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(value)
    }
}

/// 宿主地址失效时经发现刷新(公钥须与可信记录一致, 同可信连接命令的安全路径)。
async fn refresh_host_url(device_id: &str, expected_public_key: &str) -> Result<String, Value> {
    let resolved = resolve_lan_device(json!({ "deviceId": device_id })).await?;
    if resolved.pointer("/device/publicKey").and_then(Value::as_str) != Some(expected_public_key) {
        return Err(json!({
            "ok": false,
            "available": true,
            "code": "connect-public-key-mismatch",
            "securityAlert": true,
            "error": "局域网设备公钥与可信记录不一致，设备身份可能已变化。",
        }));
    }
    resolved
        .get("hostUrl")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| error_value("device-resolve-invalid", "目标设备缺少局域网地址"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> ReconnectTarget {
        ReconnectTarget {
            host_device_id: "dev_host".into(),
            host_public_key: "key".into(),
            host_url: "http://192.168.1.6:1688".into(),
            request_id: "cx_test".into(),
            host_name: "Mac".into(),
        }
    }

    #[test]
    fn user_intent_ends_stop_and_involuntary_ends_reconnect() {
        for reason in USER_INTENT_REASONS {
            assert_eq!(
                decide(&PollOutcome::Ended((*reason).into()), Duration::ZERO),
                Action::Stop(None)
            );
        }
        for reason in [
            "resume-expired",
            "media-reconnect-timeout",
            "viewer-telemetry-timeout",
            "worker-fault",
            "service-stopped",
            "",
        ] {
            assert_eq!(
                decide(&PollOutcome::Ended(reason.into()), Duration::ZERO),
                Action::Reconnect
            );
        }
    }

    #[test]
    fn missing_session_reconnects_unless_host_is_busy() {
        assert_eq!(
            decide(&PollOutcome::Missing { active: false }, Duration::ZERO),
            Action::Reconnect
        );
        assert_eq!(
            decide(&PollOutcome::Missing { active: true }, Duration::ZERO),
            Action::Stop(Some("宿主正在被其他设备控制，已停止自动重连"))
        );
    }

    #[test]
    fn unreachable_dials_after_grace_and_gives_up_eventually() {
        assert_eq!(
            decide(&PollOutcome::Unreachable, Duration::from_secs(1)),
            Action::Continue
        );
        assert_eq!(
            decide(&PollOutcome::Unreachable, DIAL_AFTER_UNREACHABLE),
            Action::Reconnect
        );
        assert_eq!(
            decide(&PollOutcome::Unreachable, GIVE_UP_AFTER),
            Action::Stop(Some("长时间无法连接到宿主，已停止自动重连"))
        );
    }

    #[test]
    fn legacy_host_and_revoked_trust_stop_monitoring() {
        assert_eq!(decide(&PollOutcome::Unsupported, Duration::ZERO), Action::Stop(None));
        assert_eq!(
            decide(&PollOutcome::TrustDenied, Duration::ZERO),
            Action::Stop(Some("对方设备已取消对本机的信任，已停止自动重连"))
        );
        assert_eq!(decide(&PollOutcome::Alive, Duration::ZERO), Action::Continue);
    }

    #[test]
    fn backoff_is_capped_at_eight_seconds() {
        assert_eq!(backoff_secs(1), 2);
        assert_eq!(backoff_secs(2), 4);
        assert_eq!(backoff_secs(3), 8);
        assert_eq!(backoff_secs(9), 8);
    }

    #[test]
    fn remembered_target_is_cleared_by_stop() {
        remember_connect(target());
        assert!(lock_state().pending.is_some());
        stop();
        assert!(lock_state().pending.is_none());
        assert!(lock_state().running.is_none());
    }
}
