#![allow(dead_code)] // Linux 目标: 消费端在其他平台门控内, 允许跨平台死代码(2026-12-21 CI)
use super::{
    device_identity::{
        control_code_from_public_key, device_id_from_public_key, generate_control_code,
        is_unsafe_display_char, secure_random, valid_control_code, valid_device_id, verify_fields,
        DeviceIdentity, DeviceIdentityError,
    },
    trust_store::{trust_store_lock, PeerDescriptor, TrustLevel, TrustedDeviceStore},
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};

const PAIRING_SCHEMA_VERSION: u8 = 1;
const PAIRING_OFFER_TTL: Duration = Duration::from_secs(5 * 60);
const PAIRING_PENDING_TTL: Duration = Duration::from_secs(2 * 60);
const PAIRING_OFFERS_MAX: usize = 16;
const PAIRING_ATTEMPTS_MAX: u8 = 8;
const PAIRING_COMPLETIONS_MAX: usize = 128;
const PAIRING_OUTGOING_MAX: usize = 32;
const PAIRING_COMPLETION_TTL: Duration = Duration::from_secs(10 * 60);
const PAIRING_SIGNATURE_DOMAIN: &[u8] = b"CCFLASH-PAIR-CLAIM-V1\0";
const PAIRING_APPROVAL_SIGNATURE_DOMAIN: &[u8] = b"CCFLASH-PAIR-APPROVAL-V1\0";
const PAIR_INVITE_SIGNATURE_DOMAIN: &[u8] = b"CCFLASH-PAIR-INVITE-V1\0";
const PAIR_INVITE_SCHEMA_VERSION: u8 = 1;
const PAIR_INVITE_PREFIX: &str = "ccflash-pair-v1.";
const PAIR_INVITE_MAX_CHARS: usize = 8 * 1024;

