#![allow(dead_code)] // pending_json 为远控流程预留序列化层, 2026-12-21 CI 门禁
use super::{
    device_identity::{
        control_code_from_public_key, decode_public_key, device_id_from_public_key,
        is_unsafe_display_char, secure_random, valid_control_code, valid_device_id, verify_fields,
        DeviceIdentity, DeviceIdentityError,
    },
    pairing::PairingDevice,
    trust_store::{TrustLevel, TrustedDeviceStore},
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

const CONNECT_SCHEMA_VERSION: u8 = 1;
const CONNECT_CODE_SCHEMA_VERSION: u8 = 2;
const CONNECT_REQUEST_TTL: Duration = Duration::from_secs(60);
const CONNECT_REPLAY_TTL: Duration = Duration::from_secs(2 * 60);
const CONNECT_REPLAY_MAX: usize = 256;
const CONNECT_RESPONSE_TTL_SECS: u64 = 5 * 60;
const CONNECT_PENDING_TTL: Duration = Duration::from_secs(5 * 60);
const CONNECT_COMPLETION_TTL: Duration = Duration::from_secs(5 * 60);
/// deciding 状态强制重置阈值(遍2 中低-6): 正常审批为秒级人机交互, 超过 60s 仍在
/// deciding 视为上次审批流程中断(未 restore), 允许覆盖/重新进入。
const CONNECT_DECIDING_TIMEOUT_MS: u64 = 60 * 1000;
const CONNECT_PENDING_MAX: usize = 32;
const CONNECT_COMPLETION_MAX: usize = 128;
const CONNECT_OUTGOING_MAX: usize = 32;
const CONNECT_REQUEST_DOMAIN: &[u8] = b"CCFLASH-CONNECT-REQUEST-V1\0";
const CONNECT_STATUS_DOMAIN: &[u8] = b"CCFLASH-CONNECT-STATUS-V1\0";
const CONNECT_SESSION_DOMAIN: &[u8] = b"CCFLASH-CONNECT-SESSION-V1\0";
const CONNECT_RESPONSE_DOMAIN: &[u8] = b"CCFLASH-CONNECT-RESPONSE-V1\0";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ConnectLevel {
    View,
    Control,
}

impl ConnectLevel {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "view" => Some(Self::View),
            "control" => Some(Self::Control),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Control => "control",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ConnectRequest {
    schema_version: u8,
    host_device_id: String,
    request_id: String,
    requester: PairingDevice,
    level: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    authorization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host_control_code: Option<String>,
    issued_at_ms: u64,
    signature: String,
}

impl ConnectRequest {
    pub(crate) fn request_id(&self) -> &str {
        &self.request_id
    }

    pub(crate) fn host_device_id(&self) -> &str {
        &self.host_device_id
    }

    pub(crate) fn requested_level(&self) -> Option<ConnectLevel> {
        ConnectLevel::parse(&self.level)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct VerifiedConnectRequest {
    pub(crate) request_id: String,
    pub(crate) host_device_id: String,
    pub(crate) requester_device_id: String,
    pub(crate) requester: PairingDevice,
    pub(crate) level: ConnectLevel,
    pub(crate) code_authorized: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ConnectResponse {
    schema_version: u8,
    request_id: String,
    host_device_id: String,
    requester_device_id: String,
    share_url: String,
    expires_in_sec: u64,
    issued_at_ms: u64,
    host_signature: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ConnectStatusRequest {
    schema_version: u8,
    host_device_id: String,
    request_id: String,
    requester_device_id: String,
    issued_at_ms: u64,
    signature: String,
}

#[derive(Clone, Debug)]
pub(crate) struct VerifiedConnectStatus {
    pub(crate) request_id: String,
    pub(crate) host_device_id: String,
    pub(crate) requester_device_id: String,
}

/// 发起端自动重连监测(2026-12-30 AirHand 式无感重连): 按创建会话的连接请求查询
/// 会话状态(action=status)或在控制窗口关闭时结束会话(action=end)。字段与状态
/// 请求同形, 但签名域独立, 两个端点的请求不可互换; action 缺省为 status。
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ConnectSessionRequest {
    schema_version: u8,
    host_device_id: String,
    request_id: String,
    requester_device_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    action: Option<String>,
    issued_at_ms: u64,
    signature: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ConnectSessionAction {
    Status,
    End,
}

impl ConnectSessionAction {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::End => "end",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct VerifiedConnectSession {
    pub(crate) request_id: String,
    pub(crate) host_device_id: String,
    pub(crate) requester_device_id: String,
    pub(crate) action: ConnectSessionAction,
}

#[derive(Clone, Debug)]
pub(crate) struct PendingConnect {
    generation: u64,
    admission: crate::server::ShareAdmission,
    request_id: String,
    host_device_id: String,
    requester: PairingDevice,
    level: ConnectLevel,
    code_authorized: bool,
    created_at_ms: u64,
    expires_at: Instant,
    deciding: bool,
    /// 进入 deciding 的时刻(遍2 中低-6): 审批流程中断未 restore 时, 超过
    /// CONNECT_DECIDING_TIMEOUT_MS 允许强制重置, 否则该设备在剩余 TTL 内
    /// 恒报"正在审批中"无法重新发起。
    deciding_at_ms: Option<u64>,
}

impl PendingConnect {
    pub(crate) fn admission(&self) -> crate::server::ShareAdmission {
        self.admission
    }

    pub(crate) fn level(&self) -> ConnectLevel {
        self.level
    }

    pub(crate) fn requester_device_id(&self) -> &str {
        &self.requester.device_id
    }

    pub(crate) fn requester_public_key(&self) -> &str {
        &self.requester.public_key
    }

    pub(crate) fn code_authorized(&self) -> bool {
        self.code_authorized
    }

    pub(crate) fn verified(&self) -> VerifiedConnectRequest {
        VerifiedConnectRequest {
            request_id: self.request_id.clone(),
            host_device_id: self.host_device_id.clone(),
            requester_device_id: self.requester.device_id.clone(),
            requester: self.requester.clone(),
            level: self.level,
            code_authorized: self.code_authorized,
        }
    }
}

#[derive(Clone, Debug)]
enum ConnectDecision {
    Approved,
    Denied,
}

#[derive(Clone, Debug)]
struct ConnectCompletion {
    pending: PendingConnect,
    decision: ConnectDecision,
    response: Option<ConnectResponse>,
    completed_at_ms: u64,
    expires_at: Instant,
}

#[derive(Clone, Debug)]
struct OutgoingConnect {
    generation: u64,
    request: ConnectRequest,
    host_public_key: String,
    host_url: String,
    expires_at: Instant,
}

struct ConnectRuntime {
    generation: u64,
    pending: HashMap<String, PendingConnect>,
    completions: HashMap<String, ConnectCompletion>,
    outgoing: HashMap<String, OutgoingConnect>,
}

impl Default for ConnectRuntime {
    fn default() -> Self {
        Self {
            generation: 1,
            pending: HashMap::new(),
            completions: HashMap::new(),
            outgoing: HashMap::new(),
        }
    }
}

pub(crate) fn create_request(
    identity: &DeviceIdentity,
    host_device_id: &str,
    level: ConnectLevel,
) -> Result<ConnectRequest, DeviceIdentityError> {
    if !valid_device_id(host_device_id) || host_device_id == identity.device_id() {
        return Err(DeviceIdentityError::new(
            "connect-target-invalid",
            "可信连接目标设备无效",
        ));
    }
    let request_id = random_request_id()?;
    let issued_at_ms = super::model::unix_ms();
    let mut request = ConnectRequest {
        schema_version: CONNECT_SCHEMA_VERSION,
        host_device_id: host_device_id.into(),
        request_id,
        requester: PairingDevice {
            device_id: identity.device_id().into(),
            public_key: identity.public_key().into(),
            control_code: identity.control_code().into(),
            name: super::pairing::local_device_name(),
            platform: super::pairing::local_platform().into(),
        },
        level: level.as_str().into(),
        authorization: None,
        host_control_code: None,
        issued_at_ms,
        signature: String::new(),
    };
    let issued = request.issued_at_ms.to_string();
    request.signature = identity.sign_fields(
        CONNECT_REQUEST_DOMAIN,
        &[
            request.host_device_id.as_bytes(),
            request.request_id.as_bytes(),
            request.requester.device_id.as_bytes(),
            request.requester.public_key.as_bytes(),
            request.requester.control_code.as_bytes(),
            request.requester.name.as_bytes(),
            request.requester.platform.as_bytes(),
            request.level.as_bytes(),
            issued.as_bytes(),
        ],
    );
    Ok(request)
}

pub(crate) fn create_code_request(
    identity: &DeviceIdentity,
    host_device_id: &str,
    host_control_code: &str,
) -> Result<ConnectRequest, DeviceIdentityError> {
    if !valid_device_id(host_device_id)
        || host_device_id == identity.device_id()
        || !valid_control_code(host_control_code)
    {
        return Err(DeviceIdentityError::new(
            "connect-target-invalid",
            "连接码目标设备无效",
        ));
    }
    let request_id = random_request_id()?;
    let issued_at_ms = super::model::unix_ms();
    let mut request = ConnectRequest {
        schema_version: CONNECT_CODE_SCHEMA_VERSION,
        host_device_id: host_device_id.into(),
        request_id,
        requester: PairingDevice {
            device_id: identity.device_id().into(),
            public_key: identity.public_key().into(),
            control_code: identity.control_code().into(),
            name: super::pairing::local_device_name(),
            platform: super::pairing::local_platform().into(),
        },
        level: ConnectLevel::Control.as_str().into(),
        authorization: Some("control-code".into()),
        host_control_code: Some(host_control_code.into()),
        issued_at_ms,
        signature: String::new(),
    };
    let issued = request.issued_at_ms.to_string();
    request.signature = identity.sign_fields(
        CONNECT_REQUEST_DOMAIN,
        &[
            request.host_device_id.as_bytes(),
            request.request_id.as_bytes(),
            request.requester.device_id.as_bytes(),
            request.requester.public_key.as_bytes(),
            request.requester.control_code.as_bytes(),
            request.requester.name.as_bytes(),
            request.requester.platform.as_bytes(),
            request.level.as_bytes(),
            request
                .authorization
                .as_deref()
                .unwrap_or_default()
                .as_bytes(),
            request
                .host_control_code
                .as_deref()
                .unwrap_or_default()
                .as_bytes(),
            issued.as_bytes(),
        ],
    );
    Ok(request)
}

pub(crate) fn verify_request(
    host: &DeviceIdentity,
    request: ConnectRequest,
    store: &TrustedDeviceStore,
) -> Result<VerifiedConnectRequest, DeviceIdentityError> {
    validate_request_shape(&request, host.device_id())?;
    let level = ConnectLevel::parse(&request.level)
        .ok_or_else(|| DeviceIdentityError::new("connect-level-invalid", "可信连接权限无效"))?;
    let code_authorized = request.schema_version == CONNECT_CODE_SCHEMA_VERSION
        && request.authorization.as_deref() == Some("control-code")
        && request.host_control_code.as_deref() == Some(host.access_code());
    if request.schema_version == CONNECT_CODE_SCHEMA_VERSION
        && (!code_authorized || level != ConnectLevel::Control)
    {
        return Err(DeviceIdentityError::new(
            "connect-code-authorization-invalid",
            "连接码控制授权无效",
        ));
    }
    if !code_authorized {
        let policy = store
            .peer_policy(&request.requester.device_id)
            .ok_or_else(|| {
                DeviceIdentityError::new("connect-trust-denied", "发起设备不在可信设备库中")
            })?;
        if policy.public_key != request.requester.public_key {
            return Err(DeviceIdentityError::new(
                "connect-public-key-mismatch",
                "发起设备公钥与可信记录不一致",
            ));
        }
        if level == ConnectLevel::Control && policy.level != TrustLevel::Control {
            return Err(DeviceIdentityError::new(
                "connect-control-not-trusted",
                "发起设备没有可信控制权限",
            ));
        }
    }
    let issued = request.issued_at_ms.to_string();
    if code_authorized {
        verify_fields(
            &request.requester.public_key,
            CONNECT_REQUEST_DOMAIN,
            &[
                request.host_device_id.as_bytes(),
                request.request_id.as_bytes(),
                request.requester.device_id.as_bytes(),
                request.requester.public_key.as_bytes(),
                request.requester.control_code.as_bytes(),
                request.requester.name.as_bytes(),
                request.requester.platform.as_bytes(),
                request.level.as_bytes(),
                request
                    .authorization
                    .as_deref()
                    .unwrap_or_default()
                    .as_bytes(),
                request
                    .host_control_code
                    .as_deref()
                    .unwrap_or_default()
                    .as_bytes(),
                issued.as_bytes(),
            ],
            &request.signature,
        )?;
    } else {
        verify_fields(
            &request.requester.public_key,
            CONNECT_REQUEST_DOMAIN,
            &[
                request.host_device_id.as_bytes(),
                request.request_id.as_bytes(),
                request.requester.device_id.as_bytes(),
                request.requester.public_key.as_bytes(),
                request.requester.control_code.as_bytes(),
                request.requester.name.as_bytes(),
                request.requester.platform.as_bytes(),
                request.level.as_bytes(),
                issued.as_bytes(),
            ],
            &request.signature,
        )?;
    }
    if !remember_request(&request.request_id, Instant::now()) {
        return Err(DeviceIdentityError::new(
            "connect-request-replayed",
            "可信连接请求已使用或重放",
        ));
    }
    let requester_device_id = request.requester.device_id.clone();
    Ok(VerifiedConnectRequest {
        request_id: request.request_id,
        host_device_id: request.host_device_id,
        requester_device_id,
        requester: request.requester,
        level,
        code_authorized,
    })
}

pub(crate) fn create_status_request(
    identity: &DeviceIdentity,
    host_device_id: &str,
    request_id: &str,
) -> Result<ConnectStatusRequest, DeviceIdentityError> {
    if !valid_device_id(host_device_id)
        || host_device_id == identity.device_id()
        || !valid_request_id(request_id)
    {
        return Err(DeviceIdentityError::new(
            "connect-status-target-invalid",
            "可信连接状态目标无效",
        ));
    }
    let mut request = ConnectStatusRequest {
        schema_version: CONNECT_SCHEMA_VERSION,
        host_device_id: host_device_id.into(),
        request_id: request_id.into(),
        requester_device_id: identity.device_id().into(),
        issued_at_ms: super::model::unix_ms(),
        signature: String::new(),
    };
    let issued = request.issued_at_ms.to_string();
    request.signature = identity.sign_fields(
        CONNECT_STATUS_DOMAIN,
        &[
            request.host_device_id.as_bytes(),
            request.request_id.as_bytes(),
            request.requester_device_id.as_bytes(),
            issued.as_bytes(),
        ],
    );
    Ok(request)
}

pub(crate) fn verify_status_request(
    host: &DeviceIdentity,
    request: ConnectStatusRequest,
    store: &TrustedDeviceStore,
) -> Result<VerifiedConnectStatus, DeviceIdentityError> {
    let now = super::model::unix_ms();
    if request.schema_version != CONNECT_SCHEMA_VERSION
        || request.host_device_id != host.device_id()
        || !valid_device_id(&request.host_device_id)
        || !valid_request_id(&request.request_id)
        || !valid_device_id(&request.requester_device_id)
        || request.requester_device_id == request.host_device_id
        || now.abs_diff(request.issued_at_ms) > CONNECT_REQUEST_TTL.as_millis() as u64
    {
        return Err(DeviceIdentityError::new(
            "connect-status-invalid",
            "可信连接状态请求无效",
        ));
    }
    let policy = store
        .peer_policy(&request.requester_device_id)
        .ok_or_else(|| {
            DeviceIdentityError::new("connect-trust-denied", "发起设备不在可信设备库中")
        })?;
    let issued = request.issued_at_ms.to_string();
    verify_fields(
        &policy.public_key,
        CONNECT_STATUS_DOMAIN,
        &[
            request.host_device_id.as_bytes(),
            request.request_id.as_bytes(),
            request.requester_device_id.as_bytes(),
            issued.as_bytes(),
        ],
        &request.signature,
    )?;
    Ok(VerifiedConnectStatus {
        request_id: request.request_id,
        host_device_id: request.host_device_id,
        requester_device_id: request.requester_device_id,
    })
}

pub(crate) fn create_session_request(
    identity: &DeviceIdentity,
    host_device_id: &str,
    request_id: &str,
    action: ConnectSessionAction,
) -> Result<ConnectSessionRequest, DeviceIdentityError> {
    if !valid_device_id(host_device_id)
        || host_device_id == identity.device_id()
        || !valid_request_id(request_id)
    {
        return Err(DeviceIdentityError::new(
            "connect-session-target-invalid",
            "会话监测目标无效",
        ));
    }
    let mut request = ConnectSessionRequest {
        schema_version: CONNECT_SCHEMA_VERSION,
        host_device_id: host_device_id.into(),
        request_id: request_id.into(),
        requester_device_id: identity.device_id().into(),
        action: Some(action.as_str().into()),
        issued_at_ms: super::model::unix_ms(),
        signature: String::new(),
    };
    let fields = session_request_fields(&request);
    request.signature = identity.sign_fields(
        CONNECT_SESSION_DOMAIN,
        &fields.iter().map(Vec::as_slice).collect::<Vec<_>>(),
    );
    Ok(request)
}

/// 签名覆盖域: host/request/requester/action/issuedAt 五段, 与状态请求域分离。
fn session_request_fields(request: &ConnectSessionRequest) -> Vec<Vec<u8>> {
    vec![
        request.host_device_id.as_bytes().to_vec(),
        request.request_id.as_bytes().to_vec(),
        request.requester_device_id.as_bytes().to_vec(),
        request.action.clone().unwrap_or_default().into_bytes(),
        request.issued_at_ms.to_string().into_bytes(),
    ]
}

pub(crate) fn verify_session_request(
    host: &DeviceIdentity,
    request: ConnectSessionRequest,
    store: &TrustedDeviceStore,
) -> Result<VerifiedConnectSession, DeviceIdentityError> {
    let now = super::model::unix_ms();
    let action = match request.action.as_deref().unwrap_or("status") {
        "status" => ConnectSessionAction::Status,
        "end" => ConnectSessionAction::End,
        _ => {
            return Err(DeviceIdentityError::new(
                "connect-session-invalid",
                "会话监测请求无效",
            ));
        }
    };
    if request.schema_version != CONNECT_SCHEMA_VERSION
        || request.host_device_id != host.device_id()
        || !valid_device_id(&request.host_device_id)
        || !valid_request_id(&request.request_id)
        || !valid_device_id(&request.requester_device_id)
        || request.requester_device_id == request.host_device_id
        || now.abs_diff(request.issued_at_ms) > CONNECT_REQUEST_TTL.as_millis() as u64
    {
        return Err(DeviceIdentityError::new(
            "connect-session-invalid",
            "会话监测请求无效",
        ));
    }
    let policy = store
        .peer_policy(&request.requester_device_id)
        .ok_or_else(|| {
            DeviceIdentityError::new("connect-trust-denied", "发起设备不在可信设备库中")
        })?;
    verify_fields(
        &policy.public_key,
        CONNECT_SESSION_DOMAIN,
        &session_request_fields(&request)
            .iter()
            .map(Vec::as_slice)
            .collect::<Vec<_>>(),
        &request.signature,
    )?;
    Ok(VerifiedConnectSession {
        request_id: request.request_id,
        host_device_id: request.host_device_id,
        requester_device_id: request.requester_device_id,
        action,
    })
}

pub(crate) fn create_response(
    host: &DeviceIdentity,
    request: &VerifiedConnectRequest,
    share_url: &str,
    expected_host_url: &str,
) -> Result<ConnectResponse, DeviceIdentityError> {
    if request.host_device_id != host.device_id() {
        return Err(DeviceIdentityError::new(
            "connect-host-mismatch",
            "可信连接响应宿主不匹配",
        ));
    }
    validate_share_url(share_url, expected_host_url)?;
    let mut response = ConnectResponse {
        schema_version: CONNECT_SCHEMA_VERSION,
        request_id: request.request_id.clone(),
        host_device_id: host.device_id().into(),
        requester_device_id: request.requester_device_id.clone(),
        share_url: share_url.into(),
        expires_in_sec: CONNECT_RESPONSE_TTL_SECS,
        issued_at_ms: super::model::unix_ms(),
        host_signature: String::new(),
    };
    let expires = response.expires_in_sec.to_string();
    let issued = response.issued_at_ms.to_string();
    response.host_signature = host.sign_fields(
        CONNECT_RESPONSE_DOMAIN,
        &[
            response.request_id.as_bytes(),
            response.host_device_id.as_bytes(),
            response.requester_device_id.as_bytes(),
            response.share_url.as_bytes(),
            expires.as_bytes(),
            issued.as_bytes(),
        ],
    );
    Ok(response)
}

pub(crate) fn verify_response(
    host_public_key: &str,
    request: &ConnectRequest,
    response: ConnectResponse,
    expected_host_url: &str,
) -> Result<String, DeviceIdentityError> {
    validate_response_shape(&response)?;
    if response.request_id != request.request_id
        || response.host_device_id != request.host_device_id
        || response.requester_device_id != request.requester.device_id
    {
        return Err(DeviceIdentityError::new(
            "connect-response-mismatch",
            "可信连接响应与请求不匹配",
        ));
    }
    let expires = response.expires_in_sec.to_string();
    let issued = response.issued_at_ms.to_string();
    verify_fields(
        host_public_key,
        CONNECT_RESPONSE_DOMAIN,
        &[
            response.request_id.as_bytes(),
            response.host_device_id.as_bytes(),
            response.requester_device_id.as_bytes(),
            response.share_url.as_bytes(),
            expires.as_bytes(),
            issued.as_bytes(),
        ],
        &response.host_signature,
    )?;
    validate_share_url(&response.share_url, expected_host_url)?;
    Ok(response.share_url)
}

/// 根据本次 HTTP 请求实际访问的本机网卡，重新签发宿主分享地址。
pub(crate) fn retarget_status_response(
    value: &mut serde_json::Value,
    host: &DeviceIdentity,
    origin: &str,
) -> Result<(), DeviceIdentityError> {
    let Some(raw) = value.get("response").filter(|raw| !raw.is_null()) else { return Ok(()); };
    let mut response: ConnectResponse = serde_json::from_value(raw.clone()).map_err(|_| {
        DeviceIdentityError::new("connect-response-invalid", "连接响应格式无效")
    })?;
    if response.host_device_id != host.device_id() {
        return Err(DeviceIdentityError::new("connect-response-mismatch", "连接响应的宿主身份不匹配"));
    }
    validate_response_shape(&response)?;
    let previous_expires = response.expires_in_sec.to_string();
    let previous_issued = response.issued_at_ms.to_string();
    verify_fields(host.public_key(), CONNECT_RESPONSE_DOMAIN, &[
        response.request_id.as_bytes(), response.host_device_id.as_bytes(),
        response.requester_device_id.as_bytes(), response.share_url.as_bytes(),
        previous_expires.as_bytes(), previous_issued.as_bytes(),
    ], &response.host_signature)?;
    let old = reqwest::Url::parse(&response.share_url).map_err(|_| {
        DeviceIdentityError::new("connect-share-url-invalid", "连接分享地址无效")
    })?;
    let old_origin = old.origin().ascii_serialization();
    validate_share_url(&response.share_url, &old_origin)?;
    let ticket = old.fragment().unwrap_or_default();
    let new_url = format!("{origin}/share#t={}", ticket.strip_prefix("t=").unwrap_or_default());
    validate_share_url(&new_url, origin)?;
    response.share_url = new_url;
    let expires = response.expires_in_sec.to_string();
    let issued = response.issued_at_ms.to_string();
    response.host_signature = host.sign_fields(CONNECT_RESPONSE_DOMAIN, &[
        response.request_id.as_bytes(), response.host_device_id.as_bytes(),
        response.requester_device_id.as_bytes(), response.share_url.as_bytes(),
        expires.as_bytes(), issued.as_bytes(),
    ]);
    value["response"] = serde_json::to_value(response).map_err(|_| {
        DeviceIdentityError::new("connect-response-invalid", "连接响应编码失败")
    })?;
    Ok(())
}

pub(crate) fn runtime_generation() -> u64 {
    runtime().generation
}

pub(crate) fn enqueue_pending(
    verified: &VerifiedConnectRequest,
    expected_generation: u64,
    admission: crate::server::ShareAdmission,
) -> Result<serde_json::Value, DeviceIdentityError> {
    let now = Instant::now();
    let mut runtime = runtime();
    cleanup(&mut runtime, now);
    if runtime.generation != expected_generation || !admission.is_current() {
        return Err(DeviceIdentityError::new(
            "connect-runtime-stopped",
            "共享服务已停止，可信连接请求已取消",
        ));
    }
    if runtime.pending.contains_key(&verified.request_id) {
        return Err(DeviceIdentityError::new(
            "connect-request-duplicate",
            "可信连接请求已存在",
        ));
    }
    if let Some((existing_id, existing)) = runtime
        .pending
        .iter()
        .find(|(_, pending)| {
            pending.requester.device_id.as_str() == verified.requester_device_id.as_str()
        })
        .map(|(request_id, pending)| (request_id.clone(), pending.clone()))
    {
        if existing.deciding && !deciding_stuck(&existing) {
            return Err(DeviceIdentityError::new(
                "connect-pending-busy",
                "该设备的可信连接正在审批中",
            ));
        }
        runtime.pending.remove(&existing_id);
    }
    if runtime.pending.len() >= CONNECT_PENDING_MAX {
        return Err(DeviceIdentityError::new(
            "connect-pending-full",
            "待批准可信连接已达到上限",
        ));
    }
    let pending = PendingConnect {
        generation: runtime.generation,
        admission,
        request_id: verified.request_id.clone(),
        host_device_id: verified.host_device_id.clone(),
        requester: verified.requester.clone(),
        level: verified.level,
        code_authorized: verified.code_authorized,
        created_at_ms: super::model::unix_ms(),
        expires_at: now + CONNECT_PENDING_TTL,
        deciding: false,
        deciding_at_ms: None,
    };
    let value = pending_json_entry(&pending, now);
    runtime.pending.insert(pending.request_id.clone(), pending);
    Ok(value)
}

pub(crate) fn pending_json() -> serde_json::Value {
    let now = Instant::now();
    let mut runtime = runtime();
    cleanup(&mut runtime, now);
    let mut pending = runtime
        .pending
        .values()
        .map(|entry| pending_json_entry(entry, now))
        .collect::<Vec<_>>();
    pending.sort_by(|left, right| {
        right
            .get("createdAtMs")
            .and_then(serde_json::Value::as_u64)
            .cmp(&left.get("createdAtMs").and_then(serde_json::Value::as_u64))
    });
    serde_json::json!({
        "available": true,
        "pending": pending
    })
}

pub(crate) fn begin_pending_decision(
    request_id: &str,
    admission: crate::server::ShareAdmission,
) -> Result<PendingConnect, DeviceIdentityError> {
    if !valid_request_id(request_id) {
        return Err(DeviceIdentityError::new(
            "connect-request-id-invalid",
            "可信连接请求 ID 无效",
        ));
    }
    let now = Instant::now();
    let mut runtime = runtime();
    cleanup(&mut runtime, now);
    let pending = runtime.pending.get_mut(request_id).ok_or_else(|| {
        DeviceIdentityError::new("connect-pending-not-found", "待批准可信连接不存在或已过期")
    })?;
    if pending.admission != admission || !admission.is_current() {
        return Err(DeviceIdentityError::new(
            "connect-runtime-stopped",
            "共享服务已停止，可信连接审批已取消",
        ));
    }
    if pending.deciding && !deciding_stuck(pending) {
        return Err(DeviceIdentityError::new(
            "connect-pending-busy",
            "可信连接正在处理中",
        ));
    }
    pending.deciding = true;
    pending.deciding_at_ms = Some(super::model::unix_ms());
    Ok(pending.clone())
}

/// deciding 是否已超龄(审批流程中断且未 restore 的卡死态, 见 CONNECT_DECIDING_TIMEOUT_MS)
fn deciding_stuck(pending: &PendingConnect) -> bool {
    pending.deciding_at_ms.is_some_and(|at| {
        super::model::unix_ms().saturating_sub(at) >= CONNECT_DECIDING_TIMEOUT_MS
    })
}

pub(crate) fn restore_pending(mut pending: PendingConnect) {
    let now = Instant::now();
    if pending.expires_at <= now {
        return;
    }
    let mut runtime = runtime();
    cleanup(&mut runtime, now);
    if runtime.generation != pending.generation || !pending.admission.is_current() {
        return;
    }
    pending.deciding = false;
    pending.deciding_at_ms = None;
    if let Some(existing) = runtime.pending.get_mut(&pending.request_id) {
        *existing = pending;
    } else {
        runtime.pending.insert(pending.request_id.clone(), pending);
    }
}

pub(crate) fn complete_pending(
    pending: PendingConnect,
    response: ConnectResponse,
) -> Result<(), DeviceIdentityError> {
    let now = Instant::now();
    let mut runtime = runtime();
    cleanup(&mut runtime, now);
    if runtime.generation != pending.generation || !pending.admission.is_current() {
        return Err(DeviceIdentityError::new(
            "connect-runtime-stopped",
            "共享服务已停止，可信连接审批已取消",
        ));
    }
    runtime.pending.remove(&pending.request_id);
    insert_completion_locked(
        &mut runtime,
        pending,
        ConnectDecision::Approved,
        Some(response),
        now,
    );
    Ok(())
}

pub(crate) fn deny_pending(pending: PendingConnect) -> Result<(), DeviceIdentityError> {
    let now = Instant::now();
    let mut runtime = runtime();
    cleanup(&mut runtime, now);
    if runtime.generation != pending.generation || !pending.admission.is_current() {
        return Err(DeviceIdentityError::new(
            "connect-runtime-stopped",
            "共享服务已停止，可信连接审批已取消",
        ));
    }
    runtime.pending.remove(&pending.request_id);
    insert_completion_locked(&mut runtime, pending, ConnectDecision::Denied, None, now);
    Ok(())
}

pub(crate) fn status_json(
    status: &VerifiedConnectStatus,
) -> Result<serde_json::Value, DeviceIdentityError> {
    let now = Instant::now();
    let mut runtime = runtime();
    cleanup(&mut runtime, now);
    if let Some(pending) = runtime.pending.get(&status.request_id) {
        if pending.host_device_id != status.host_device_id
            || pending.requester.device_id != status.requester_device_id
        {
            return Err(connect_status_not_found());
        }
        return Ok(serde_json::json!({
            "state": "pending",
            "requestId": status.request_id,
            "expiresInSec": pending.expires_at.saturating_duration_since(now).as_secs()
        }));
    }
    let Some(completion) = runtime.completions.get(&status.request_id) else {
        return Err(connect_status_not_found());
    };
    if completion.pending.host_device_id != status.host_device_id
        || completion.pending.requester.device_id != status.requester_device_id
    {
        return Err(connect_status_not_found());
    }
    let state = match completion.decision {
        ConnectDecision::Approved => "approved",
        ConnectDecision::Denied => "denied",
    };
    Ok(serde_json::json!({
        "state": state,
        "requestId": status.request_id,
        "completedAtMs": completion.completed_at_ms,
        "response": completion.response
    }))
}

pub(crate) fn register_outgoing(
    request: ConnectRequest,
    host_public_key: &str,
    host_url: &str,
    expected_generation: u64,
) -> Result<(), DeviceIdentityError> {
    let host_key = decode_public_key(host_public_key)?;
    if device_id_from_public_key(&host_key) != request.host_device_id
        || request.requested_level().is_none()
    {
        return Err(DeviceIdentityError::new(
            "connect-outgoing-invalid",
            "待确认可信连接的目标身份无效",
        ));
    }
    let now = Instant::now();
    let mut runtime = runtime();
    cleanup(&mut runtime, now);
    if runtime.generation != expected_generation {
        return Err(DeviceIdentityError::new(
            "connect-runtime-stopped",
            "共享服务已停止，可信连接请求已取消",
        ));
    }
    if !runtime.outgoing.contains_key(&request.request_id)
        && runtime.outgoing.len() >= CONNECT_OUTGOING_MAX
    {
        return Err(DeviceIdentityError::new(
            "connect-outgoing-full",
            "待确认可信连接已达到上限",
        ));
    }
    let generation = runtime.generation;
    runtime.outgoing.insert(
        request.request_id.clone(),
        OutgoingConnect {
            generation,
            request,
            host_public_key: host_public_key.into(),
            host_url: host_url.into(),
            expires_at: now + CONNECT_COMPLETION_TTL,
        },
    );
    Ok(())
}

pub(crate) fn outgoing_context(
    request_id: &str,
) -> Result<(u64, ConnectRequest, String, String), DeviceIdentityError> {
    if !valid_request_id(request_id) {
        return Err(DeviceIdentityError::new(
            "connect-request-id-invalid",
            "可信连接请求 ID 无效",
        ));
    }
    let now = Instant::now();
    let mut runtime = runtime();
    cleanup(&mut runtime, now);
    let outgoing = runtime.outgoing.get(request_id).ok_or_else(|| {
        DeviceIdentityError::new("connect-outgoing-not-found", "待确认可信连接不存在或已过期")
    })?;
    Ok((
        outgoing.generation,
        outgoing.request.clone(),
        outgoing.host_public_key.clone(),
        outgoing.host_url.clone(),
    ))
}

pub(crate) fn outgoing_is_current(request_id: &str, expected_generation: u64) -> bool {
    let now = Instant::now();
    let mut runtime = runtime();
    cleanup(&mut runtime, now);
    runtime.generation == expected_generation && runtime.outgoing.contains_key(request_id)
}

pub(crate) fn clear_outgoing(request_id: &str) {
    runtime().outgoing.remove(request_id);
}

/// 撤销可信设备时清理该设备相关的未完成连接缓存: 待审批(pending)、已决完成态
/// (completions)与发往该宿主的 outgoing 请求。返回清理条目数。
pub(crate) fn clear_device(device_id: &str) -> usize {
    let mut runtime = runtime();
    let before = runtime.pending.len() + runtime.completions.len() + runtime.outgoing.len();
    runtime.pending.retain(|_, pending| pending.requester.device_id != device_id);
    runtime
        .completions
        .retain(|_, completion| completion.pending.requester.device_id != device_id);
    runtime
        .outgoing
        .retain(|_, outgoing| outgoing.request.host_device_id() != device_id);
    before - (runtime.pending.len() + runtime.completions.len() + runtime.outgoing.len())
}

pub(crate) fn end_for_service_stop() {
    let mut runtime = runtime();
    runtime.generation = runtime.generation.saturating_add(1);
    runtime.pending.clear();
    runtime.completions.clear();
    runtime.outgoing.clear();
    replay_cache()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();
}

fn pending_json_entry(pending: &PendingConnect, now: Instant) -> serde_json::Value {
    serde_json::json!({
        "requestId": pending.request_id,
        "device": pending.requester,
        "fingerprint": super::device_identity::fingerprint_from_public_key_str(&pending.requester.public_key).unwrap_or_default(),
        "level": pending.level.as_str(),
        "createdAtMs": pending.created_at_ms,
        "expiresInSec": pending.expires_at.saturating_duration_since(now).as_secs(),
        "deciding": pending.deciding
    })
}

fn insert_completion_locked(
    runtime: &mut ConnectRuntime,
    pending: PendingConnect,
    decision: ConnectDecision,
    response: Option<ConnectResponse>,
    now: Instant,
) {
    if runtime.completions.len() >= CONNECT_COMPLETION_MAX {
        if let Some(oldest) = runtime
            .completions
            .iter()
            .min_by_key(|(_, completion)| completion.completed_at_ms)
            .map(|(request_id, _)| request_id.clone())
        {
            runtime.completions.remove(&oldest);
        }
    }
    runtime.completions.insert(
        pending.request_id.clone(),
        ConnectCompletion {
            pending,
            decision,
            response,
            completed_at_ms: super::model::unix_ms(),
            expires_at: now + CONNECT_COMPLETION_TTL,
        },
    );
}

fn cleanup(runtime: &mut ConnectRuntime, now: Instant) {
    runtime
        .pending
        .retain(|_, pending| pending.expires_at > now);
    runtime
        .completions
        .retain(|_, completion| completion.expires_at > now);
    runtime
        .outgoing
        .retain(|_, outgoing| outgoing.expires_at > now);
}

fn runtime() -> std::sync::MutexGuard<'static, ConnectRuntime> {
    static RUNTIME: OnceLock<Mutex<ConnectRuntime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| Mutex::new(ConnectRuntime::default()))
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

fn connect_status_not_found() -> DeviceIdentityError {
    DeviceIdentityError::new("connect-status-not-found", "可信连接状态不存在或已过期")
}

fn validate_request_shape(
    request: &ConnectRequest,
    host_device_id: &str,
) -> Result<(), DeviceIdentityError> {
    let now = super::model::unix_ms();
    let requester = &request.requester;
    if !matches!(
        request.schema_version,
        CONNECT_SCHEMA_VERSION | CONNECT_CODE_SCHEMA_VERSION
    ) || request.host_device_id != host_device_id
        || !valid_device_id(&request.host_device_id)
        || !valid_request_id(&request.request_id)
        || !valid_device_id(&requester.device_id)
        || requester.device_id == request.host_device_id
        || !valid_control_code(&requester.control_code)
        || requester.name.is_empty()
        || requester.name.chars().count() > 64
        || requester.name.chars().any(is_unsafe_display_char)
        || requester.platform.is_empty()
        || requester.platform.len() > 32
        || (request.schema_version == CONNECT_CODE_SCHEMA_VERSION
            && (request.authorization.as_deref() != Some("control-code")
                || request
                    .host_control_code
                    .as_deref()
                    .is_none_or(|code| !valid_control_code(code))))
        || (request.schema_version == CONNECT_SCHEMA_VERSION
            && (request.authorization.is_some() || request.host_control_code.is_some()))
        || now.abs_diff(request.issued_at_ms) > CONNECT_REQUEST_TTL.as_millis() as u64
    {
        return Err(DeviceIdentityError::new(
            "connect-request-invalid",
            "可信连接请求格式或有效期无效",
        ));
    }
    let public_key = decode_public_key(&requester.public_key)?;
    if requester.device_id != device_id_from_public_key(&public_key)
        || requester.control_code != control_code_from_public_key(&public_key)
    {
        return Err(DeviceIdentityError::new(
            "connect-request-invalid",
            "发起设备 ID、控制码与公钥不匹配",
        ));
    }
    Ok(())
}

fn validate_response_shape(response: &ConnectResponse) -> Result<(), DeviceIdentityError> {
    let now = super::model::unix_ms();
    let max_age_ms = response.expires_in_sec.saturating_mul(1000);
    if response.schema_version != CONNECT_SCHEMA_VERSION
        || !valid_request_id(&response.request_id)
        || !valid_device_id(&response.host_device_id)
        || !valid_device_id(&response.requester_device_id)
        || !(60..=CONNECT_RESPONSE_TTL_SECS).contains(&response.expires_in_sec)
        || response.issued_at_ms > now.saturating_add(60_000)
        || now.saturating_sub(response.issued_at_ms) > max_age_ms
    {
        return Err(DeviceIdentityError::new(
            "connect-response-invalid",
            "可信连接响应格式或有效期无效",
        ));
    }
    Ok(())
}

fn random_request_id() -> Result<String, DeviceIdentityError> {
    let mut bytes = [0u8; 18];
    secure_random(&mut bytes)?;
    Ok(format!("cx_{}", URL_SAFE_NO_PAD.encode(bytes)))
}

fn valid_request_id(value: &str) -> bool {
    let Some(encoded) = value.strip_prefix("cx_") else {
        return false;
    };
    encoded.len() == 24
        && encoded
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn validate_share_url(value: &str, expected_host_url: &str) -> Result<(), DeviceIdentityError> {
    let expected = reqwest::Url::parse(expected_host_url)
        .map_err(|_| DeviceIdentityError::new("connect-host-invalid", "可信连接局域网地址无效"))?;
    let actual = reqwest::Url::parse(value)
        .map_err(|_| DeviceIdentityError::new("connect-share-url-invalid", "连接分享地址无效"))?;
    if !matches!(expected.scheme(), "http" | "https")
        || expected.host_str().is_none()
        || !expected.username().is_empty()
        || expected.password().is_some()
        || expected.path() != "/"
        || expected.query().is_some()
        || expected.fragment().is_some()
        || actual.scheme() != expected.scheme()
        || actual.host_str() != expected.host_str()
        || actual.port_or_known_default() != expected.port_or_known_default()
        || !actual.host_str().is_some_and(is_direct_lan_ip)
        || !expected.host_str().is_some_and(is_direct_lan_ip)
        || !actual.username().is_empty()
        || actual.password().is_some()
        || actual.path() != "/share"
        || actual.query().is_some()
    {
        return Err(DeviceIdentityError::new(
            "connect-share-url-invalid",
            "连接分享地址与局域网设备不匹配",
        ));
    }
    let ticket = actual
        .fragment()
        .and_then(|fragment| fragment.strip_prefix("t="))
        .unwrap_or_default();
    if !(20..=256).contains(&ticket.len())
        || !ticket
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(DeviceIdentityError::new(
            "connect-share-url-invalid",
            "连接分享票据无效",
        ));
    }
    Ok(())
}

fn is_direct_lan_ip(host: &str) -> bool {
    host.trim_matches(['[', ']']).parse::<std::net::IpAddr>()
        .is_ok_and(super::api::direct_lan_ip)
}

fn remember_request(request_id: &str, now: Instant) -> bool {
    let mut cache = replay_cache()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cache.retain(|_, seen_at| now.duration_since(*seen_at) < CONNECT_REPLAY_TTL);
    if cache.contains_key(request_id) {
        return false;
    }
    if cache.len() >= CONNECT_REPLAY_MAX {
        if let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, seen_at)| **seen_at)
            .map(|(request_id, _)| request_id.clone())
        {
            cache.remove(&oldest);
        }
    }
    cache.insert(request_id.into(), now);
    true
}

fn replay_cache() -> &'static Mutex<HashMap<String, Instant>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::state_lock;
    use crate::share::trust_store::PeerDescriptor;
    use std::sync::atomic::{AtomicU64, Ordering};

    static STORE_SEQ: AtomicU64 = AtomicU64::new(1);

    fn enqueue_current_for_test(
        verified: &VerifiedConnectRequest,
        generation: u64,
    ) -> Result<serde_json::Value, DeviceIdentityError> {
        enqueue_pending(
            verified,
            generation,
            crate::server::ShareAdmission::for_test(),
        )
    }

    fn begin_current_for_test(request_id: &str) -> Result<PendingConnect, DeviceIdentityError> {
        begin_pending_decision(request_id, crate::server::ShareAdmission::for_test())
    }

    fn clear_runtime() {
        end_for_service_stop();
    }

    fn store_with_peer(
        peer: &DeviceIdentity,
        level: TrustLevel,
    ) -> (std::path::PathBuf, TrustedDeviceStore) {
        let path = std::env::temp_dir().join(format!(
            "ccflash-connect-store-{}-{}-{}",
            std::process::id(),
            super::super::model::unix_ms(),
            STORE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let mut store = TrustedDeviceStore::load_path(path.clone()).expect("store");
        store
            .add_or_update(
                PeerDescriptor {
                    device_id: peer.device_id().into(),
                    public_key: peer.public_key().into(),
                    control_code: peer.control_code().into(),
                    name: "Peer".into(),
                    platform: "macos".into(),
                },
                level,
                super::super::model::unix_ms(),
            )
            .expect("trust peer");
        (path, store)
    }

    #[test]
    fn signed_request_is_trusted_once_and_replay_is_rejected() {
        let _state = state_lock();
        clear_runtime();
        let host = DeviceIdentity::from_test_seed(41);
        let peer = DeviceIdentity::from_test_seed(42);
        let (path, store) = store_with_peer(&peer, TrustLevel::View);
        let request = create_request(&peer, host.device_id(), ConnectLevel::View).expect("request");
        let verified = verify_request(&host, request.clone(), &store).expect("verify");
        assert_eq!(verified.requester_device_id, peer.device_id());
        assert_eq!(
            verify_request(&host, request, &store)
                .expect_err("replay")
                .code,
            "connect-request-replayed"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn control_requires_control_trust() {
        let _state = state_lock();
        clear_runtime();
        let host = DeviceIdentity::from_test_seed(43);
        let peer = DeviceIdentity::from_test_seed(44);
        let (path, store) = store_with_peer(&peer, TrustLevel::View);
        let request =
            create_request(&peer, host.device_id(), ConnectLevel::Control).expect("request");
        assert_eq!(
            verify_request(&host, request, &store)
                .expect_err("control denied")
                .code,
            "connect-control-not-trusted"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn connection_code_authorizes_control_without_existing_trust() {
        let _state = state_lock();
        clear_runtime();
        let host = DeviceIdentity::from_test_seed(61);
        let peer = DeviceIdentity::from_test_seed(62);
        let path = std::env::temp_dir().join(format!(
            "ccflash-connect-code-store-{}-{}",
            std::process::id(),
            STORE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let store = TrustedDeviceStore::load_path(path.clone()).expect("store");
        let request = create_code_request(&peer, host.device_id(), host.access_code())
            .expect("code request");
        let verified = verify_request(&host, request, &store).expect("code authorization");
        assert!(verified.code_authorized);
        assert_eq!(verified.level, ConnectLevel::Control);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn connection_code_authorization_rejects_wrong_host_code() {
        let _state = state_lock();
        clear_runtime();
        let host = DeviceIdentity::from_test_seed(63);
        let peer = DeviceIdentity::from_test_seed(64);
        let path = std::env::temp_dir().join(format!(
            "ccflash-connect-code-mismatch-{}-{}",
            std::process::id(),
            STORE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let store = TrustedDeviceStore::load_path(path.clone()).expect("store");
        let wrong_code = if host.control_code() == "999999" {
            "999998"
        } else {
            "999999"
        };
        let request = create_code_request(&peer, host.device_id(), wrong_code).expect("request");
        assert_eq!(
            verify_request(&host, request, &store)
                .expect_err("wrong code")
                .code,
            "connect-code-authorization-invalid"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn public_device_code_cannot_authorize_control() {
        let _state = state_lock();
        let host = DeviceIdentity::from_test_seed(71);
        let peer = DeviceIdentity::from_test_seed(72);
        assert_ne!(host.control_code(), host.access_code());
        let path = std::env::temp_dir().join(format!("ccflash-public-code-{}", STORE_SEQ.fetch_add(1, Ordering::Relaxed)));
        let store = TrustedDeviceStore::load_path(path.clone()).expect("store");
        let request = create_code_request(&peer, host.device_id(), host.control_code()).expect("request");
        assert_eq!(verify_request(&host, request, &store).expect_err("public code must fail").code, "connect-code-authorization-invalid");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn request_rejects_control_code_not_derived_from_public_key() {
        let _state = state_lock();
        clear_runtime();
        let host = DeviceIdentity::from_test_seed(51);
        let peer = DeviceIdentity::from_test_seed(52);
        let (path, store) = store_with_peer(&peer, TrustLevel::View);
        let mut request =
            create_request(&peer, host.device_id(), ConnectLevel::View).expect("request");
        request.requester.control_code = if request.requester.control_code == "123456" {
            "654321".into()
        } else {
            "123456".into()
        };
        assert_eq!(
            verify_request(&host, request, &store)
                .expect_err("control code mismatch")
                .code,
            "connect-request-invalid"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn request_rejects_bidi_device_name_spoofing() {
        let _state = state_lock();
        clear_runtime();
        let host = DeviceIdentity::from_test_seed(53);
        let peer = DeviceIdentity::from_test_seed(54);
        let (path, store) = store_with_peer(&peer, TrustLevel::View);
        let mut request =
            create_request(&peer, host.device_id(), ConnectLevel::View).expect("request");
        request.requester.name = "Mac\u{202e}evil".into();
        assert_eq!(
            verify_request(&host, request, &store)
                .expect_err("bidi name")
                .code,
            "connect-request-invalid"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn signed_response_binds_share_url_and_lan_origin() {
        let _state = state_lock();
        clear_runtime();
        let host = DeviceIdentity::from_test_seed(45);
        let peer = DeviceIdentity::from_test_seed(46);
        let request = create_request(&peer, host.device_id(), ConnectLevel::View).expect("request");
        let verified = VerifiedConnectRequest {
            request_id: request.request_id.clone(),
            host_device_id: host.device_id().into(),
            requester_device_id: peer.device_id().into(),
            requester: PairingDevice {
                device_id: peer.device_id().into(),
                public_key: peer.public_key().into(),
                control_code: peer.control_code().into(),
                name: "Peer".into(),
                platform: "macos".into(),
            },
            level: ConnectLevel::View,
            code_authorized: false,
        };
        let share_url = format!("http://192.168.1.20:1688/share#t={}", "a".repeat(43));
        let response = create_response(&host, &verified, &share_url, "http://192.168.1.20:1688")
            .expect("response");
        assert_eq!(
            verify_response(
                host.public_key(),
                &request,
                response.clone(),
                "http://192.168.1.20:1688"
            )
            .expect("verify response"),
            share_url
        );
        assert!(verify_response(host.public_key(), &request, response.clone(), "http://192.168.1.21:1688").is_err());
        let mut status = serde_json::json!({"response": response.clone()});
        retarget_status_response(&mut status, &host, "http://192.168.1.21:1688").expect("retarget");
        let moved: ConnectResponse = serde_json::from_value(status["response"].clone()).expect("moved response");
        assert_eq!(verify_response(host.public_key(), &request, moved, "http://192.168.1.21:1688")
            .expect("verified new origin"), format!("http://192.168.1.21:1688/share#t={}", "a".repeat(43)));
        assert!(verify_response(host.public_key(), &request, response.clone(), "http://100.64.1.2:1688").is_err());
        assert!(verify_response(host.public_key(), &request, response.clone(), "http://192.168.1.21:1689").is_err());
        let mut tampered = response;
        tampered.share_url = format!("http://192.168.1.20:1688/share#t={}", "b".repeat(43));
        assert_eq!(
            verify_response(
                host.public_key(),
                &request,
                tampered,
                "http://192.168.1.20:1688"
            )
            .expect_err("tampered response")
            .code,
            "identity-signature-verification-failed"
        );
    }

    #[test]
    fn response_remains_valid_for_its_advertised_lifetime() {
        let _state = state_lock();
        let now = super::super::model::unix_ms();
        let response = ConnectResponse {
            schema_version: CONNECT_SCHEMA_VERSION,
            request_id: format!("cx_{}", "a".repeat(24)),
            host_device_id: format!("dev_{}", "b".repeat(27)),
            requester_device_id: format!("dev_{}", "c".repeat(27)),
            share_url: format!("https://192.168.1.20:1688/share#t={}", "d".repeat(43)),
            expires_in_sec: 300,
            issued_at_ms: now.saturating_sub(4 * 60 * 1000),
            host_signature: "signature".into(),
        };
        validate_response_shape(&response).expect("five-minute-old receipt");
    }

    #[test]
    fn pending_connect_stays_pending_while_deciding_and_reports_denial() {
        let _state = state_lock();
        clear_runtime();
        let host = DeviceIdentity::from_test_seed(47);
        let peer = DeviceIdentity::from_test_seed(48);
        let (path, store) = store_with_peer(&peer, TrustLevel::View);
        let request = create_request(&peer, host.device_id(), ConnectLevel::View).expect("request");
        let verified = verify_request(&host, request.clone(), &store).expect("verify");
        enqueue_current_for_test(&verified, runtime_generation()).expect("pending");
        let status_request =
            create_status_request(&peer, host.device_id(), &request.request_id).expect("status");
        let status = verify_status_request(&host, status_request.clone(), &store).expect("verify");
        assert_eq!(
            status_json(&status).expect("pending status")["state"],
            "pending"
        );
        let pending = begin_current_for_test(&request.request_id).expect("begin");
        assert_eq!(
            status_json(&status).expect("deciding status")["state"],
            "pending"
        );
        deny_pending(pending).expect("deny");
        assert_eq!(
            status_json(&status).expect("denied status")["state"],
            "denied"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn newer_request_replaces_old_pending_from_same_device() {
        let _state = state_lock();
        clear_runtime();
        let host = DeviceIdentity::from_test_seed(59);
        let peer = DeviceIdentity::from_test_seed(60);
        let (path, store) = store_with_peer(&peer, TrustLevel::View);
        let first = create_request(&peer, host.device_id(), ConnectLevel::View).expect("first");
        let first = verify_request(&host, first, &store).expect("verify first");
        enqueue_current_for_test(&first, runtime_generation()).expect("first pending");
        let second = create_request(&peer, host.device_id(), ConnectLevel::View).expect("second");
        let second = verify_request(&host, second, &store).expect("verify second");
        enqueue_current_for_test(&second, runtime_generation()).expect("replacement pending");
        let pending = pending_json();
        let pending = pending["pending"].as_array().expect("pending list");
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0]["requestId"], second.request_id);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn restoring_failed_decision_clears_deciding_flag() {
        let _state = state_lock();
        clear_runtime();
        let host = DeviceIdentity::from_test_seed(49);
        let peer = DeviceIdentity::from_test_seed(50);
        let (path, store) = store_with_peer(&peer, TrustLevel::View);
        let request = create_request(&peer, host.device_id(), ConnectLevel::View).expect("request");
        let verified = verify_request(&host, request.clone(), &store).expect("verify");
        enqueue_current_for_test(&verified, runtime_generation()).expect("pending");
        let pending = begin_current_for_test(&request.request_id).expect("begin");
        restore_pending(pending);
        let pending = begin_current_for_test(&request.request_id).expect("retry begin");
        deny_pending(pending).expect("deny");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn revoking_device_clears_only_that_devices_pending_completed_and_outgoing() {
        let _state = state_lock();
        clear_runtime();
        let host = DeviceIdentity::from_test_seed(85);
        let peer = DeviceIdentity::from_test_seed(86);
        let other = DeviceIdentity::from_test_seed(87);
        let (path, mut store) = store_with_peer(&peer, TrustLevel::Control);
        store
            .add_or_update(
                PeerDescriptor {
                    device_id: other.device_id().into(),
                    public_key: other.public_key().into(),
                    control_code: other.control_code().into(),
                    name: "Other".into(),
                    platform: "macos".into(),
                },
                TrustLevel::View,
                super::super::model::unix_ms(),
            )
            .expect("trust other");
        let generation = runtime_generation();

        // 1) 已决完成态(来自 peer 的入站连接)
        let completed_request =
            create_request(&peer, host.device_id(), ConnectLevel::Control).expect("completed");
        let completed_verified =
            verify_request(&host, completed_request.clone(), &store).expect("verify completed");
        enqueue_current_for_test(&completed_verified, generation).expect("pending completed");
        let pending = begin_current_for_test(&completed_request.request_id).expect("begin");
        deny_pending(pending).expect("deny");
        let status_request =
            create_status_request(&peer, host.device_id(), &completed_request.request_id)
                .expect("status");
        let status = verify_status_request(&host, status_request, &store).expect("verify status");

        // 2) peer 的待批准连接
        let pending_request =
            create_request(&peer, host.device_id(), ConnectLevel::View).expect("pending request");
        let pending_verified =
            verify_request(&host, pending_request.clone(), &store).expect("verify pending");
        enqueue_current_for_test(&pending_verified, generation).expect("pending");

        // 3) 本机发往 peer 的 outgoing(撤销 peer 后必须清掉)
        let outgoing_peer =
            create_request(&host, peer.device_id(), ConnectLevel::View).expect("outgoing peer");
        let outgoing_peer_id = outgoing_peer.request_id.clone();
        register_outgoing(
            outgoing_peer,
            peer.public_key(),
            "http://192.168.1.21:1688",
            generation,
        )
        .expect("register peer outgoing");

        // 4) 另一台设备的待批准与 outgoing 不应被误清
        let other_request =
            create_request(&other, host.device_id(), ConnectLevel::View).expect("other");
        let other_verified = verify_request(&host, other_request, &store).expect("verify other");
        enqueue_current_for_test(&other_verified, generation).expect("other pending");
        let outgoing_other =
            create_request(&host, other.device_id(), ConnectLevel::View).expect("outgoing other");
        let outgoing_other_id = outgoing_other.request_id.clone();
        register_outgoing(
            outgoing_other,
            other.public_key(),
            "http://192.168.1.22:1688",
            generation,
        )
        .expect("register other outgoing");

        assert_eq!(clear_device(peer.device_id()), 3);
        assert_eq!(
            status_json(&status).expect_err("cleared completion").code,
            "connect-status-not-found"
        );
        assert_eq!(
            outgoing_context(&outgoing_peer_id)
                .expect_err("cleared outgoing")
                .code,
            "connect-outgoing-not-found"
        );
        let pending = pending_json();
        let pending = pending["pending"].as_array().expect("pending list");
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0]["device"]["deviceId"], other.device_id());
        assert_eq!(pending[0]["requestId"], other_verified.request_id);
        assert!(outgoing_context(&outgoing_other_id).is_ok());
        assert_eq!(clear_device(peer.device_id()), 0);
        clear_runtime();
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn service_stop_clears_pending_completed_and_outgoing_state() {
        let _state = state_lock();
        clear_runtime();
        let host = DeviceIdentity::from_test_seed(55);
        let peer = DeviceIdentity::from_test_seed(56);
        let (path, store) = store_with_peer(&peer, TrustLevel::View);
        let request = create_request(&peer, host.device_id(), ConnectLevel::View).expect("request");
        let verified = verify_request(&host, request.clone(), &store).expect("verify");
        enqueue_current_for_test(&verified, runtime_generation()).expect("pending");
        let pending = begin_current_for_test(&request.request_id).expect("begin");
        deny_pending(pending).expect("deny");
        let status_request =
            create_status_request(&peer, host.device_id(), &request.request_id).expect("status");
        let status = verify_status_request(&host, status_request, &store).expect("verify status");
        let generation = runtime_generation();
        register_outgoing(request, host.public_key(), "http://192.168.1.20:1688", generation).expect("outgoing");
        assert!(outgoing_is_current(&verified.request_id, generation));
        end_for_service_stop();
        assert!(!outgoing_is_current(&verified.request_id, generation));
        assert!(pending_json()["pending"]
            .as_array()
            .is_some_and(Vec::is_empty));
        assert_eq!(
            status_json(&status).expect_err("cleared completion").code,
            "connect-status-not-found"
        );
        assert_eq!(
            outgoing_context(&verified.request_id)
                .expect_err("cleared outgoing")
                .code,
            "connect-outgoing-not-found"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn service_stop_rejects_late_enqueue_and_completion() {
        let _state = state_lock();
        clear_runtime();
        let host = DeviceIdentity::from_test_seed(57);
        let peer = DeviceIdentity::from_test_seed(58);
        let (path, store) = store_with_peer(&peer, TrustLevel::View);
        let request = create_request(&peer, host.device_id(), ConnectLevel::View).expect("request");
        let verified = verify_request(&host, request, &store).expect("verify");
        let generation = runtime_generation();
        end_for_service_stop();
        assert_eq!(
            enqueue_current_for_test(&verified, generation)
                .expect_err("late enqueue")
                .code,
            "connect-runtime-stopped"
        );
        let outbound =
            create_request(&peer, host.device_id(), ConnectLevel::View).expect("outbound");
        assert_eq!(
            register_outgoing(outbound, host.public_key(), "http://192.168.1.20:1688", generation)
                .expect_err("late outgoing")
                .code,
            "connect-runtime-stopped"
        );
        let request =
            create_request(&peer, host.device_id(), ConnectLevel::View).expect("second request");
        let verified = verify_request(&host, request, &store).expect("second verify");
        enqueue_current_for_test(&verified, runtime_generation()).expect("pending");
        let pending = begin_current_for_test(&verified.request_id).expect("begin");
        end_for_service_stop();
        assert_eq!(
            complete_pending(
                pending,
                ConnectResponse {
                    schema_version: CONNECT_SCHEMA_VERSION,
                    request_id: verified.request_id,
                    host_device_id: host.device_id().into(),
                    requester_device_id: peer.device_id().into(),
                    share_url: format!("https://192.168.1.20:1688/share#t={}", "e".repeat(43)),
                    expires_in_sec: CONNECT_RESPONSE_TTL_SECS,
                    issued_at_ms: super::super::model::unix_ms(),
                    host_signature: "signature".into(),
                }
            )
            .expect_err("late completion")
            .code,
            "connect-runtime-stopped"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn session_request_is_bound_to_action_and_separate_from_status_domain() {
        let _state = state_lock();
        clear_runtime();
        let host = DeviceIdentity::from_test_seed(71);
        let peer = DeviceIdentity::from_test_seed(72);
        let (path, store) = store_with_peer(&peer, TrustLevel::Control);
        let request_id = random_request_id().expect("request id");
        let status = create_session_request(&peer, host.device_id(), &request_id, ConnectSessionAction::Status)
            .expect("status");
        let verified =
            verify_session_request(&host, status.clone(), &store).expect("verify");
        assert_eq!(verified.action, ConnectSessionAction::Status);
        assert_eq!(verified.requester_device_id, peer.device_id());
        let end = create_session_request(&peer, host.device_id(), &request_id, ConnectSessionAction::End)
            .expect("end");
        assert_eq!(
            verify_session_request(&host, end.clone(), &store)
                .expect("verify end")
                .action,
            ConnectSessionAction::End
        );
        // 篡改 action 但沿用 status 签名 → 签名覆盖 action, 必拒
        let mut tampered = end.clone();
        tampered.issued_at_ms = status.issued_at_ms;
        tampered.signature = status.signature.clone();
        assert_eq!(
            verify_session_request(&host, tampered, &store)
                .expect_err("tampered action")
                .code,
            "identity-signature-verification-failed"
        );
        // 状态请求签名域不同: 原样冒充会话请求必拒(两个端点不可互换)
        let status_request =
            create_status_request(&peer, host.device_id(), &request_id).expect("status request");
        let forged = serde_json::from_value::<ConnectSessionRequest>(
            serde_json::to_value(&status_request).expect("json"),
        )
        .expect("same shape");
        assert_eq!(
            verify_session_request(&host, forged, &store)
                .expect_err("domain separation")
                .code,
            "identity-signature-verification-failed"
        );
        // 未受信设备不可查询/结束别人的会话
        let stranger = DeviceIdentity::from_test_seed(73);
        assert_eq!(
            verify_session_request(&host, create_session_request(&stranger, host.device_id(), &request_id, ConnectSessionAction::End).expect("end"), &store)
                .expect_err("stranger")
                .code,
            "connect-trust-denied"
        );
        let _ = std::fs::remove_file(path);
    }
}
