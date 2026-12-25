// cfg-exclusive feature blocks keep enabled and disabled command paths adjacent for auditability;
// only one block is compiled, so explicit returns are clearer than duplicating every wrapper.
#![allow(clippy::needless_return)]
#![allow(dead_code)] // Linux 目标: 消费端在其他平台门控内, 允许跨平台死代码(2026-12-21 CI)

use serde_json::{json, Value};

fn main_window_only(window: &tauri::WebviewWindow) -> Result<(), Value> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err(json!({
            "ok": false,
            "code": "forbidden-window",
            "error": "设备身份命令仅允许主窗口调用"
        }))
    }
}

#[cfg_attr(feature = "share-device-id", allow(dead_code))]
fn unavailable() -> Value {
    json!({
        "ok": false,
        "available": false,
        "code": "identity-feature-unavailable",
        "error": "当前构建未启用设备身份能力"
    })
}

#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
fn error_value(code: &str, error: impl Into<String>) -> Value {
    json!({
        "ok": false,
        "available": true,
        "code": code,
        "error": error.into(),
    })
}

#[tauri::command]
pub async fn share_identity_status_cmd(window: tauri::WebviewWindow) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        return tauri::async_runtime::spawn_blocking(identity_status_sync)
            .await
            .unwrap_or_else(|error| {
                error_value(
                    "identity-task-failed",
                    format!("设备身份任务执行失败: {error}"),
                )
            });
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        unavailable()
    }
}

#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
fn identity_status_sync() -> Value {
    use super::{
        device_identity::public_identity_status,
        trust_store::{trust_store_lock, TrustedDeviceStore},
    };

    let mut status = match public_identity_status() {
        Ok(status) => status,
        Err(error) => {
            return json!({
                "ok": true,
                "available": true,
                "identity": {
                    "available": false,
                    "code": error.code,
                    "error": error.message,
                }
            })
        }
    };
    if let Some(object) = status.as_object_mut() {
        // 本机设备名(COMPUTERNAME/HOSTNAME, 与 discovery/pairing 同源): 远程设备页标题用
        object.insert(
            "deviceName".into(),
            Value::from(super::pairing::local_device_name()),
        );
    }
    {
        let _guard = trust_store_lock();
        match TrustedDeviceStore::load_default() {
            Ok(store) => {
                if let Some(object) = status.as_object_mut() {
                    object.insert("trustedDevices".into(), Value::from(store.active_count()));
                    object.insert("trustRevision".into(), Value::from(store.revision()));
                }
            }
            Err(error) => {
                if let Some(object) = status.as_object_mut() {
                    object.insert("trustStoreAvailable".into(), Value::Bool(false));
                    object.insert(
                        "trustStoreErrorCode".into(),
                        Value::String(error.code.into()),
                    );
                    object.insert("trustStoreError".into(), Value::String(error.message));
                }
            }
        }
    }
    let trust_store_available = status
        .get("trustStoreAvailable")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if let Some(object) = status.as_object_mut() {
        object.insert(
            "trustStoreAvailable".into(),
            Value::Bool(trust_store_available),
        );
    }
    // 首次启动可能在系统钥匙串授权完成前读取身份；本次状态刷新成功时再拉起
    // presence，让固定连接码在用户完成授权后自动恢复，不要求重启整个应用。
    json!({
        "ok": true,
        "available": true,
        "identity": status,
    })
}

#[tauri::command]
pub async fn share_trusted_devices_cmd(
    window: tauri::WebviewWindow,
    include_revoked: Option<bool>,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        return tauri::async_runtime::spawn_blocking(move || {
            use super::trust_store::{trust_store_lock, TrustedDeviceStore};
            let _guard = trust_store_lock();
            match TrustedDeviceStore::load_default() {
                Ok(store) => {
                    let mut value = store.list_json(include_revoked.unwrap_or(false));
                    // 本机自身不展示在"我连过的设备"列表(2026-12-23 用户实锤:
                    // 双实例测试期间本机身份写入信任库 → 列表出现自己)
                    if let Ok(identity) = super::device_identity::load_shared_identity() {
                        let own_id = identity.device_id();
                        if let Some(arr) = value.get_mut("devices").and_then(serde_json::Value::as_array_mut) {
                            arr.retain(|device| {
                                device.get("deviceId").and_then(serde_json::Value::as_str) != Some(own_id)
                            });
                            value["trustedDevices"] = serde_json::Value::from(arr.len());
                        }
                    }
                    if let Some(object) = value.as_object_mut() {
                        object.insert("ok".into(), Value::Bool(true));
                    }
                    value
                }
                Err(error) => error_value(error.code, error.message),
            }
        })
        .await
        .unwrap_or_else(|error| {
            error_value(
                "trust-task-failed",
                format!("可信设备任务执行失败: {error}"),
            )
        });
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        let _ = include_revoked;
        unavailable()
    }
}

#[tauri::command]
pub async fn share_trusted_device_revoke_cmd(
    window: tauri::WebviewWindow,
    device_id: String,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        return tauri::async_runtime::spawn_blocking(move || {
            use super::trust_store::{trust_store_lock, TrustedDeviceStore};
            let _guard = trust_store_lock();
            let mut store = match TrustedDeviceStore::load_default() {
                Ok(store) => store,
                Err(error) => return error_value(error.code, error.message),
            };
            let now_ms = super::model::unix_ms();
            if let Err(error) = store.revoke(&device_id, now_ms) {
                return error_value(error.code, error.message);
            }
            super::supervisor().record_identity_audit(
                "identity-revoke",
                "ok",
                format!("device={device_id}"),
            );
            let mut value = store.list_json(false);
            if let Some(object) = value.as_object_mut() {
                object.insert("ok".into(), Value::Bool(true));
            }
            value
        })
        .await
        .unwrap_or_else(|error| {
            error_value(
                "trust-task-failed",
                format!("撤销可信设备任务执行失败: {error}"),
            )
        });
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        let _ = device_id;
        unavailable()
    }
}