#[derive(Clone, Debug)]
struct PairingOffer {
    challenge: String,
    code: String,
    expires_at: Instant,
    attempts: u8,
    origin: PairingOrigin,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PairingOrigin {
    Local,
    Remote,
}

#[derive(Clone, Debug)]
struct PendingPairing {
    pairing_id: String,
    peer: PeerDescriptor,
    verified_at: Instant,
    expires_at: Instant,
    status_digest: [u8; 32],
}

#[derive(Default)]
struct PairingRuntime {
    offers: HashMap<String, PairingOffer>,
    pending: HashMap<String, PendingPairing>,
    completions: HashMap<String, CompletedPairing>,
    outgoing: HashMap<String, OutgoingPairing>,
}

#[derive(Clone, Debug)]
struct CompletedPairing {
    pairing_id: String,
    peer: PeerDescriptor,
    status_digest: [u8; 32],
    state: PairDecision,
    trust_level: Option<String>,
    approval_proof: Option<String>,
    host_device_id: Option<String>,
    host_public_key: Option<String>,
    completed_at: Instant,
    completed_at_ms: u64,
    expires_at: Instant,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PairDecision {
    Approved,
    Denied,
}

#[derive(Clone, Debug)]
struct OutgoingPairing {
    pairing_id: String,
    host_url: String,
    host_device_id: String,
    host_public_key: String,
    host_control_code: String,
    host_name: String,
    host_platform: String,
    peer_device_id: String,
    peer_public_key: String,
    status_token: String,
    expires_at: Instant,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PairingDevice {
    pub(crate) device_id: String,
    pub(crate) public_key: String,
    pub(crate) control_code: String,
    pub(crate) name: String,
    pub(crate) platform: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PairingClaim {
    pub(crate) schema_version: u8,
    pub(crate) host_device_id: String,
    pub(crate) pairing_id: String,
    pub(crate) challenge: String,
    pub(crate) device: PairingDevice,
    pub(crate) signature: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PairingInvite {
    pub(crate) schema_version: u8,
    pub(crate) host_url: String,
    pub(crate) host_device_id: String,
    pub(crate) host_public_key: String,
    pub(crate) host_control_code: String,
    pub(crate) host_name: String,
    pub(crate) host_platform: String,
    pub(crate) pairing_id: String,
    pub(crate) challenge: String,
    pub(crate) code: String,
    pub(crate) expires_at_ms: u64,
    pub(crate) host_signature: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PairStatusRequest {
    pub(crate) schema_version: u8,
    pub(crate) host_device_id: String,
    pub(crate) pairing_id: String,
    pub(crate) device_id: String,
    pub(crate) status_token: String,
}

pub(crate) fn create_offer(
    identity: &DeviceIdentity,
) -> Result<serde_json::Value, DeviceIdentityError> {
    create_offer_at(identity, Instant::now(), PairingOrigin::Local)
}

pub(crate) fn create_remote_offer(
    identity: &DeviceIdentity,
) -> Result<serde_json::Value, DeviceIdentityError> {
    create_offer_at(identity, Instant::now(), PairingOrigin::Remote)
}

pub(crate) fn encode_invite(
    identity: &DeviceIdentity,
    offer: &serde_json::Value,
    host_url: &str,
) -> Result<String, DeviceIdentityError> {
    let mut invite = PairingInvite {
        schema_version: PAIR_INVITE_SCHEMA_VERSION,
        host_url: normalize_host_url(host_url)?,
        host_device_id: value_string(offer, "hostDeviceId")?,
        host_public_key: value_string(offer, "hostPublicKey")?,
        host_control_code: value_string(offer, "hostControlCode")?,
        host_name: value_string(offer, "hostName")?,
        host_platform: value_string(offer, "hostPlatform")?,
        pairing_id: value_string(offer, "pairingId")?,
        challenge: value_string(offer, "challenge")?,
        code: value_string(offer, "code")?,
        expires_at_ms: offer
            .get("expiresAtMs")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| DeviceIdentityError::new("pair-invite-invalid", "配对邀请缺少有效期"))?,
        host_signature: String::new(),
    };
    validate_invite_unsigned(&invite, unix_epoch_ms())?;
    let schema = invite.schema_version.to_string();
    let expires = invite.expires_at_ms.to_string();
    invite.host_signature = identity.sign_fields(
        PAIR_INVITE_SIGNATURE_DOMAIN,
        &[
            schema.as_bytes(),
            invite.host_url.as_bytes(),
            invite.host_device_id.as_bytes(),
            invite.host_public_key.as_bytes(),
            invite.host_control_code.as_bytes(),
            invite.host_name.as_bytes(),
            invite.host_platform.as_bytes(),
            invite.pairing_id.as_bytes(),
            invite.challenge.as_bytes(),
            invite.code.as_bytes(),
            expires.as_bytes(),
        ],
    );
    let bytes = serde_json::to_vec(&invite).map_err(|error| {
        DeviceIdentityError::new(
            "pair-invite-encode-failed",
            format!("无法编码配对邀请: {error}"),
        )
    })?;
    Ok(format!(
        "{PAIR_INVITE_PREFIX}{}",
        URL_SAFE_NO_PAD.encode(bytes)
    ))
}

pub(crate) fn decode_invite(token: &str) -> Result<PairingInvite, DeviceIdentityError> {
    let token = token.trim();
    if token.len() > PAIR_INVITE_MAX_CHARS {
        return Err(DeviceIdentityError::new(
            "pair-invite-invalid",
            "配对邀请超过长度上限",
        ));
    }
    let encoded = token
        .strip_prefix(PAIR_INVITE_PREFIX)
        .ok_or_else(|| DeviceIdentityError::new("pair-invite-invalid", "配对邀请前缀无效"))?;
    let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| {
        DeviceIdentityError::new("pair-invite-invalid", "配对邀请不是合法 Base64URL")
    })?;
    if bytes.len() > 4096 {
        return Err(DeviceIdentityError::new(
            "pair-invite-invalid",
            "配对邀请内容超过长度上限",
        ));
    }
    let invite = serde_json::from_slice::<PairingInvite>(&bytes)
        .map_err(|_| DeviceIdentityError::new("pair-invite-invalid", "配对邀请格式无效"))?;
    validate_invite(&invite, unix_epoch_ms())?;
    Ok(invite)
}

pub(crate) fn claim_for_invite(
    identity: &DeviceIdentity,
    invite: &PairingInvite,
) -> Result<PairingClaim, DeviceIdentityError> {
    validate_invite(invite, unix_epoch_ms())?;
    if identity.device_id() == invite.host_device_id {
        return Err(DeviceIdentityError::new(
            "pairing-self-device",
            "不能加入当前设备自己创建的配对邀请",
        ));
    }
    let mut claim = PairingClaim {
        schema_version: PAIRING_SCHEMA_VERSION,
        host_device_id: invite.host_device_id.clone(),
        pairing_id: invite.pairing_id.clone(),
        challenge: invite.challenge.clone(),
        device: PairingDevice {
            device_id: identity.device_id().into(),
            public_key: identity.public_key().into(),
            control_code: identity.control_code().into(),
            name: local_device_name(),
            platform: local_platform().into(),
        },
        signature: String::new(),
    };
    let fields = claim_signature_fields(&claim);
    claim.signature = identity.sign_fields(PAIRING_SIGNATURE_DOMAIN, &fields);
    Ok(claim)
}

fn create_offer_at(
    identity: &DeviceIdentity,
    now: Instant,
    origin: PairingOrigin,
) -> Result<serde_json::Value, DeviceIdentityError> {
    let mut runtime = pairing_runtime();
    cleanup(&mut runtime, now);
    if origin == PairingOrigin::Remote {
        runtime
            .offers
            .retain(|_, offer| offer.origin != PairingOrigin::Remote);
    }
    if runtime.offers.len() >= PAIRING_OFFERS_MAX {
        return Err(DeviceIdentityError::new(
            "pairing-capacity",
            "待配对会话已达到上限，请先取消旧配对",
        ));
    }
    let mut pairing_id_bytes = [0u8; 18];
    secure_random(&mut pairing_id_bytes)?;
    let pairing_id = format!("pa_{}", URL_SAFE_NO_PAD.encode(pairing_id_bytes));
    let mut challenge = [0u8; 32];
    secure_random(&mut challenge)?;
    let challenge = URL_SAFE_NO_PAD.encode(challenge);
    let code = unused_pairing_code(&runtime)
        .ok_or_else(|| DeviceIdentityError::new("pairing-capacity", "无法分配未占用的配对码"))?;
    let expires_at = now + PAIRING_OFFER_TTL;
    runtime.offers.insert(
        pairing_id.clone(),
        PairingOffer {
            challenge: challenge.clone(),
            code: code.clone(),
            expires_at,
            attempts: 0,
            origin,
        },
    );
    Ok(serde_json::json!({
        "available": true,
        "schemaVersion": PAIRING_SCHEMA_VERSION,
        "pairingId": pairing_id,
        "code": code,
        "challenge": challenge,
        "expiresInSec": PAIRING_OFFER_TTL.as_secs(),
        "expiresAtMs": unix_epoch_ms() + PAIRING_OFFER_TTL.as_millis() as u64,
        "hostDeviceId": identity.device_id(),
        "hostPublicKey": identity.public_key(),
        "hostControlCode": identity.control_code(),
        "hostName": local_device_name(),
        "hostPlatform": local_platform(),
    }))
}

pub(crate) fn verify_claim(
    identity: &DeviceIdentity,
    claim: PairingClaim,
) -> Result<serde_json::Value, DeviceIdentityError> {
    verify_claim_at(identity, claim, Instant::now())
}

fn verify_claim_at(
    identity: &DeviceIdentity,
    claim: PairingClaim,
    now: Instant,
) -> Result<serde_json::Value, DeviceIdentityError> {
    validate_claim_shape(&claim)?;
    let peer = normalized_claim_peer(&claim.device)?;
    if claim.host_device_id != identity.device_id() {
        return Err(DeviceIdentityError::new(
            "pairing-host-mismatch",
            "配对请求目标宿主与当前设备不匹配",
        ));
    }
    if peer.device_id == identity.device_id() {
        return Err(DeviceIdentityError::new(
            "pairing-self-device",
            "不能将当前设备与自身配对",
        ));
    }
    let mut runtime = pairing_runtime();
    let Some(offer) = runtime.offers.get_mut(&claim.pairing_id) else {
        return Err(DeviceIdentityError::new(
            "pairing-not-found",
            "配对会话不存在或已使用",
        ));
    };
    if offer.expires_at <= now {
        runtime.offers.remove(&claim.pairing_id);
        return Err(DeviceIdentityError::new(
            "pairing-expired",
            "配对会话已过期，请重新生成",
        ));
    }
    offer.attempts = offer.attempts.saturating_add(1);
    if offer.attempts > PAIRING_ATTEMPTS_MAX {
        runtime.offers.remove(&claim.pairing_id);
        return Err(DeviceIdentityError::new(
            "pairing-attempts-exceeded",
            "配对尝试次数过多，请重新生成",
        ));
    }
    if offer.challenge != claim.challenge {
        return Err(DeviceIdentityError::new(
            "pairing-challenge-mismatch",
            "配对挑战不匹配",
        ));
    }
    let fields = claim_signature_fields(&claim);
    verify_fields(
        &claim.device.public_key,
        PAIRING_SIGNATURE_DOMAIN,
        &fields,
        &claim.signature,
    )?;
    let Some(offer) = runtime.offers.remove(&claim.pairing_id) else {
        return Err(DeviceIdentityError::new(
            "pairing-not-found",
            "配对会话在验证期间失效",
        ));
    };
    let expires_at = now + PAIRING_PENDING_TTL;
    let mut status_token_bytes = [0u8; 32];
    secure_random(&mut status_token_bytes)?;
    let status_token = URL_SAFE_NO_PAD.encode(status_token_bytes);
    let status_digest = pair_status_digest(&claim.pairing_id, &peer.device_id, &status_token);
    runtime.pending.insert(
        claim.pairing_id.clone(),
        PendingPairing {
            pairing_id: claim.pairing_id.clone(),
            peer: peer.clone(),
            verified_at: now,
            expires_at,
            status_digest,
        },
    );
    Ok(serde_json::json!({
        "available": true,
        "pairingId": claim.pairing_id,
        "code": offer.code,
        "device": peer_json(&peer),
        "verifiedAtMs": unix_epoch_ms(),
        "expiresInSec": PAIRING_PENDING_TTL.as_secs(),
        "expiresAtMs": unix_epoch_ms() + PAIRING_PENDING_TTL.as_millis() as u64,
        "statusToken": status_token,
    }))
}

pub(crate) fn approve(
    identity: &DeviceIdentity,
    pairing_id: &str,
    level: TrustLevel,
) -> Result<serde_json::Value, DeviceIdentityError> {
    approve_at(identity, pairing_id, level, Instant::now(), unix_epoch_ms())
}

fn approve_at(
    identity: &DeviceIdentity,
    pairing_id: &str,
    level: TrustLevel,
    now: Instant,
    now_ms: u64,
) -> Result<serde_json::Value, DeviceIdentityError> {
    if !valid_pairing_id(pairing_id) {
        return Err(DeviceIdentityError::new(
            "pairing-id-invalid",
            "配对会话 ID 格式无效",
        ));
    }
    let pending = {
        let mut runtime = pairing_runtime();
        cleanup(&mut runtime, now);
        let pending = runtime.pending.remove(pairing_id).ok_or_else(|| {
            DeviceIdentityError::new("pairing-pending-not-found", "待批准的配对请求不存在")
        })?;
        if pending.expires_at <= now {
            return Err(DeviceIdentityError::new(
                "pairing-pending-expired",
                "待批准的配对请求已过期",
            ));
        }
        pending
    };
    let _trust_guard = trust_store_lock();
    let mut store = match TrustedDeviceStore::load_default() {
        Ok(store) => store,
        Err(error) => {
            restore_pending(pending.clone());
            return Err(error);
        }
    };
    if let Err(error) = store.add_or_update(pending.peer.clone(), level, now_ms) {
        restore_pending(pending);
        return Err(error);
    }
    let approval = approval_result(identity, pairing_id, &pending.peer, level, &store);
    let mut runtime = pairing_runtime();
    insert_completion(
        &mut runtime,
        CompletedPairing {
            pairing_id: pairing_id.to_string(),
            peer: pending.peer,
            status_digest: pending.status_digest,
            state: PairDecision::Approved,
            trust_level: Some(
                match level {
                    TrustLevel::View => "view",
                    TrustLevel::Control => "control",
                }
                .into(),
            ),
            approval_proof: approval
                .get("hostApprovalProof")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned),
            host_device_id: Some(identity.device_id().into()),
            host_public_key: Some(identity.public_key().into()),
            completed_at: now,
            completed_at_ms: unix_epoch_ms(),
            expires_at: now + PAIRING_COMPLETION_TTL,
        },
    );
    Ok(approval)
}

fn approval_result(
    identity: &DeviceIdentity,
    pairing_id: &str,
    peer: &PeerDescriptor,
    level: TrustLevel,
    store: &TrustedDeviceStore,
) -> serde_json::Value {
    let level_name = match level {
        TrustLevel::View => "view",
        TrustLevel::Control => "control",
    };
    let proof = identity.sign_fields(
        PAIRING_APPROVAL_SIGNATURE_DOMAIN,
        &[
            pairing_id.as_bytes(),
            peer.device_id.as_bytes(),
            peer.public_key.as_bytes(),
            level_name.as_bytes(),
        ],
    );
    serde_json::json!({
        "available": true,
        "pairingId": pairing_id,
        "trustLevel": level_name,
        "hostDeviceId": identity.device_id(),
        "hostPublicKey": identity.public_key(),
        "hostApprovalProof": proof,
        "trust": store.list_json(false),
    })
}

/// 撤销可信设备时清理该设备相关的配对缓存: 待批准(pending)、待确认(outgoing)
/// 与完成态(completions)。返回清理条目数。
pub(crate) fn clear_device(device_id: &str) -> usize {
    let mut runtime = pairing_runtime();
    let before = runtime.pending.len() + runtime.outgoing.len() + runtime.completions.len();
    runtime
        .pending
        .retain(|_, pending| pending.peer.device_id != device_id);
    runtime.outgoing.retain(|_, outgoing| {
        outgoing.host_device_id != device_id && outgoing.peer_device_id != device_id
    });
    runtime.completions.retain(|_, completion| {
        completion.peer.device_id != device_id
            && completion.host_device_id.as_deref() != Some(device_id)
    });
    before - (runtime.pending.len() + runtime.outgoing.len() + runtime.completions.len())
}

pub(crate) fn cancel(pairing_id: &str) -> Result<bool, DeviceIdentityError> {
    if !valid_pairing_id(pairing_id) {
        return Err(DeviceIdentityError::new(
            "pairing-id-invalid",
            "配对会话 ID 格式无效",
        ));
    }
    let now = Instant::now();
    let mut runtime = pairing_runtime();
    let removed_offer = runtime.offers.remove(pairing_id).is_some();
    let removed_pending = runtime.pending.remove(pairing_id);
    if let Some(pending) = removed_pending.as_ref() {
        insert_completion(
            &mut runtime,
            CompletedPairing {
                pairing_id: pairing_id.to_string(),
                peer: pending.peer.clone(),
                status_digest: pending.status_digest,
                state: PairDecision::Denied,
                trust_level: None,
                approval_proof: None,
                host_device_id: None,
                host_public_key: None,
                completed_at: now,
                completed_at_ms: unix_epoch_ms(),
                expires_at: now + PAIRING_COMPLETION_TTL,
            },
        );
    }
    let removed_outgoing = runtime.outgoing.remove(pairing_id).is_some();
    Ok(removed_offer || removed_pending.is_some() || removed_outgoing)
}

pub(crate) fn pending_json() -> serde_json::Value {
    let now = Instant::now();
    let mut runtime = pairing_runtime();
    cleanup(&mut runtime, now);
    let mut pending = runtime
        .pending
        .values()
        .map(|entry| {
            serde_json::json!({
                "pairingId": entry.pairing_id,
                "device": peer_json(&entry.peer),
                "fingerprint": super::device_identity::fingerprint_from_public_key_str(&entry.peer.public_key).unwrap_or_default(),
                "verifiedAtMs": unix_epoch_ms()
                    .saturating_sub(now.saturating_duration_since(entry.verified_at).as_millis() as u64),
                "expiresInSec": entry.expires_at.saturating_duration_since(now).as_secs(),
            })
        })
        .collect::<Vec<_>>();
    pending.sort_by(|left, right| {
        right
            .get("verifiedAtMs")
            .and_then(serde_json::Value::as_u64)
            .cmp(&left.get("verifiedAtMs").and_then(serde_json::Value::as_u64))
    });
    serde_json::json!({
        "available": true,
        "pending": pending,
    })
}

pub(crate) fn pair_status(
    request: PairStatusRequest,
) -> Result<serde_json::Value, DeviceIdentityError> {
    if request.schema_version != PAIRING_SCHEMA_VERSION
        || !valid_device_id(&request.host_device_id)
        || !valid_pairing_id(&request.pairing_id)
        || !valid_device_id(&request.device_id)
        || decode_status_token(&request.status_token).is_none()
    {
        return Err(DeviceIdentityError::new(
            "pair-status-invalid",
            "配对状态请求无效",
        ));
    }
    let digest = pair_status_digest(
        &request.pairing_id,
        &request.device_id,
        &request.status_token,
    );
    let now = Instant::now();
    let mut runtime = pairing_runtime();
    cleanup(&mut runtime, now);
    if let Some(pending) = runtime.pending.get(&request.pairing_id) {
        if pending.peer.device_id != request.device_id
            || !constant_time_digest_eq(&pending.status_digest, &digest)
        {
            return Err(pair_status_not_found());
        }
        return Ok(serde_json::json!({
            "available": true,
            "schemaVersion": PAIRING_SCHEMA_VERSION,
            "hostDeviceId": request.host_device_id,
            "pairingId": request.pairing_id,
            "deviceId": request.device_id,
            "state": "pending",
            "expiresInSec": pending.expires_at.saturating_duration_since(now).as_secs(),
        }));
    }
    let Some(completion) = runtime.completions.get(&request.pairing_id) else {
        return Err(pair_status_not_found());
    };
    if completion.peer.device_id != request.device_id
        || !constant_time_digest_eq(&completion.status_digest, &digest)
    {
        return Err(pair_status_not_found());
    }
    let mut response = serde_json::json!({
        "available": true,
        "schemaVersion": PAIRING_SCHEMA_VERSION,
        "hostDeviceId": request.host_device_id,
        "pairingId": request.pairing_id,
        "deviceId": request.device_id,
        "state": match completion.state {
            PairDecision::Approved => "approved",
            PairDecision::Denied => "denied",
        },
        "completedAtMs": completion.completed_at_ms,
        "expiresInSec": completion.expires_at.saturating_duration_since(now).as_secs(),
    });
    if completion.state == PairDecision::Approved {
        if let Some(object) = response.as_object_mut() {
            object.insert("trustLevel".into(), completion.trust_level.clone().into());
            object.insert(
                "hostDeviceId".into(),
                completion.host_device_id.clone().into(),
            );
            object.insert(
                "hostPublicKey".into(),
                completion.host_public_key.clone().into(),
            );
            object.insert(
                "hostApprovalProof".into(),
                completion.approval_proof.clone().into(),
            );
        }
    }
    Ok(response)
}

pub(crate) fn register_outgoing(
    invite: &PairingInvite,
    peer_device_id: &str,
    peer_public_key: &str,
    status_token: &str,
) -> Result<serde_json::Value, DeviceIdentityError> {
    validate_invite(invite, unix_epoch_ms())?;
    if !valid_device_id(peer_device_id)
        || decode_status_token(status_token).is_none()
        || super::device_identity::decode_public_key(peer_public_key).is_err()
    {
        return Err(DeviceIdentityError::new(
            "pair-outgoing-invalid",
            "配对状态上下文无效",
        ));
    }
    let now = Instant::now();
    let mut runtime = pairing_runtime();
    cleanup(&mut runtime, now);
    if !runtime.outgoing.contains_key(&invite.pairing_id)
        && runtime.outgoing.len() >= PAIRING_OUTGOING_MAX
    {
        return Err(DeviceIdentityError::new(
            "pair-outgoing-capacity",
            "待确认配对数量已达到上限",
        ));
    }
    runtime.outgoing.insert(
        invite.pairing_id.clone(),
        OutgoingPairing {
            pairing_id: invite.pairing_id.clone(),
            host_url: invite.host_url.clone(),
            host_device_id: invite.host_device_id.clone(),
            host_public_key: invite.host_public_key.clone(),
            host_control_code: invite.host_control_code.clone(),
            host_name: invite.host_name.clone(),
            host_platform: invite.host_platform.clone(),
            peer_device_id: peer_device_id.into(),
            peer_public_key: peer_public_key.into(),
            status_token: status_token.into(),
            expires_at: now + PAIRING_COMPLETION_TTL,
        },
    );
    Ok(serde_json::json!({
        "pairingId": invite.pairing_id,
        "hostUrl": invite.host_url,
        "expiresInSec": PAIRING_COMPLETION_TTL.as_secs(),
    }))
}

pub(crate) fn outgoing_status_request(
    pairing_id: &str,
) -> Result<(String, PairStatusRequest), DeviceIdentityError> {
    if !valid_pairing_id(pairing_id) {
        return Err(DeviceIdentityError::new(
            "pairing-id-invalid",
            "配对会话 ID 格式无效",
        ));
    }
    let now = Instant::now();
    let mut runtime = pairing_runtime();
    cleanup(&mut runtime, now);
    let outgoing = runtime
        .outgoing
        .get(pairing_id)
        .ok_or_else(|| DeviceIdentityError::new("pair-outgoing-not-found", "待确认配对已失效"))?;
    Ok((
        outgoing.host_url.clone(),
        PairStatusRequest {
            schema_version: PAIRING_SCHEMA_VERSION,
            host_device_id: outgoing.host_device_id.clone(),
            pairing_id: outgoing.pairing_id.clone(),
            device_id: outgoing.peer_device_id.clone(),
            status_token: outgoing.status_token.clone(),
        },
    ))
}

pub(crate) fn resolve_outgoing_status(
    pairing_id: &str,
    response: &serde_json::Value,
) -> Result<serde_json::Value, DeviceIdentityError> {
    resolve_outgoing_status_at(pairing_id, response, None)
}

fn resolve_outgoing_status_at(
    pairing_id: &str,
    response: &serde_json::Value,
    trust_path: Option<std::path::PathBuf>,
) -> Result<serde_json::Value, DeviceIdentityError> {
    if !valid_pairing_id(pairing_id) {
        return Err(DeviceIdentityError::new(
            "pairing-id-invalid",
            "配对会话 ID 格式无效",
        ));
    }
    let now = Instant::now();
    let (outgoing, state) = {
        let mut runtime = pairing_runtime();
        cleanup(&mut runtime, now);
        let outgoing = runtime.outgoing.get(pairing_id).cloned().ok_or_else(|| {
            DeviceIdentityError::new("pair-outgoing-not-found", "待确认配对已失效")
        })?;
        let state = response
            .get("state")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| DeviceIdentityError::new("pair-status-invalid", "配对状态响应无效"))?
            .to_string();
        if response
            .get("pairingId")
            .and_then(serde_json::Value::as_str)
            != Some(outgoing.pairing_id.as_str())
            || response
                .get("hostDeviceId")
                .and_then(serde_json::Value::as_str)
                != Some(outgoing.host_device_id.as_str())
            || response.get("deviceId").and_then(serde_json::Value::as_str)
                != Some(outgoing.peer_device_id.as_str())
        {
            return Err(DeviceIdentityError::new(
                "pair-status-mismatch",
                "配对状态与当前设备不匹配",
            ));
        }
        (outgoing, state)
    };
    match state.as_str() {
        "pending" => Ok(serde_json::json!({
            "ok": true,
            "available": true,
        "hostDeviceId": outgoing.host_device_id,
            "pairingId": pairing_id,
            "state": "pending",
            "expiresInSec": outgoing.expires_at.saturating_duration_since(now).as_secs(),
        })),
        "denied" => {
            pairing_runtime().outgoing.remove(pairing_id);
            Ok(serde_json::json!({
                "ok": true,
                "available": true,
            "hostDeviceId": outgoing.host_device_id,
                "pairingId": pairing_id,
                "state": "denied",
            }))
        }
        "approved" => {
            let trust_level = response
                .get("trustLevel")
                .and_then(serde_json::Value::as_str)
                .filter(|value| matches!(*value, "view" | "control"))
                .ok_or_else(|| DeviceIdentityError::new("pair-status-invalid", "可信级别无效"))?;
            let host_device_id = response
                .get("hostDeviceId")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    DeviceIdentityError::new("pair-status-invalid", "缺少宿主设备 ID")
                })?;
            let host_public_key = response
                .get("hostPublicKey")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| DeviceIdentityError::new("pair-status-invalid", "缺少宿主公钥"))?;
            let proof = response
                .get("hostApprovalProof")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    DeviceIdentityError::new("pair-status-invalid", "缺少宿主批准回执")
                })?;
            if host_device_id != outgoing.host_device_id
                || host_public_key != outgoing.host_public_key
            {
                return Err(DeviceIdentityError::new(
                    "pair-status-mismatch",
                    "宿主身份与配对邀请不匹配",
                ));
            }
            verify_fields(
                host_public_key,
                PAIRING_APPROVAL_SIGNATURE_DOMAIN,
                &[
                    pairing_id.as_bytes(),
                    outgoing.peer_device_id.as_bytes(),
                    outgoing.peer_public_key.as_bytes(),
                    trust_level.as_bytes(),
                ],
                proof,
            )?;
            let peer = PeerDescriptor {
                device_id: outgoing.host_device_id.clone(),
                public_key: outgoing.host_public_key.clone(),
                control_code: outgoing.host_control_code.clone(),
                name: outgoing.host_name.clone(),
                platform: outgoing.host_platform.clone(),
            };
            let level = if trust_level == "control" {
                TrustLevel::Control
            } else {
                TrustLevel::View
            };
            {
                let _trust_guard = trust_store_lock();
                let mut store = match trust_path {
                    Some(path) => TrustedDeviceStore::load_path(path)?,
                    None => TrustedDeviceStore::load_default()?,
                };
                store.add_or_update(peer, level, unix_epoch_ms())?;
            }
            pairing_runtime().outgoing.remove(pairing_id);
            Ok(serde_json::json!({
                "ok": true,
                "available": true,
                "hostDeviceId": outgoing.host_device_id,
                "pairingId": pairing_id,
                "state": "approved",
                "trustLevel": trust_level,
                "hostDeviceId": host_device_id,
                "hostPublicKey": host_public_key,
                "verified": true,
            }))
        }
        _ => Err(DeviceIdentityError::new(
            "pair-status-invalid",
            "未知配对状态",
        )),
    }
}

