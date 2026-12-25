use super::{
    active_connect::{
        enqueue_pending, runtime_generation, status_json, verify_request, verify_status_request,
        ConnectLevel, ConnectRequest, ConnectStatusRequest,
    },
    device_identity::load_shared_identity,
    trust_store::{trust_store_lock, TrustedDeviceStore},
};
use serde_json::{json, Value};

pub(crate) fn handle_connect_request(
    body: Value,
    admission: crate::server::ShareAdmission,
) -> Result<Value, (u16, Value)> {
    if !admission.is_current() {
        return Err((
            503,
            json!({
                "ok": false,
                "code": "service-stopped",
                "error": "共享服务已停止"
            }),
        ));
    }
    let generation = runtime_generation();
    let request = serde_json::from_value::<ConnectRequest>(body).map_err(|_| {
        (
            400,
            json!({
                "ok": false,
                "code": "connect-request-invalid",
                "error": "可信连接请求格式无效"
            }),
        )
    })?;
    let identity = load_shared_identity().map_err(|error| {
        (
            500,
            json!({
                "ok": false,
                "code": error.code,
                "error": error.message
            }),
        )
    })?;
    let verified = {
        let _guard = trust_store_lock();
        let store = TrustedDeviceStore::load_default().map_err(|error| {
            (
                500,
                json!({
                    "ok": false,
                    "code": error.code,
                    "error": error.message
                }),
            )
        })?;
        verify_request(&identity, request, &store).map_err(|error| {
            let status = if matches!(
                error.code,
                "connect-trust-denied"
                    | "connect-public-key-mismatch"
                    | "connect-control-not-trusted"
            ) {
                403
            } else {
                400
            };
            (
                status,
                json!({
                    "ok": false,
                    "code": error.code,
                    "error": error.message
                }),
            )
        })?
    };
    let pending = enqueue_pending(&verified, generation, admission).map_err(|error| {
        let status = match error.code {
            "connect-pending-full" => 429,
            "connect-runtime-stopped" => 503,
            _ => 409,
        };
        (
            status,
            json!({
                "ok": false,
                "code": error.code,
                "error": error.message
            }),
        )
    })?;
    super::supervisor().record_identity_audit(
        "connect-request",
        "ok",
        format!(
            "request={} peer={} level={}",
            verified.request_id,
            verified.requester_device_id,
            verified.level.as_str()
        ),
    );
    if verified.level == ConnectLevel::Control {
        let request_id = verified.request_id.clone();
        let auto = super::device_commands::approve_pending_connect_blocking(request_id, admission);
        if auto.get("ok").and_then(Value::as_bool) == Some(true) {
            return Ok(json!({
                "ok": true,
                "state": "approved",
                "autoApproved": true,
                "restoredFromRevocation": auto
                    .get("restoredFromRevocation")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                "pending": pending
            }));
        }
        // 连接码直控一律不落人工审批(2026-12-22 用户规则 + 双实例复现实锤):
        // 码授权请求的自动批准失败必须把真实原因透传给发起端 —— 原实现吞错后
        // 一律回 pending, 发起端误显示"目标设备未开启连接码直接控制", 而真因
        // 可能是引擎能力包未就绪等完全可自愈/可指引的问题。
        if verified.code_authorized {
            let code = auto
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("connect-code-approval-failed");
            let status = match code {
                "connect-pending-full" => 429,
                "connect-runtime-stopped" => 503,
                _ => 409,
            };
            let mut value = auto;
            if value.get("ok").is_none() {
                value["ok"] = Value::Bool(false);
            }
            return Err((status, value));
        }
    }
    Ok(json!({
        "ok": true,
        "state": "pending",
        "pending": pending
    }))
}

pub(crate) fn handle_connect_status_request(body: Value) -> Result<Value, (u16, Value)> {
    if !crate::server::is_running() {
        return Err((
            503,
            json!({
                "ok": false,
                "code": "service-stopped",
                "error": "共享服务已停止"
            }),
        ));
    }
    let request = serde_json::from_value::<ConnectStatusRequest>(body).map_err(|_| {
        (
            400,
            json!({
                "ok": false,
                "code": "connect-status-invalid",
                "error": "可信连接状态请求格式无效"
            }),
        )
    })?;
    let identity = load_shared_identity().map_err(|error| {
        (
            500,
            json!({
                "ok": false,
                "code": error.code,
                "error": error.message
            }),
        )
    })?;
    let verified = {
        let _guard = trust_store_lock();
        let store = TrustedDeviceStore::load_default().map_err(|error| {
            (
                500,
                json!({
                    "ok": false,
                    "code": error.code,
                    "error": error.message
                }),
            )
        })?;
        verify_status_request(&identity, request, &store).map_err(|error| {
            let status = if error.code == "connect-trust-denied" {
                403
            } else {
                400
            };
            (
                status,
                json!({
                    "ok": false,
                    "code": error.code,
                    "error": error.message
                }),
            )
        })?
    };
    let status = status_json(&verified).map_err(|error| {
        (
            404,
            json!({
                "ok": false,
                "code": error.code,
                "error": error.message
            }),
        )
    })?;
    let mut body = json!({
        "ok": true,
        "state": status.get("state").cloned().unwrap_or_else(|| json!("pending")),
        "requestId": status.get("requestId").cloned().unwrap_or(Value::Null)
    });
    if let Some(expires) = status.get("expiresInSec") {
        body["expiresInSec"] = expires.clone();
    }
    if let Some(completed) = status.get("completedAtMs") {
        body["completedAtMs"] = completed.clone();
    }
    if let Some(response) = status.get("response").filter(|value| !value.is_null()) {
        body["response"] = response.clone();
    }
    Ok(body)
}