#[tauri::command]
pub async fn share_pairing_create_cmd(window: tauri::WebviewWindow) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        return tauri::async_runtime::spawn_blocking(|| {
            use super::{
                device_identity::load_shared_identity,
                pairing::{create_offer, encode_invite},
            };
            let identity = match load_shared_identity() {
                Ok(identity) => identity,
                Err(error) => return error_value(error.code, error.message),
            };
            let local_url = crate::server::web_url();
            let host_url = (!local_url.is_empty()
                && !local_url.starts_with("http://127.0.0.1")
                && !local_url.starts_with("http://localhost"))
                .then_some(local_url);
            let Some(host_url) = host_url else {
                return error_value(
                    "pairing-transport-unavailable",
                    "生成配对邀请前请开启局域网访问",
                );
            };
            match create_offer(&identity).and_then(|mut offer| {
                let pairing_link = encode_invite(&identity, &offer, &host_url)?;
                if let Some(object) = offer.as_object_mut() {
                    object.insert("hostUrl".into(), Value::String(host_url));
                    object.insert("pairingLink".into(), Value::String(pairing_link));
                }
                Ok(offer)
            }) {
                Ok(mut value) => {
                    super::supervisor().record_identity_audit(
                        "pair-create",
                        "ok",
                        // 配对码不落审计(最小化; 5 分钟有效但码值无必要留存)
                        format!(
                            "pairing={}",
                            value
                                .get("pairingId")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown"),
                        ),
                    );
                    if let Some(object) = value.as_object_mut() {
                        object.insert("ok".into(), Value::Bool(true));
                    }
                    value
                }
                Err(error) => error_value(error.code, error.message),
            }
        })
        .await
        .unwrap_or_else(|error| {
            error_value(
                "pairing-task-failed",
                format!("创建配对任务执行失败: {error}"),
            )
        });
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        unavailable()
    }
}

#[tauri::command]
pub async fn share_pairing_join_cmd(window: tauri::WebviewWindow, pairing_link: String) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        let prepared = tauri::async_runtime::spawn_blocking(move || {
            use super::{
                device_identity::load_shared_identity,
                pairing::{claim_for_invite, decode_invite},
            };
            let invite = decode_invite(&pairing_link)?;
            let identity = load_shared_identity()?;
            let claim = claim_for_invite(&identity, &invite)?;
            let payload = serde_json::to_value(claim).map_err(|error| {
                super::device_identity::DeviceIdentityError::new(
                    "pairing-claim-encode-failed",
                    format!("无法编码配对请求: {error}"),
                )
            })?;
            Ok::<_, super::device_identity::DeviceIdentityError>((invite, payload))
        })
        .await;
        let (invite, claim) = match prepared {
            Ok(Ok(value)) => value,
            Ok(Err(error)) => return error_value(error.code, error.message),
            Err(error) => {
                return error_value("pairing-task-failed", format!("准备配对请求失败: {error}"))
            }
        };
        return submit_pairing_claim(&invite, &claim, "pair-join-sent").await;
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        let _ = pairing_link;
        unavailable()
    }
}

#[tauri::command]
pub async fn share_pairing_status_cmd(window: tauri::WebviewWindow, pairing_id: String) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        let request = tauri::async_runtime::spawn_blocking({
            let pairing_id = pairing_id.clone();
            move || super::pairing::outgoing_status_request(&pairing_id)
        })
        .await
        .unwrap_or_else(|error| {
            Err(super::device_identity::DeviceIdentityError::new(
                "pairing-task-failed",
                format!("准备配对状态请求失败: {error}"),
            ))
        });
        let (host_url, request) = match request {
            Ok(request) => request,
            Err(error) => return error_value(error.code, error.message),
        };
        let client = match reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
        {
            Ok(client) => client,
            Err(error) => {
                return error_value(
                    "pairing-http-client-failed",
                    format!("配对状态客户端失败: {error}"),
                )
            }
        };
        let response = match client
            .post(format!("{host_url}/api/share/v6/pair/status"))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_string(&request).unwrap_or_else(|_| "{}".to_string()))
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) => {
                return error_value(
                    "pairing-host-unreachable",
                    format!("无法读取配对状态: {error}"),
                )
            }
        };
        let status = response.status();
        let bytes = match response.bytes().await {
            Ok(bytes) if bytes.len() <= 32 * 1024 => bytes,
            Ok(_) => return error_value("pairing-response-invalid", "配对状态响应超过大小上限"),
            Err(error) => {
                return error_value(
                    "pairing-response-invalid",
                    format!("读取配对状态响应失败: {error}"),
                )
            }
        };
        let response = match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) => value,
            Err(_) => return error_value("pairing-response-invalid", "配对状态响应格式无效"),
        };
        if !status.is_success() || response.get("ok").and_then(Value::as_bool) != Some(true) {
            return response;
        }
        let resolve_pairing_id = pairing_id.clone();
        let resolved = tauri::async_runtime::spawn_blocking(move || {
            super::pairing::resolve_outgoing_status(&resolve_pairing_id, &response)
        })
        .await
        .unwrap_or_else(|error| {
            Err(super::device_identity::DeviceIdentityError::new(
                "pairing-task-failed",
                format!("验证配对状态失败: {error}"),
            ))
        });
        match resolved {
            Ok(value) => {
                if value.get("state").and_then(Value::as_str) != Some("pending") {
                    super::supervisor().record_identity_audit(
                        "pair-join-result",
                        "ok",
                        format!(
                            "pairing={} state={}",
                            pairing_id,
                            value
                                .get("state")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown")
                        ),
                    );
                }
                value
            }
            Err(error) => error_value(error.code, error.message),
        }
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        let _ = pairing_id;
        unavailable()
    }
}

#[tauri::command]
pub async fn share_pairing_claim_cmd(window: tauri::WebviewWindow, claim: Value) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        return tauri::async_runtime::spawn_blocking(move || {
            use super::{
                device_identity::load_shared_identity,
                pairing::{verify_claim, PairingClaim},
            };
            let claim = match serde_json::from_value::<PairingClaim>(claim) {
                Ok(claim) => claim,
                Err(_) => return error_value("pairing-claim-invalid", "配对请求格式无效"),
            };
            let identity = match load_shared_identity() {
                Ok(identity) => identity,
                Err(error) => return error_value(error.code, error.message),
            };
            match verify_claim(&identity, claim) {
                Ok(mut value) => {
                    if let Some(object) = value.as_object_mut() {
                        object.insert("ok".into(), Value::Bool(true));
                    }
                    value
                }
                Err(error) => error_value(error.code, error.message),
            }
        })
        .await
        .unwrap_or_else(|error| {
            error_value(
                "pairing-task-failed",
                format!("校验配对请求任务执行失败: {error}"),
            )
        });
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        let _ = claim;
        unavailable()
    }
}