pub(crate) fn claim_signature_fields(claim: &PairingClaim) -> Vec<&[u8]> {
    vec![
        claim.host_device_id.as_bytes(),
        claim.pairing_id.as_bytes(),
        claim.challenge.as_bytes(),
        claim.device.device_id.as_bytes(),
        claim.device.public_key.as_bytes(),
        claim.device.control_code.as_bytes(),
        claim.device.name.as_bytes(),
        claim.device.platform.as_bytes(),
    ]
}

fn validate_claim_shape(claim: &PairingClaim) -> Result<(), DeviceIdentityError> {
    if claim.schema_version != PAIRING_SCHEMA_VERSION {
        return Err(DeviceIdentityError::new(
            "pairing-schema-unsupported",
            "配对协议版本不受支持",
        ));
    }
    if !valid_device_id(&claim.host_device_id)
        || !valid_pairing_id(&claim.pairing_id)
        || claim.challenge.len() != 43
        || URL_SAFE_NO_PAD
            .decode(&claim.challenge)
            .ok()
            .filter(|v| v.len() == 32)
            .is_none()
    {
        return Err(DeviceIdentityError::new(
            "pairing-claim-invalid",
            "配对请求标识或挑战格式无效",
        ));
    }
    Ok(())
}

fn validate_invite(invite: &PairingInvite, now_ms: u64) -> Result<(), DeviceIdentityError> {
    validate_invite_unsigned(invite, now_ms)?;
    let schema = invite.schema_version.to_string();
    let expires = invite.expires_at_ms.to_string();
    verify_fields(
        &invite.host_public_key,
        PAIR_INVITE_SIGNATURE_DOMAIN,
        &[
            schema.as_bytes(),
            invite.host_url.as_bytes(),
            invite.host_device_id.as_bytes(),
            invite.host_public_key.as_bytes(),
            invite.host_control_code.as_bytes(),
            invite.host_name.as_bytes(),
            invite.host_platform.as_bytes(),
            invite.pairing_id.as_bytes(),
            invite.challenge.as_bytes(),
            invite.code.as_bytes(),
            expires.as_bytes(),
        ],
        &invite.host_signature,
    )?;
    Ok(())
}