#[tauri::command]
pub async fn share_pairing_approve_cmd(
    window: tauri::WebviewWindow,
    pairing_id: String,
    level: String,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        return tauri::async_runtime::spawn_blocking(move || {
            use super::{
                device_identity::load_shared_identity, pairing::approve, trust_store::TrustLevel,
            };
            let Some(level) = TrustLevel::parse(&level) else {
                return error_value("pairing-trust-level-invalid", "可信级别无效");
            };
            let identity = match load_shared_identity() {
                Ok(identity) => identity,
                Err(error) => return error_value(error.code, error.message),
            };
            match approve(&identity, &pairing_id, level) {
                Ok(mut value) => {
                    super::supervisor().record_identity_audit(
                        "pair-approve",
                        "ok",
                        format!("pairing={pairing_id} level={level:?}"),
                    );
                    if let Some(object) = value.as_object_mut() {
                        object.insert("ok".into(), Value::Bool(true));
                    }
                    value
                }
                Err(error) => error_value(error.code, error.message),
            }
        })
        .await
        .unwrap_or_else(|error| {
            error_value(
                "pairing-task-failed",
                format!("批准配对任务执行失败: {error}"),
            )
        });
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        let _ = (pairing_id, level);
        unavailable()
    }
}

#[tauri::command]
pub async fn share_pairing_pending_cmd(window: tauri::WebviewWindow) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        return tauri::async_runtime::spawn_blocking(|| {
            let mut value = super::pairing::pending_json();
            if let Some(object) = value.as_object_mut() {
                object.insert("ok".into(), Value::Bool(true));
            }
            value
        })
        .await
        .unwrap_or_else(|error| {
            error_value(
                "pairing-task-failed",
                format!("读取待配对任务失败: {error}"),
            )
        });
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        unavailable()
    }
}

#[tauri::command]
pub async fn share_pairing_cancel_cmd(window: tauri::WebviewWindow, pairing_id: String) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        return tauri::async_runtime::spawn_blocking(move || {
            match super::pairing::cancel(&pairing_id) {
                Ok(cancelled) => json!({
                    "ok": true,
                    "available": true,
                    "pairingId": pairing_id,
                    "cancelled": cancelled,
                }),
                Err(error) => error_value(error.code, error.message),
            }
        })
        .await
        .unwrap_or_else(|error| {
            error_value(
                "pairing-task-failed",
                format!("取消配对任务执行失败: {error}"),
            )
        });
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        let _ = pairing_id;
        unavailable()
    }
}

#[tauri::command]
pub async fn share_device_resolve_cmd(window: tauri::WebviewWindow, control_code: String) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        match resolve_presence_device(&control_code).await {
            Ok(value) => value,
            Err(error) => error,
        }
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        let _ = control_code;
        unavailable()
    }
}

#[tauri::command]
pub async fn share_pairing_connect_cmd(
    window: tauri::WebviewWindow,
    control_code: String,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        use super::{
            device_identity::load_shared_identity,
            pairing::{claim_for_invite, decode_invite},
        };

        let resolved = match resolve_presence_device(&control_code).await {
            Ok(value) => value,
            Err(error) => return error,
        };
        let Some(device) = resolved.get("device").cloned() else {
            return error_value("device-resolve-invalid", "设备查询缺少设备描述");
        };
        let Some(host_device_id) = device.get("deviceId").and_then(Value::as_str) else {
            return error_value("device-resolve-invalid", "设备查询缺少目标设备标识");
        };
        let Some(host_url) = resolved.get("hostUrl").and_then(Value::as_str) else {
            return error_value("device-resolve-invalid", "目标设备缺少局域网地址");
        };
        let (success, offer) = match post_json_value(
            &format!("{host_url}/api/share/v6/pair/offer"),
            &json!({ "hostDeviceId": host_device_id }),
        )
        .await
        {
            Ok(response) => response,
            Err(error) => return error,
        };
        if !success || offer.get("ok").and_then(Value::as_bool) != Some(true) {
            return offer;
        }
        let Some(pairing_link) = offer.get("pairingLink").and_then(Value::as_str) else {
            return error_value("pair-offer-invalid", "目标设备未返回配对邀请");
        };
        let invite = match decode_invite(pairing_link) {
            Ok(invite) => invite,
            Err(error) => return error_value(error.code, error.message),
        };
        let matches_device = [
            ("deviceId", invite.host_device_id.as_str()),
            ("publicKey", invite.host_public_key.as_str()),
            ("controlCode", invite.host_control_code.as_str()),
            ("name", invite.host_name.as_str()),
            ("platform", invite.host_platform.as_str()),
        ]
        .into_iter()
        .all(|(key, expected)| device.get(key).and_then(Value::as_str) == Some(expected));
        if !matches_device {
            return error_value(
                "pair-offer-device-mismatch",
                "目标设备返回的配对邀请与定位结果不一致",
            );
        }
        let identity = match load_shared_identity() {
            Ok(identity) => identity,
            Err(error) => return error_value(error.code, error.message),
        };
        let claim = match claim_for_invite(&identity, &invite) {
            Ok(claim) => match serde_json::to_value(claim) {
                Ok(claim) => claim,
                Err(_) => return error_value("pairing-claim-encode-failed", "无法编码配对请求"),
            },
            Err(error) => return error_value(error.code, error.message),
        };
        let mut result = submit_pairing_claim(&invite, &claim, "pair-connect-sent").await;
        if result.get("ok").and_then(Value::as_bool) == Some(true) {
            if let Some(object) = result.as_object_mut() {
                object.insert("host".into(), device);
            }
        }
        result
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        let _ = control_code;
        unavailable()
    }
}