fn validate_invite_unsigned(
    invite: &PairingInvite,
    now_ms: u64,
) -> Result<(), DeviceIdentityError> {
    if invite.schema_version != PAIR_INVITE_SCHEMA_VERSION
        || invite.expires_at_ms <= now_ms
        || !valid_pairing_id(&invite.pairing_id)
        || !valid_control_code(&invite.code)
        || !valid_control_code(&invite.host_control_code)
        || invite.host_name != sanitize_text(&invite.host_name, 64)
        || invite.host_name.is_empty()
        || invite.host_platform != sanitize_platform(&invite.host_platform)
        || invite.host_platform.is_empty()
        || invite.challenge.len() != 43
        || URL_SAFE_NO_PAD
            .decode(&invite.challenge)
            .ok()
            .filter(|value| value.len() == 32)
            .is_none()
    {
        return Err(DeviceIdentityError::new(
            "pair-invite-invalid",
            "配对邀请字段无效或已过期",
        ));
    }
    let public_key = super::device_identity::decode_public_key(&invite.host_public_key)?;
    if invite.host_device_id != device_id_from_public_key(&public_key)
        || invite.host_control_code != control_code_from_public_key(&public_key)
    {
        return Err(DeviceIdentityError::new(
            "pair-invite-invalid",
            "配对邀请的宿主设备 ID、控制码与公钥不匹配",
        ));
    }
    normalize_host_url(&invite.host_url)?;
    Ok(())
}