#[tauri::command]
pub async fn share_connect_code_cmd(window: tauri::WebviewWindow, control_code: String) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        use super::{
            active_connect::{
                clear_outgoing, create_code_request, create_status_request, outgoing_is_current,
                register_outgoing, runtime_generation, verify_response, ConnectResponse,
            },
            device_identity::load_shared_identity,
            trust_store::{trust_store_lock, PeerDescriptor, TrustLevel, TrustedDeviceStore},
        };

        if !crate::server::is_running() {
            return error_value("service-stopped", "请先启动共享服务");
        }
        let generation = runtime_generation();
        let resolved = match resolve_presence_device(&control_code).await {
            Ok(value) => value,
            Err(error) => return error,
        };
        let Some(device) = resolved.get("device").and_then(Value::as_object) else {
            return error_value("device-resolve-invalid", "设备查询缺少设备描述");
        };
        let field = |key: &str| {
            device
                .get(key)
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .ok_or_else(|| error_value("device-resolve-invalid", "设备描述不完整"))
        };
        let host_device_id = match field("deviceId") {
            Ok(value) => value,
            Err(error) => return error,
        };
        let host_public_key = match field("publicKey") {
            Ok(value) => value,
            Err(error) => return error,
        };
        let host_control_code = match field("controlCode") {
            Ok(value) => value,
            Err(error) => return error,
        };
        let host_name = match field("name") {
            Ok(value) => value,
            Err(error) => return error,
        };
        let host_platform = match field("platform") {
            Ok(value) => value,
            Err(error) => return error,
        };
        // 解析响应里的 controlCode 是可公开验证的设备身份字段，不是授权码。
        let Some(host_url) = resolved.get("hostUrl").and_then(Value::as_str) else {
            return error_value("device-resolve-invalid", "目标设备缺少局域网地址");
        };
        let identity = match load_shared_identity() {
            Ok(identity) => identity,
            Err(error) => return error_value(error.code, error.message),
        };
        let request = match create_code_request(&identity, &host_device_id, control_code.trim()) {
            Ok(request) => request,
            Err(error) => return error_value(error.code, error.message),
        };
        let payload = match serde_json::to_value(&request) {
            Ok(payload) => payload,
            Err(_) => return error_value("connect-request-encode-failed", "无法编码连接码请求"),
        };
        if let Err(error) = register_outgoing(request.clone(), &host_public_key, host_url, generation) {
            return error_value(error.code, error.message);
        }
        let request_id = request.request_id().to_string();
        let (success, value) = match post_json_value_with_timeout(
            &format!("{host_url}/api/share/v6/connect/request"),
            &payload,
            std::time::Duration::from_secs(25),
        )
        .await
        {
            Ok(response) => response,
            Err(error) => {
                clear_outgoing(&request_id);
                return error;
            }
        };
        if !success || value.get("ok").and_then(Value::as_bool) != Some(true) {
            clear_outgoing(&request_id);
            return value;
        }
        if value.get("state").and_then(Value::as_str) != Some("approved") {
            clear_outgoing(&request_id);
            return error_value("connect-code-not-approved", "目标设备未开启连接码直接控制");
        }
        let status_request = match create_status_request(
            &identity,
            request.host_device_id(),
            request.request_id(),
        ) {
            Ok(request) => request,
            Err(error) => {
                clear_outgoing(&request_id);
                return error_value(error.code, error.message);
            }
        };
        let status_payload = match serde_json::to_value(status_request) {
            Ok(payload) => payload,
            Err(_) => {
                clear_outgoing(&request_id);
                return error_value("connect-status-encode-failed", "无法编码连接状态请求");
            }
        };
        let (status_ok, status_value) = match post_json_value(
            &format!("{host_url}/api/share/v6/connect/status"),
            &status_payload,
        )
        .await
        {
            Ok(response) => response,
            Err(error) => {
                clear_outgoing(&request_id);
                return error;
            }
        };
        if !status_ok
            || status_value.get("ok").and_then(Value::as_bool) != Some(true)
            || status_value.get("state").and_then(Value::as_str) != Some("approved")
        {
            clear_outgoing(&request_id);
            return status_value;
        }
        let Some(response) = status_value.get("response").cloned() else {
            clear_outgoing(&request_id);
            return error_value("connect-response-invalid", "目标设备未返回连接响应");
        };
        let response = match serde_json::from_value::<ConnectResponse>(response) {
            Ok(response) => response,
            Err(_) => {
                clear_outgoing(&request_id);
                return error_value("connect-response-invalid", "连接响应格式无效");
            }
        };
        let share_url = match verify_response(&host_public_key, &request, response, host_url) {
            Ok(share_url) => share_url,
            Err(error) => {
                clear_outgoing(&request_id);
                return error_value(error.code, error.message);
            }
        };
        if !outgoing_is_current(&request_id, generation) {
            clear_outgoing(&request_id);
            return error_value("connect-runtime-stopped", "共享服务已停止，连接已取消");
        }
        let trust_warning = {
            let _guard = trust_store_lock();
            match TrustedDeviceStore::load_default() {
                Ok(mut store) => {
                    let peer = PeerDescriptor {
                        device_id: host_device_id.clone(),
                        public_key: host_public_key.clone(),
                        control_code: host_control_code.clone(),
                        name: host_name.clone(),
                        platform: host_platform.clone(),
                    };
                    store
                        .add_or_update(peer, TrustLevel::Control, super::model::unix_ms())
                        .err()
                        .map(|error| error.message)
                }
                Err(error) => Some(error.message),
            }
        };
        if let Some(warning) = trust_warning.as_deref() {
            super::supervisor().record_identity_audit(
                "connect-code-trust-save",
                "warn",
                format!("request={request_id} error={warning}"),
            );
        }
        clear_outgoing(&request_id);
        super::supervisor().record_identity_audit(
            "connect-code-control",
            "ok",
            format!("request={request_id} host={host_device_id}"),
        );
        json!({
            "ok": true,
            "available": true,
            "state": "approved",
            "requestId": request_id,
            "shareUrl": share_url,
            "trustSaved": trust_warning.is_none(),
            "warning": trust_warning,
            "device": {
                "deviceId": host_device_id,
                "publicKey": host_public_key,
                "controlCode": host_control_code,
                "name": host_name,
                "platform": host_platform,
            }
        })
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        let _ = control_code;
        unavailable()
    }
}

#[tauri::command]
pub async fn share_trusted_device_connect_cmd(
    window: tauri::WebviewWindow,
    device_id: String,
    level: String,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        use super::{
            active_connect::{
                clear_outgoing, create_request, outgoing_is_current, register_outgoing,
                runtime_generation, ConnectLevel,
            },
            device_identity::load_shared_identity,
            trust_store::{trust_store_lock, TrustLevel, TrustedDeviceStore},
        };

        if !crate::server::is_running() {
            return error_value("service-stopped", "请先启动局域网服务");
        }
        let generation = runtime_generation();
        let Some(level) = ConnectLevel::parse(&level) else {
            return error_value("connect-level-invalid", "可信连接权限无效");
        };
        let policy = {
            let _guard = trust_store_lock();
            let store = match TrustedDeviceStore::load_default() {
                Ok(store) => store,
                Err(error) => return error_value(error.code, error.message),
            };
            let Some(policy) = store.peer_policy(&device_id) else {
                return error_value("connect-trust-denied", "目标设备不在可信设备库中");
            };
            policy
        };
        if level == ConnectLevel::Control && policy.level != TrustLevel::Control {
            return error_value("connect-control-not-trusted", "目标设备没有可信控制权限");
        }
        let resolved = match resolve_lan_device(json!({ "deviceId": device_id })).await {
            Ok(value) => value,
            Err(error) => return error,
        };
        let Some(host_url) = resolved.get("hostUrl").and_then(Value::as_str) else {
            return error_value("device-resolve-invalid", "目标设备缺少局域网地址");
        };
        if resolved.pointer("/device/publicKey").and_then(Value::as_str) != Some(policy.public_key.as_str()) {
            return error_value("connect-public-key-mismatch", "局域网设备身份与可信记录不一致");
        }
        let identity = match load_shared_identity() {
            Ok(identity) => identity,
            Err(error) => return error_value(error.code, error.message),
        };
        let request = match create_request(&identity, &device_id, level) {
            Ok(request) => request,
            Err(error) => return error_value(error.code, error.message),
        };
        let payload = match serde_json::to_value(&request) {
            Ok(payload) => payload,
            Err(_) => return error_value("connect-request-encode-failed", "无法编码可信连接请求"),
        };
        if let Err(error) = register_outgoing(request, &policy.public_key, host_url, generation) {
            return error_value(error.code, error.message);
        }
        let request_id = payload
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let (success, value) = match post_json_value_with_timeout(
            &format!("{host_url}/api/share/v6/connect/request"),
            &payload,
            std::time::Duration::from_secs(25),
        )
        .await
        {
            Ok(response) => response,
            Err(error) => {
                clear_outgoing(&request_id);
                return error;
            }
        };
        if !success || value.get("ok").and_then(Value::as_bool) != Some(true) {
            clear_outgoing(&request_id);
            return value;
        }
        let remote_request_id = value
            .get("pending")
            .and_then(|pending| pending.get("requestId"))
            .and_then(Value::as_str);
        if remote_request_id != Some(request_id.as_str()) {
            clear_outgoing(&request_id);
            return error_value(
                "connect-request-mismatch",
                "目标设备未返回匹配的可信连接请求标识",
            );
        }
        if !outgoing_is_current(&request_id, generation) {
            clear_outgoing(&request_id);
            return error_value(
                "connect-runtime-stopped",
                "共享服务已停止，可信连接请求已取消",
            );
        }
        super::supervisor().record_identity_audit(
            "connect-request-sent",
            "ok",
            format!(
                "request={} peer={} level={}",
                request_id,
                device_id,
                level.as_str()
            ),
        );
        json!({
            "ok": true,
            "available": true,
            "deviceId": device_id,
            "level": level.as_str(),
            "state": "pending",
            "requestId": request_id
        })
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        let _ = (device_id, level);
        unavailable()
    }
}

#[tauri::command]
pub async fn share_connect_pending_cmd(window: tauri::WebviewWindow) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        return tauri::async_runtime::spawn_blocking(|| {
            let mut value = super::active_connect::pending_json();
            if let Some(object) = value.as_object_mut() {
                object.insert("ok".into(), Value::Bool(true));
            }
            value
        })
        .await
        .unwrap_or_else(|error| {
            error_value(
                "connect-pending-task-failed",
                format!("读取待批准可信连接失败: {error}"),
            )
        });
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        unavailable()
    }
}

#[tauri::command]
pub async fn share_connect_status_cmd(window: tauri::WebviewWindow, request_id: String) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        use super::active_connect::{
            clear_outgoing, create_status_request, outgoing_context, outgoing_is_current,
            verify_response, ConnectResponse,
        };
        use super::device_identity::load_shared_identity;
        use super::trust_store::{trust_store_lock, TrustLevel, TrustedDeviceStore};

        let (generation, request, host_public_key, host_url) = match outgoing_context(&request_id) {
            Ok(context) => context,
            Err(error) => return error_value(error.code, error.message),
        };
        let Some(requested_level) = request.requested_level() else {
            clear_outgoing(&request_id);
            return error_value("connect-level-invalid", "可信连接权限无效");
        };
        let still_trusted = {
            let _guard = trust_store_lock();
            match TrustedDeviceStore::load_default() {
                Ok(store) => store
                    .peer_policy(request.host_device_id())
                    .is_some_and(|policy| {
                        policy.public_key == host_public_key
                            && (requested_level != super::active_connect::ConnectLevel::Control
                                || policy.level == TrustLevel::Control)
                    }),
                Err(error) => return error_value(error.code, error.message),
            }
        };
        if !still_trusted {
            clear_outgoing(&request_id);
            return error_value(
                "connect-trust-revoked",
                "目标设备可信权限已撤销，连接已取消",
            );
        }
        let identity = match load_shared_identity() {
            Ok(identity) => identity,
            Err(error) => return error_value(error.code, error.message),
        };
        let status_request = match create_status_request(
            &identity,
            request.host_device_id(),
            request.request_id(),
        ) {
            Ok(request) => request,
            Err(error) => return error_value(error.code, error.message),
        };
        let payload = match serde_json::to_value(status_request) {
            Ok(payload) => payload,
            Err(_) => {
                return error_value("connect-status-encode-failed", "无法编码可信连接状态请求")
            }
        };
        let (success, value) = match post_json_value(
            &format!("{host_url}/api/share/v6/connect/status"),
            &payload,
        )
        .await
        {
            Ok(response) => response,
            Err(error) => return error,
        };
        if !success || value.get("ok").and_then(Value::as_bool) != Some(true) {
            if value.get("code").and_then(Value::as_str) == Some("connect-status-not-found") {
                clear_outgoing(&request_id);
            }
            return value;
        }
        if value.get("requestId").and_then(Value::as_str) != Some(request_id.as_str()) {
            return error_value("connect-status-mismatch", "可信连接状态与当前请求不匹配");
        }
        if !outgoing_is_current(&request_id, generation) {
            clear_outgoing(&request_id);
            return error_value(
                "connect-runtime-stopped",
                "共享服务已停止，可信连接请求已取消",
            );
        }
        match value.get("state").and_then(Value::as_str) {
            Some("pending") => json!({
                "ok": true,
                "available": true,
                "requestId": request_id,
                "state": "pending",
                "expiresInSec": value.get("expiresInSec").cloned().unwrap_or(Value::Null)
            }),
            Some("approved") => {
                let Some(response) = value.get("response").cloned() else {
                    return error_value("connect-response-invalid", "目标设备未返回可信连接响应");
                };
                let response = match serde_json::from_value::<ConnectResponse>(response) {
                    Ok(response) => response,
                    Err(_) => {
                        return error_value("connect-response-invalid", "可信连接响应格式无效")
                    }
                };
                let share_url =
                    match verify_response(&host_public_key, &request, response, &host_url) {
                        Ok(share_url) => share_url,
                        Err(error) => return error_value(error.code, error.message),
                    };
                clear_outgoing(&request_id);
                json!({
                    "ok": true,
                    "available": true,
                    "requestId": request_id,
                    "state": "approved",
                    "shareUrl": share_url
                })
            }
            Some("denied") => {
                clear_outgoing(&request_id);
                json!({
                    "ok": true,
                    "available": true,
                    "requestId": request_id,
                    "state": "denied"
                })
            }
            _ => error_value("connect-status-invalid", "可信连接状态无效"),
        }
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        let _ = request_id;
        unavailable()
    }
}