fn normalize_host_url(value: &str) -> Result<String, DeviceIdentityError> {
    let url = reqwest::Url::parse(value.trim()).map_err(|_| {
        DeviceIdentityError::new("pair-host-url-invalid", "配对宿主地址不是合法 URL")
    })?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return Err(DeviceIdentityError::new(
            "pair-host-url-invalid",
            "配对宿主地址必须是无凭据、无路径的 HTTP(S) 根地址",
        ));
    }
    Ok(value.trim().trim_end_matches('/').to_string())
}

fn value_string(value: &serde_json::Value, key: &str) -> Result<String, DeviceIdentityError> {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            DeviceIdentityError::new("pair-invite-invalid", format!("配对邀请缺少 {key}"))
        })
}

/// macOS"关于本机"里的名称来源: LocalHostName(无空格的 Bonjour 名, 如 "hank-li")
/// 优先, 再 ComputerName(可含空格的显示名)。gethostname 在很多 Mac 上是
/// 序列号式主机名(如 EBJ1214730), 与用户认知不符——不采用。
fn macos_friendly_name() -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    for key in ["LocalHostName", "ComputerName"] {
        if let Ok(output) = std::process::Command::new("scutil").arg("--get").arg(key).output() {
            if output.status.success() {
                let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
    }
    None
}

/// gethostname: 系统调用拿主机名, "hank-li.local" → "hank-li"(去本地域后缀)。
/// 仅 unix(libc 单播平台门控); windows 走系统 API 的路径在后续批次。
#[cfg(unix)]
fn gethostname_short() -> Option<String> {
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return None;
    }
    let end = buf.iter().position(|byte| *byte == 0).unwrap_or(buf.len());
    let name = std::str::from_utf8(&buf[..end]).ok()?.split('.').next()?.trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

pub(crate) fn local_device_name() -> String {
    // 名称优先级(2026-12-20, 对齐 macOS"关于本机"的"名称"): macOS LocalHostName/
    // ComputerName(scutil) → gethostname → COMPUTERNAME/HOSTNAME 环境变量(Windows
    // 语义; 顺序与 discovery.rs local_name 一致 [同步: discovery.rs local_name]) → 兜底。
    if let Some(name) = macos_friendly_name() {
        let name = sanitize_text(&name, 64);
        if !name.is_empty() {
            return name;
        }
    }
    #[cfg(unix)]
    if let Some(name) = gethostname_short() {
        let name = sanitize_text(&name, 64);
        if !name.is_empty() {
            return name;
        }
    }
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .map(|value| value.split('.').next().unwrap_or(&value).to_string())
        .map(|value| sanitize_text(&value, 64))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "CC Flash".into())
}