#[tauri::command]
pub async fn share_connect_decide_cmd(
    window: tauri::WebviewWindow,
    request_id: String,
    decision: String,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        use super::active_connect::{begin_pending_decision, deny_pending};

        let Some(admission) = crate::server::ShareAdmission::capture() else {
            return error_value("service-stopped", "请先启动局域网服务");
        };
        let deny = match decision.as_str() {
            "approve" => false,
            "deny" => true,
            _ => return error_value("connect-decision-invalid", "可信连接审批动作无效"),
        };
        return tauri::async_runtime::spawn_blocking(move || {
            let pending = match begin_pending_decision(&request_id, admission) {
                Ok(pending) => pending,
                Err(error) => return error_value(error.code, error.message),
            };
            if deny {
                if let Err(error) = deny_pending(pending) {
                    return error_value(error.code, error.message);
                }
                super::supervisor().record_identity_audit(
                    "connect-deny",
                    "ok",
                    format!("request={request_id}"),
                );
                return json!({
                    "ok": true,
                    "available": true,
                    "requestId": request_id,
                    "state": "denied"
                });
            }
            approve_pending_connect(pending)
        })
        .await
        .unwrap_or_else(|error| {
            error_value(
                "connect-decision-task-failed",
                format!("可信连接审批任务执行失败: {error}"),
            )
        });
    }
    #[cfg(not(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    )))]
    {
        let _ = (request_id, decision);
        unavailable()
    }
}

#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
pub(crate) fn approve_pending_connect_blocking(
    request_id: String,
    admission: crate::server::ShareAdmission,
) -> Value {
    use super::active_connect::begin_pending_decision;

    let pending = match begin_pending_decision(&request_id, admission) {
        Ok(pending) => pending,
        Err(error) => return error_value(error.code, error.message),
    };
    approve_pending_connect(pending)
}

#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
fn approve_pending_connect(pending: super::active_connect::PendingConnect) -> Value {
    use super::active_connect::{
        complete_pending, create_response, deny_pending, restore_pending, ConnectLevel,
    };
    use super::device_identity::load_shared_identity;
    use super::model::{PermissionMode, ShareSource};
    use super::trust_store::{trust_store_lock, PeerDescriptor, TrustLevel, TrustedDeviceStore};

    let verified = pending.verified();
    let request_id = verified.request_id.clone();
    let policy = {
        let _guard = trust_store_lock();
        let mut store = match TrustedDeviceStore::load_default() {
            Ok(store) => store,
            Err(error) => {
                restore_pending(pending);
                return error_value(error.code, error.message);
            }
        };
        if pending.code_authorized() {
            let requester = &verified.requester;
            let peer = PeerDescriptor {
                device_id: requester.device_id.clone(),
                public_key: requester.public_key.clone(),
                control_code: requester.control_code.clone(),
                name: requester.name.clone(),
                platform: requester.platform.clone(),
            };
            // 码授权 = 最高凭据: 已撤销设备允许通过码重新信任(2026-12-23 用户规则
            // "一律都不要审批了") —— 先清撤销标记再写入, 否则 add_or_update 会
            // 因 revoked_at_ms 拦截("不能静默重新加入")导致用户重连死循环。
            store.clear_revocation_if_revoked(&peer.device_id);
            if let Err(error) =
                store.add_or_update(peer, TrustLevel::Control, super::model::unix_ms())
            {
                restore_pending(pending);
                return error_value(error.code, error.message);
            }
        }
        store.peer_policy(pending.requester_device_id())
    };
    let still_trusted = pending.code_authorized()
        || policy.is_some_and(|policy| {
            policy.public_key == pending.requester_public_key()
                && (pending.level() != ConnectLevel::Control || policy.level == TrustLevel::Control)
        });
    if !still_trusted {
        let _ = deny_pending(pending);
        super::supervisor().record_identity_audit(
            "connect-deny",
            "denied",
            format!("request={request_id} reason=trust-revoked"),
        );
        return error_value(
            "connect-trust-revoked",
            "目标设备可信权限已撤销，连接请求已拒绝",
        );
    }
    let identity = match load_shared_identity() {
        Ok(identity) => identity,
        Err(error) => {
            restore_pending(pending);
            return error_value(error.code, error.message);
        }
    };
    let permission = if pending.level() == ConnectLevel::Control {
        PermissionMode::ControlRequestable
    } else {
        PermissionMode::ViewOnly
    };
    let created = match super::supervisor().create_trusted_with_target(
        pending.admission(),
        ShareSource::Screen,
        permission,
        Some(if pending.code_authorized() {
            "连接码控制".into()
        } else {
            "可信设备连接".into()
        }),
        None,
        // 连接会话默认画质: 控制=均衡(办公首选), 只观看=省流; 请求方可后续经自适应遥测调档
        if permission == PermissionMode::ControlRequestable {
            super::model::MediaQuality::balanced()
        } else {
            super::model::MediaQuality::saver()
        },
    ) {
        Ok(created) => created,
        Err(error) => {
            let requester_id = pending.requester_device_id().to_string();
            let revoke_added_trust = pending.code_authorized();
            restore_pending(pending);
            // 信任补偿(遍4中高): 本流程上方已把设备写入 Control 信任并落盘,
            // 会话建立失败必须撤销, 否则界面显示"失败"而授权实际已生效
            if revoke_added_trust {
                if let Ok(mut store) = TrustedDeviceStore::load_default() {
                    let _guard = trust_store_lock();
                    let _ = store.revoke(&requester_id, super::model::unix_ms());
                }
            }
            return error_value(&error.code, error.message);
        }
    };
    let session_id = created.snapshot.session_id.clone();
    let local_url = crate::server::web_url();
    if local_url.is_empty() || local_url.starts_with("http://127.0.0.1") || local_url.starts_with("http://localhost") {
        let requester_id = pending.requester_device_id().to_string();
        let revoke_added_trust = pending.code_authorized();
        let _ = super::supervisor().control(&session_id, super::supervisor::ControlAction::End);
        restore_pending(pending);
        if revoke_added_trust {
            if let Ok(mut store) = TrustedDeviceStore::load_default() {
                let _guard = trust_store_lock();
                let _ = store.revoke(&requester_id, super::model::unix_ms());
            }
        }
        return error_value("lan-disabled", "请先开启局域网访问");
    }
    let share_url = format!("{}/share#t={}", local_url.trim_end_matches('/'), created.ticket);
    // TOCTOU 重查(遍2 中低-5): 上方信任校验与会话建立之间可能发生 revoke 并发
    // (审批最长等宿主 5min, 撤销必须能在这段窗口内生效)。返回
    // 响应前以当前信任库为准 —— 仍信任才继续, 否则结束会话并回拒绝。
    {
        let recheck_policy = {
            let _guard = trust_store_lock();
            TrustedDeviceStore::load_default()
                .ok()
                .and_then(|store| store.peer_policy(pending.requester_device_id()))
        };
        let still_trusted = pending.code_authorized()
            || recheck_policy.is_some_and(|policy| {
                policy.public_key == pending.requester_public_key()
                    && (pending.level() != ConnectLevel::Control
                        || policy.level == TrustLevel::Control)
            });
        if !still_trusted {
            let _ = super::supervisor().control(&session_id, super::supervisor::ControlAction::End);
            let _ = deny_pending(pending);
            super::supervisor().record_identity_audit(
                "connect-approve",
                "denied",
                format!("request={request_id} reason=trust-revoked-during-setup"),
            );
            return error_value(
                "connect-trust-revoked",
                "目标设备可信权限已撤销，连接请求已拒绝",
            );
        }
    }
    let response = match create_response(&identity, &verified, &share_url, &local_url) {
        Ok(response) => response,
        Err(error) => {
            let _ = super::supervisor().control(&session_id, super::supervisor::ControlAction::End);
            restore_pending(pending);
            return error_value(error.code, error.message);
        }
    };
    if let Err(error) = complete_pending(pending, response) {
        let _ = super::supervisor().control(&session_id, super::supervisor::ControlAction::End);
        return error_value(error.code, error.message);
    }
    super::supervisor().record_identity_audit(
        "connect-approve",
        "ok",
        format!("request={request_id} session={session_id}"),
    );
    json!({
        "ok": true,
        "available": true,
        "requestId": request_id,
        "state": "approved",
        "sessionId": session_id,
        "shareUrl": share_url
    })
}

#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
async fn post_json_value(url: &str, body: &Value) -> Result<(bool, Value), Value> {
    post_json_value_with_timeout(url, body, std::time::Duration::from_secs(10)).await
}

#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
async fn post_json_value_with_timeout(
    url: &str,
    body: &Value,
    timeout: std::time::Duration,
) -> Result<(bool, Value), Value> {
    let client = reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|error| {
            error_value(
                "pairing-http-client-failed",
                format!("网络客户端失败: {error}"),
            )
        })?;
    let response = client
        .post(url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(|error| {
            error_value("pairing-host-unreachable", format!("网络请求失败: {error}"))
        })?;
    let success = response.status().is_success();
    let bytes = response.bytes().await.map_err(|error| {
        error_value("pairing-response-invalid", format!("读取响应失败: {error}"))
    })?;
    if bytes.len() > 32 * 1024 {
        return Err(error_value("pairing-response-invalid", "响应超过大小上限"));
    }
    let value = serde_json::from_slice::<Value>(&bytes)
        .map_err(|_| error_value("pairing-response-invalid", "响应格式无效"))?;
    Ok((success, value))
}