pub(crate) fn local_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "unknown"
    }
}

fn normalized_claim_peer(device: &PairingDevice) -> Result<PeerDescriptor, DeviceIdentityError> {
    if !valid_device_id(&device.device_id)
        || !valid_control_code(&device.control_code)
        || device.name.is_empty()
        || device.name.chars().count() > 64
        || device.name.chars().any(is_unsafe_display_char)
        || device.platform.is_empty()
        || device.platform.len() > 32
    {
        return Err(DeviceIdentityError::new(
            "pairing-device-invalid",
            "配对设备描述格式无效",
        ));
    }
    let public_key = super::device_identity::decode_public_key(&device.public_key)?;
    if device.device_id != device_id_from_public_key(&public_key) {
        return Err(DeviceIdentityError::new(
            "pairing-device-id-mismatch",
            "配对设备 ID 与公钥不匹配",
        ));
    }
    if device.control_code != control_code_from_public_key(&public_key) {
        return Err(DeviceIdentityError::new(
            "pairing-control-code-mismatch",
            "配对设备控制码与公钥不匹配",
        ));
    }
    Ok(PeerDescriptor {
        device_id: device.device_id.clone(),
        public_key: device.public_key.clone(),
        control_code: device.control_code.clone(),
        name: sanitize_text(&device.name, 64),
        platform: sanitize_platform(&device.platform),
    })
}

fn unused_pairing_code(runtime: &PairingRuntime) -> Option<String> {
    for _ in 0..32 {
        let code = generate_control_code();
        if !runtime
            .offers
            .values()
            .any(|offer| offer.code == code && offer.expires_at > Instant::now())
        {
            return Some(code);
        }
    }
    None
}

fn cleanup(runtime: &mut PairingRuntime, now: Instant) {
    runtime.offers.retain(|_, offer| offer.expires_at > now);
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

fn insert_completion(runtime: &mut PairingRuntime, completion: CompletedPairing) {
    while runtime.completions.len() >= PAIRING_COMPLETIONS_MAX {
        let Some(oldest) = runtime
            .completions
            .iter()
            .min_by_key(|(_, entry)| entry.completed_at)
            .map(|(pairing_id, _)| pairing_id.clone())
        else {
            break;
        };
        runtime.completions.remove(&oldest);
    }
    runtime
        .completions
        .insert(completion.pairing_id.clone(), completion);
}

fn pair_status_digest(pairing_id: &str, device_id: &str, status_token: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"CCFLASH-PAIR-STATUS-V1\0");
    for value in [pairing_id, device_id, status_token] {
        hasher.update((value.len() as u32).to_be_bytes());
        hasher.update(value.as_bytes());
    }
    hasher.finalize().into()
}

fn constant_time_digest_eq(left: &[u8; 32], right: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for (left, right) in left.iter().zip(right.iter()) {
        diff |= left ^ right;
    }
    diff == 0
}

fn decode_status_token(value: &str) -> Option<[u8; 32]> {
    URL_SAFE_NO_PAD.decode(value).ok()?.try_into().ok()
}

fn pair_status_not_found() -> DeviceIdentityError {
    DeviceIdentityError::new("pair-status-not-found", "配对状态不存在或已失效")
}

fn restore_pending(pending: PendingPairing) {
    pairing_runtime()
        .pending
        .insert(pending.pairing_id.clone(), pending);
}