#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
async fn submit_pairing_claim(
    invite: &super::pairing::PairingInvite,
    claim: &Value,
    audit_action: &str,
) -> Value {
    let host_url = invite.host_url.clone();
    let (success, mut value) =
        match post_json_value(&format!("{host_url}/api/share/v6/pair/claim"), claim).await {
            Ok(response) => response,
            Err(error) => return error,
        };
    if !success || value.get("ok").and_then(Value::as_bool) != Some(true) {
        return value;
    }
    let Some(status_token) = value.get("statusToken").and_then(Value::as_str) else {
        return error_value("pairing-response-invalid", "配对宿主未返回状态令牌");
    };
    let peer_device_id = claim
        .get("device")
        .and_then(|device| device.get("deviceId"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let peer_public_key = claim
        .get("device")
        .and_then(|device| device.get("publicKey"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if let Err(error) =
        super::pairing::register_outgoing(invite, peer_device_id, peer_public_key, status_token)
    {
        return error_value(error.code, error.message);
    }
    if let Some(object) = value.as_object_mut() {
        object.insert("hostUrl".into(), Value::String(host_url));
        object.remove("statusToken");
    }
    super::supervisor().record_identity_audit(
        audit_action,
        "ok",
        format!(
            "pairing={}",
            value
                .get("pairingId")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        ),
    );
    value
}

#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
async fn resolve_presence_device(control_code: &str) -> Result<Value, Value> {
    resolve_lan_device(json!({ "controlCode": control_code })).await
}

#[cfg(all(feature = "share-device-id", not(any(target_os = "android", target_os = "ios"))))]
async fn resolve_lan_device(query: Value) -> Result<Value, Value> {
    let mut peers: Vec<String> = crate::server::discovery::multicast_peers()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .values()
        .filter(|peer| peer.reachable != Some(false))
        .filter_map(|peer| {
            let ip: std::net::IpAddr = peer.ip.parse().ok()?;
            super::api::direct_lan_ip(ip)
                .then(|| format!("http://{}", std::net::SocketAddr::new(ip, peer.port)))
        })
        .take(64)
        .collect();
    // 多播被路由器/企业网络过滤时，复用用户已经保存的单播地址。
    for favorite in crate::server::discovery::favorites()
        .lock().unwrap_or_else(|error| error.into_inner()).iter() {
        if let Ok(ip) = favorite.ip.parse::<std::net::IpAddr>() {
            if super::api::direct_lan_ip(ip) {
                let base = format!("http://{}", std::net::SocketAddr::new(ip, favorite.port));
                if !peers.contains(&base) { peers.push(base); }
            }
        }
    }
    let results = futures_util::future::join_all(peers.iter().map(|base| {
        let url = format!("{base}/api/share/v6/devices/resolve");
        let body = query.clone();
        async move {
            post_json_value_with_timeout(&url, &body, std::time::Duration::from_secs(2)).await
        }
    })).await;
    for (base, result) in peers.into_iter().zip(results) {
        let Ok((true, mut value)) = result else { continue };
        if value.get("ok").and_then(Value::as_bool) != Some(true) { continue; }
        let Some(device) = value.get("device") else { continue; };
        let Some(signature) = value.get("signature").and_then(Value::as_str) else { continue; };
        if verify_presence_device(device, signature).is_err() { continue; }
        if query.get("deviceId").and_then(Value::as_str).is_some_and(|id| {
            device.get("deviceId").and_then(Value::as_str) != Some(id)
        }) { continue; }
        if let Some(object) = value.as_object_mut() {
            object.insert("hostUrl".into(), Value::String(base));
        }
        return Ok(value);
    }
    Err(error_value("device-not-found", "局域网内未找到该设备；请确认双方已启动服务，若网络禁用组播，请先在附近设备添加对方地址"))
}

#[cfg(all(
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
fn verify_presence_device(
    device: &Value,
    signature: &str,
) -> Result<(), super::device_identity::DeviceIdentityError> {
    use super::device_identity::{
        control_code_from_public_key, decode_public_key, device_id_from_public_key,
        is_unsafe_display_char, valid_control_code, valid_device_id, verify_fields,
        DeviceIdentityError,
    };
    let field = |key: &str| {
        device
            .get(key)
            .and_then(Value::as_str)
            .ok_or_else(|| DeviceIdentityError::new("device-resolve-invalid", "设备描述不完整"))
    };
    let device_id = field("deviceId")?;
    let public_key = field("publicKey")?;
    let control_code = field("controlCode")?;
    let name = field("name")?;
    let platform = field("platform")?;
    let issued_at_ms = device
        .get("issuedAtMs")
        .and_then(Value::as_u64)
        .ok_or_else(|| DeviceIdentityError::new("device-resolve-invalid", "设备注册时间缺失"))?;
    if !valid_device_id(device_id)
        || !valid_control_code(control_code)
        || name.is_empty()
        || name.chars().count() > 64
        || name.chars().any(is_unsafe_display_char)
        || platform.is_empty()
        || platform.len() > 32
    {
        return Err(DeviceIdentityError::new(
            "device-resolve-invalid",
            "设备描述字段无效",
        ));
    }
    let public_key_bytes = decode_public_key(public_key)?;
    if device_id != device_id_from_public_key(&public_key_bytes) {
        return Err(DeviceIdentityError::new(
            "device-resolve-invalid",
            "设备 ID 与公钥不匹配",
        ));
    }
    if control_code != control_code_from_public_key(&public_key_bytes) {
        return Err(DeviceIdentityError::new(
            "device-resolve-invalid",
            "设备控制码与公钥不匹配",
        ));
    }
    let issued = issued_at_ms.to_string();
    verify_fields(
        public_key,
        b"CCFLASH-DEVICE-REGISTER-V1\0",
        &[
            device_id.as_bytes(),
            public_key.as_bytes(),
            control_code.as_bytes(),
            name.as_bytes(),
            platform.as_bytes(),
            issued.as_bytes(),
        ],
        signature,
    )
}

#[cfg(all(
    test,
    feature = "share-device-id",
    not(any(target_os = "android", target_os = "ios"))
))]
mod tests {
    use super::*;
    use crate::share::device_identity::DeviceIdentity;

    #[test]
    fn verifies_presence_registration_and_rejects_tampering() {
        let identity = DeviceIdentity::from_test_seed(31);
        let issued_at_ms = super::super::model::unix_ms();
        let issued = issued_at_ms.to_string();
        let signature = identity.sign_fields(
            b"CCFLASH-DEVICE-REGISTER-V1\0",
            &[
                identity.device_id().as_bytes(),
                identity.public_key().as_bytes(),
                identity.control_code().as_bytes(),
                b"Presence Test",
                b"macos",
                issued.as_bytes(),
            ],
        );
        let mut device = json!({
            "deviceId": identity.device_id(),
            "publicKey": identity.public_key(),
            "controlCode": identity.control_code(),
            "name": "Presence Test",
            "platform": "macos",
            "issuedAtMs": issued_at_ms,
        });
        verify_presence_device(&device, &signature).expect("valid presence registration");
        device["name"] = Value::String("Tampered".into());
        assert_eq!(
            verify_presence_device(&device, &signature)
                .expect_err("tampered registration")
                .code,
            "identity-signature-verification-failed"
        );
    }
}