fn validate_pairing_id(value: &str) -> bool {
    let Some(encoded) = value.strip_prefix("pa_") else {
        return false;
    };
    encoded.len() == 24
        && encoded
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(crate) fn valid_pairing_id(value: &str) -> bool {
    validate_pairing_id(value)
}

fn sanitize_text(value: &str, max_chars: usize) -> String {
    value
        .chars()
        .filter(|ch| !is_unsafe_display_char(*ch))
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_string()
}

fn sanitize_platform(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        .take(32)
        .collect::<String>()
        .to_ascii_lowercase()
}

fn peer_json(peer: &PeerDescriptor) -> serde_json::Value {
    serde_json::json!({
        "deviceId": peer.device_id,
        "publicKey": peer.public_key,
        "controlCode": peer.control_code,
        "name": peer.name,
        "platform": peer.platform,
    })
}

fn pairing_runtime() -> MutexGuard<'static, PairingRuntime> {
    static RUNTIME: OnceLock<Mutex<PairingRuntime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| Mutex::new(PairingRuntime::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn unix_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::share::device_identity::signing_payload;
    use crate::test_support::state_lock;
    use ed25519_dalek::{Signer, SigningKey};

    struct TestIdentity {
        secret: [u8; 32],
        public_key: String,
        device_id: String,
        control_code: String,
    }

    impl TestIdentity {
        fn new(seed: u8) -> Self {
            let secret = [seed; 32];
            let signing_key = SigningKey::from_bytes(&secret);
            let public_key = signing_key.verifying_key().to_bytes();
            Self {
                secret,
                public_key: URL_SAFE_NO_PAD.encode(public_key),
                device_id: device_id_from_public_key(&public_key),
                control_code: control_code_from_public_key(&public_key),
            }
        }

        fn claim(&self, offer: &serde_json::Value) -> PairingClaim {
            let mut claim = PairingClaim {
                schema_version: PAIRING_SCHEMA_VERSION,
                host_device_id: offer["hostDeviceId"].as_str().expect("host device").into(),
                pairing_id: offer["pairingId"].as_str().expect("pairing id").into(),
                challenge: offer["challenge"].as_str().expect("challenge").into(),
                device: PairingDevice {
                    device_id: self.device_id.clone(),
                    public_key: self.public_key.clone(),
                    control_code: self.control_code.clone(),
                    name: "Peer Mac".into(),
                    platform: "macos".into(),
                },
                signature: String::new(),
            };
            let key = SigningKey::from_bytes(&self.secret);
            let fields = claim_signature_fields(&claim);
            claim.signature = URL_SAFE_NO_PAD.encode(
                key.sign(&signing_payload(PAIRING_SIGNATURE_DOMAIN, &fields))
                    .to_bytes(),
            );
            claim
        }
    }

    fn clear_runtime() {
        let mut runtime = pairing_runtime();
        runtime.offers.clear();
        runtime.pending.clear();
        runtime.completions.clear();
        runtime.outgoing.clear();
    }

    #[test]
    fn clear_device_drops_pending_pairing_requests_for_that_device() {
        let _state = state_lock();
        clear_runtime();
        let host = super::super::device_identity::DeviceIdentity::from_test_seed(91);
        let peer = TestIdentity::new(92);
        let offer = create_offer(&host).expect("offer");
        let claim = peer.claim(&offer);
        verify_claim(&host, claim).expect("verify");
        let keep_offer = create_offer(&host).expect("keep offer");
        let mut keep_claim = peer.claim(&keep_offer);
        keep_claim.device.name = "Other".into();
        assert_eq!(clear_device(&peer.device_id), 1);
        assert!(pending_json()["pending"].as_array().is_some_and(Vec::is_empty));
        // 被清理后无法再批准该待配对请求
        let pending_id = pending_json();
        assert!(pending_id["pending"].as_array().expect("list").is_empty());
        // 再次清理没有残留时返回 0
        assert_eq!(clear_device(&peer.device_id), 0);
    }

    #[test]
    fn signed_claim_becomes_pending_without_trusting_immediately() {
        let _state = state_lock();
        clear_runtime();
        let host = super::super::device_identity::DeviceIdentity::from_test_seed(1);
        let peer = TestIdentity::new(2);
        let offer = create_offer(&host).expect("offer");
        let claim = peer.claim(&offer);
        let verified = verify_claim(&host, claim).expect("verify");
        assert_eq!(verified["device"]["name"], "Peer Mac");
        let runtime = pairing_runtime();
        assert!(runtime.offers.is_empty());
        assert_eq!(runtime.pending.len(), 1);
    }

    #[test]
    fn claim_rejects_spoofed_control_code_and_bidi_name() {
        let peer = TestIdentity::new(22);
        let mut device = PairingDevice {
            device_id: peer.device_id.clone(),
            public_key: peer.public_key.clone(),
            control_code: if peer.control_code == "123456" {
                "654321".into()
            } else {
                "123456".into()
            },
            name: "Peer".into(),
            platform: "macos".into(),
        };
        assert_eq!(
            normalized_claim_peer(&device)
                .expect_err("control code")
                .code,
            "pairing-control-code-mismatch"
        );
        device.control_code = peer.control_code.clone();
        device.name = "Peer\u{202e}spoof".into();
        assert_eq!(
            normalized_claim_peer(&device).expect_err("bidi name").code,
            "pairing-device-invalid"
        );
    }

    #[test]
    fn remote_offer_rotation_preserves_local_offers() {
        let _state = state_lock();
        clear_runtime();
        let host = super::super::device_identity::DeviceIdentity::from_test_seed(21);
        let local = create_offer(&host).expect("local offer");
        let first_remote = create_remote_offer(&host).expect("first remote offer");
        let second_remote = create_remote_offer(&host).expect("second remote offer");
        let runtime = pairing_runtime();
        assert_eq!(runtime.offers.len(), 2);
        assert!(runtime
            .offers
            .contains_key(local["pairingId"].as_str().expect("local id")));
        assert!(!runtime
            .offers
            .contains_key(first_remote["pairingId"].as_str().expect("first id")));
        assert!(runtime
            .offers
            .contains_key(second_remote["pairingId"].as_str().expect("second id")));
    }

    #[test]
    fn tampered_claim_consumes_attempts_and_never_verifies() {
        let _state = state_lock();
        clear_runtime();
        let host = super::super::device_identity::DeviceIdentity::from_test_seed(3);
        let peer = TestIdentity::new(4);
        let offer = create_offer(&host).expect("offer");
        let mut claim = peer.claim(&offer);
        claim.device.name = "Tampered".into();
        let error = verify_claim(&host, claim).expect_err("must fail");
        assert_eq!(error.code, "identity-signature-verification-failed");
        let runtime = pairing_runtime();
        assert_eq!(runtime.offers.len(), 1);
        assert_eq!(runtime.offers.values().next().expect("offer").attempts, 1);
    }

    #[test]
    fn self_pairing_is_rejected() {
        let _state = state_lock();
        clear_runtime();
        let host = super::super::device_identity::DeviceIdentity::from_test_seed(5);
        let offer = create_offer(&host).expect("offer");
        let runtime = pairing_runtime();
        let challenge = runtime
            .offers
            .get(offer["pairingId"].as_str().expect("id"))
            .expect("offer")
            .challenge
            .clone();
        drop(runtime);
        let claim = PairingClaim {
            schema_version: PAIRING_SCHEMA_VERSION,
            host_device_id: host.device_id().into(),
            pairing_id: offer["pairingId"].as_str().expect("id").into(),
            challenge,
            device: PairingDevice {
                device_id: host.device_id().into(),
                public_key: host.public_key().into(),
                control_code: host.control_code().into(),
                name: "Self".into(),
                platform: "macos".into(),
            },
            signature: "invalid".into(),
        };
        let error = verify_claim(&host, claim).expect_err("self");
        assert_eq!(error.code, "pairing-self-device");
    }

    #[test]
    fn invalid_pairing_ids_are_rejected() {
        assert!(!valid_pairing_id("pa_short"));
        assert!(!valid_pairing_id("pair_abcdefghijklmnopqrstuvwx"));
        assert!(valid_pairing_id(&format!("pa_{}", "a".repeat(24))));
    }

    #[test]
    fn pairing_status_requires_token_and_reports_denial() {
        let _state = state_lock();
        clear_runtime();
        let host = super::super::device_identity::DeviceIdentity::from_test_seed(11);
        let peer = TestIdentity::new(12);
        let offer = create_offer(&host).expect("offer");
        let verified = verify_claim(&host, peer.claim(&offer)).expect("verify");
        let request = PairStatusRequest {
            schema_version: PAIRING_SCHEMA_VERSION,
            host_device_id: host.device_id().into(),
            pairing_id: verified["pairingId"].as_str().expect("id").into(),
            device_id: peer.device_id.clone(),
            status_token: verified["statusToken"].as_str().expect("token").into(),
        };
        assert_eq!(
            pair_status(request.clone()).expect("pending")["state"],
            "pending"
        );
        let mut invalid = request.clone();
        invalid.status_token = URL_SAFE_NO_PAD.encode([99u8; 32]);
        assert_eq!(
            pair_status(invalid).expect_err("token mismatch").code,
            "pair-status-not-found"
        );
        cancel(&request.pairing_id).expect("cancel");
        assert_eq!(pair_status(request).expect("denied")["state"], "denied");
    }

    #[test]
    fn pairing_invite_roundtrips_and_produces_verifiable_claim() {
        let _state = state_lock();
        clear_runtime();
        let host = super::super::device_identity::DeviceIdentity::from_test_seed(8);
        let peer = super::super::device_identity::DeviceIdentity::from_test_seed(9);
        let offer = create_offer(&host).expect("offer");
        let token = encode_invite(&host, &offer, "http://192.168.1.8:1688").expect("invite");
        let invite = decode_invite(&token).expect("decode");
        let claim = claim_for_invite(&peer, &invite).expect("claim");
        let fields = claim_signature_fields(&claim);
        verify_fields(
            peer.public_key(),
            PAIRING_SIGNATURE_DOMAIN,
            &fields,
            &claim.signature,
        )
        .expect("claim signature");
        let mut tampered = token.into_bytes();
        let last = tampered.len() - 1;
        tampered[last] = if tampered[last] == b'A' { b'B' } else { b'A' };
        assert!(decode_invite(&String::from_utf8(tampered).expect("utf8")).is_err());
    }

    #[test]
    fn expired_or_credentialed_pairing_invites_are_rejected() {
        let _state = state_lock();
        let host = super::super::device_identity::DeviceIdentity::from_test_seed(10);
        let offer = create_offer(&host).expect("offer");
        assert!(encode_invite(&host, &offer, "http://user:pass@host.local").is_err());
        let mut invite = PairingInvite {
            schema_version: PAIR_INVITE_SCHEMA_VERSION,
            host_url: "http://192.168.1.8:1688".into(),
            host_device_id: host.device_id().into(),
            host_public_key: host.public_key().into(),
            host_control_code: host.control_code().into(),
            host_name: "Host Mac".into(),
            host_platform: "macos".into(),
            pairing_id: offer["pairingId"].as_str().expect("id").into(),
            challenge: offer["challenge"].as_str().expect("challenge").into(),
            code: offer["code"].as_str().expect("code").into(),
            expires_at_ms: 100,
            host_signature: String::new(),
        };
        assert!(validate_invite(&invite, 101).is_err());
        invite.expires_at_ms = unix_epoch_ms() + 60_000;
        let schema = invite.schema_version.to_string();
        let expires = invite.expires_at_ms.to_string();
        invite.host_signature = host.sign_fields(
            PAIR_INVITE_SIGNATURE_DOMAIN,
            &[
                schema.as_bytes(),
                invite.host_url.as_bytes(),
                invite.host_device_id.as_bytes(),
                invite.host_public_key.as_bytes(),
                invite.host_control_code.as_bytes(),
                invite.host_name.as_bytes(),
                invite.host_platform.as_bytes(),
                invite.pairing_id.as_bytes(),
                invite.challenge.as_bytes(),
                invite.code.as_bytes(),
                expires.as_bytes(),
            ],
        );
        assert!(validate_invite(&invite, unix_epoch_ms()).is_ok());
    }

    #[test]
    fn approval_proof_is_signed_by_host_and_trust_is_persisted() {
        let _state = state_lock();
        clear_runtime();
        let host = super::super::device_identity::DeviceIdentity::from_test_seed(6);
        let peer = TestIdentity::new(7);
        let offer = create_offer(&host).expect("offer");
        verify_claim(&host, peer.claim(&offer)).expect("verify");
        let pending = {
            let runtime = pairing_runtime();
            runtime.pending.values().next().expect("pending").clone()
        };
        let path = std::env::temp_dir().join(format!(
            "ccflash-pair-approval-{}-{}",
            std::process::id(),
            unix_epoch_ms()
        ));
        let mut store = TrustedDeviceStore::load_path(path.clone()).expect("store");
        store
            .add_or_update(pending.peer.clone(), TrustLevel::Control, 100)
            .expect("trust");
        let approval = approval_result(
            &host,
            &pending.pairing_id,
            &pending.peer,
            TrustLevel::Control,
            &store,
        );
        let proof = approval["hostApprovalProof"].as_str().expect("proof");
        verify_fields(
            host.public_key(),
            PAIRING_APPROVAL_SIGNATURE_DOMAIN,
            &[
                pending.pairing_id.as_bytes(),
                pending.peer.device_id.as_bytes(),
                pending.peer.public_key.as_bytes(),
                b"control",
            ],
            proof,
        )
        .expect("approval proof");
        assert_eq!(approval["trust"]["activeCount"], 1);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn outgoing_pairing_verifies_host_approval_receipt() {
        let _state = state_lock();
        clear_runtime();
        let host = super::super::device_identity::DeviceIdentity::from_test_seed(12);
        let peer = TestIdentity::new(13);
        let offer = create_offer(&host).expect("offer");
        let invite_token = encode_invite(&host, &offer, "http://192.168.1.9:1688").expect("invite");
        let invite = decode_invite(&invite_token).expect("decode");
        let verified = verify_claim(&host, peer.claim(&offer)).expect("verify");
        let status_token = verified["statusToken"].as_str().expect("token");
        register_outgoing(&invite, &peer.device_id, &peer.public_key, status_token)
            .expect("outgoing");
        let pending = {
            let runtime = pairing_runtime();
            runtime.pending.values().next().expect("pending").clone()
        };
        let path = std::env::temp_dir().join(format!(
            "ccflash-pair-outgoing-{}-{}",
            std::process::id(),
            unix_epoch_ms()
        ));
        let mut store = TrustedDeviceStore::load_path(path.clone()).expect("store");
        store
            .add_or_update(pending.peer.clone(), TrustLevel::View, 100)
            .expect("trust");
        let approval = approval_result(
            &host,
            &pending.pairing_id,
            &pending.peer,
            TrustLevel::View,
            &store,
        );
        {
            let mut runtime = pairing_runtime();
            insert_completion(
                &mut runtime,
                CompletedPairing {
                    pairing_id: pending.pairing_id.clone(),
                    peer: pending.peer.clone(),
                    status_digest: pending.status_digest,
                    state: PairDecision::Approved,
                    trust_level: Some("view".into()),
                    approval_proof: approval["hostApprovalProof"].as_str().map(Into::into),
                    host_device_id: Some(host.device_id().into()),
                    host_public_key: Some(host.public_key().into()),
                    completed_at: Instant::now(),
                    completed_at_ms: unix_epoch_ms(),
                    expires_at: Instant::now() + PAIRING_COMPLETION_TTL,
                },
            );
            runtime.pending.remove(&pending.pairing_id);
        }
        let host_status = pair_status(PairStatusRequest {
            schema_version: PAIRING_SCHEMA_VERSION,
            host_device_id: host.device_id().into(),
            pairing_id: pending.pairing_id.clone(),
            device_id: peer.device_id.clone(),
            status_token: status_token.into(),
        })
        .expect("host status");
        assert_eq!(host_status["state"], "approved");
        let peer_path = path.with_extension("peer");
        let resolved =
            resolve_outgoing_status_at(&pending.pairing_id, &host_status, Some(peer_path.clone()))
                .expect("peer receives approval");
        assert_eq!(resolved["state"], "approved");
        assert_eq!(resolved["verified"], true);
        let peer_store = TrustedDeviceStore::load_path(peer_path.clone()).expect("peer store");
        assert_eq!(peer_store.active_count(), 1);
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(peer_path);
    }
}

