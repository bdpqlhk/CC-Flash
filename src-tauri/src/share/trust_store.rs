#![allow(dead_code)] // Linux 目标: 消费端在其他平台门控内, 允许跨平台死代码(2026-12-21 CI)
use super::device_identity::{
    control_code_from_public_key, is_unsafe_display_char, valid_control_code, valid_device_id,
    DeviceIdentityError,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, OnceLock},
};

const TRUST_SCHEMA_VERSION: u8 = 1;
const TRUST_FILE_NAME: &str = "remote-trusted-devices-v1.json";
const TRUST_FILE_MAX_BYTES: u64 = 256 * 1024;
const TRUSTED_DEVICES_MAX: usize = 128;
const DEVICE_NAME_MAX_CHARS: usize = 64;
const DEVICE_PLATFORM_MAX_CHARS: usize = 32;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum TrustLevel {
    View,
    Control,
}

impl TrustLevel {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "view" | "trusted-view" => Some(Self::View),
            "control" | "trusted-control" => Some(Self::Control),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PeerDescriptor {
    pub(crate) device_id: String,
    pub(crate) public_key: String,
    pub(crate) control_code: String,
    pub(crate) name: String,
    pub(crate) platform: String,
}

#[derive(Clone, Debug)]
pub(crate) struct TrustedPeerPolicy {
    pub(crate) public_key: String,
    pub(crate) level: TrustLevel,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TrustedDevice {
    schema_version: u8,
    device_id: String,
    public_key: String,
    control_code: String,
    name: String,
    platform: String,
    added_at_ms: u64,
    last_seen_at_ms: u64,
    revision: u64,
    view_trusted: bool,
    control_trusted: bool,
    #[serde(default)]
    control_auth_version: u8,
    revoked_at_ms: Option<u64>,
    /// 本地备注名(rename 设置): 展示优先于 name(对方自报, 重连会被覆盖);
    /// serde default 兼容旧落盘文件, None = 未备注
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TrustStoreFile {
    schema_version: u8,
    revision: u64,
    devices: Vec<TrustedDevice>,
}

impl Default for TrustStoreFile {
    fn default() -> Self {
        Self {
            schema_version: TRUST_SCHEMA_VERSION,
            revision: 0,
            devices: Vec::new(),
        }
    }
}

pub(crate) struct TrustedDeviceStore {
    path: PathBuf,
    file: TrustStoreFile,
}

impl TrustedDeviceStore {
    pub(crate) fn load_default() -> Result<Self, DeviceIdentityError> {
        let path = trust_store_path().ok_or_else(|| {
            DeviceIdentityError::new("trust-path-unavailable", "无法确定可信设备库目录")
        })?;
        Self::load_path(path)
    }

    pub(crate) fn load_path(path: PathBuf) -> Result<Self, DeviceIdentityError> {
        let file = read_store_file(&path)?;
        validate_store(&file)?;
        Ok(Self { path, file })
    }

    pub(crate) fn active_count(&self) -> usize {
        self.file
            .devices
            .iter()
            .filter(|device| device.revoked_at_ms.is_none())
            .count()
    }

    pub(crate) fn revision(&self) -> u64 {
        self.file.revision
    }

    /// 该设备在可信库中是否是"已撤销"记录(历史存在、当前被撤销)。
    pub(crate) fn is_revoked(&self, device_id: &str) -> bool {
        self.file
            .devices
            .iter()
            .any(|device| device.device_id == device_id && device.revoked_at_ms.is_some())
    }

    pub(crate) fn revoked_at_ms(&self, device_id: &str) -> Option<u64> {
        self.file
            .devices
            .iter()
            .find(|device| device.device_id == device_id)
            .and_then(|device| device.revoked_at_ms)
    }

    pub(crate) fn last_seen_at_ms(&self, device_id: &str) -> Option<u64> {
        self.file
            .devices
            .iter()
            .find(|device| device.device_id == device_id)
            .map(|device| device.last_seen_at_ms)
    }

    /// 码授权重连路径(0a15653): 已撤销记录先清撤销再写入 Control 信任。
    /// 返回 true 表示该设备此前处于已撤销状态、本次恢复了 Control 权限;
    /// 写入失败时从磁盘重载, 不留下未落盘的"半清除"状态。
    pub(crate) fn restore_and_add_or_update(
        &mut self,
        peer: PeerDescriptor,
        level: TrustLevel,
        now_ms: u64,
    ) -> Result<bool, DeviceIdentityError> {
        let was_revoked = self.is_revoked(&peer.device_id);
        if was_revoked {
            self.clear_revocation_if_revoked(&peer.device_id);
        }
        match self.add_or_update(peer, level, now_ms) {
            Ok(_) => Ok(was_revoked),
            Err(error) => {
                if was_revoked {
                    if let Ok(reloaded) = Self::load_path(self.path.clone()) {
                        *self = reloaded;
                    }
                }
                Err(error)
            }
        }
    }

    pub(crate) fn peer_policy(&self, device_id: &str) -> Option<TrustedPeerPolicy> {
        if !valid_device_id(device_id) {
            return None;
        }
        self.file
            .devices
            .iter()
            .find(|device| device.device_id == device_id && device.revoked_at_ms.is_none())
            .and_then(|device| {
                let level = if device.control_trusted && device.control_auth_version >= 2 {
                    TrustLevel::Control
                } else if device.view_trusted {
                    TrustLevel::View
                } else {
                    return None;
                };
                Some(TrustedPeerPolicy {
                    public_key: device.public_key.clone(),
                    level,
                })
            })
    }

    pub(crate) fn list_json(&self, include_revoked: bool) -> serde_json::Value {
        let devices = self
            .file
            .devices
            .iter()
            .filter(|device| include_revoked || device.revoked_at_ms.is_none())
            .map(trusted_device_json)
            .collect::<Vec<_>>();
        serde_json::json!({
            "available": true,
            "schemaVersion": self.file.schema_version,
            "revision": self.file.revision,
            "activeCount": self.active_count(),
            "devices": devices,
        })
    }

    pub(crate) fn add_or_update(
        &mut self,
        peer: PeerDescriptor,
        level: TrustLevel,
        now_ms: u64,
    ) -> Result<&TrustedDevice, DeviceIdentityError> {
        let peer = normalized_peer(peer)?;
        let existing_index = self
            .file
            .devices
            .iter()
            .position(|device| device.device_id == peer.device_id);
        let previous = self.file.clone();
        let next_revision = self.file.revision.saturating_add(1);
        let index = if let Some(index) = existing_index {
            let existing = &mut self.file.devices[index];
            if existing.public_key != peer.public_key {
                return Err(DeviceIdentityError::new(
                    "trust-public-key-mismatch",
                    "同一设备 ID 的公钥发生变化，已拒绝更新",
                ));
            }
            if existing.revoked_at_ms.is_some() {
                return Err(DeviceIdentityError::new(
                    "trust-device-revoked",
                    "该设备已被撤销，不能静默重新加入可信设备",
                ));
            }
            existing.name = peer.name;
            existing.platform = peer.platform;
            existing.control_code = peer.control_code;
            existing.last_seen_at_ms = now_ms;
            existing.revision = next_revision;
            apply_trust_level(existing, level);
            index
        } else {
            if self
                .file
                .devices
                .iter()
                .filter(|device| device.revoked_at_ms.is_none())
                .count()
                >= TRUSTED_DEVICES_MAX
            {
                return Err(DeviceIdentityError::new(
                    "trust-store-full",
                    "可信设备数量已达到上限",
                ));
            }
            let mut device = TrustedDevice {
                schema_version: TRUST_SCHEMA_VERSION,
                device_id: peer.device_id,
                public_key: peer.public_key,
                control_code: peer.control_code,
                name: peer.name,
                platform: peer.platform,
                added_at_ms: now_ms,
                last_seen_at_ms: now_ms,
                revision: next_revision,
                view_trusted: false,
                control_trusted: false,
                control_auth_version: 0,
                revoked_at_ms: None,
                local_name: None,
            };
            apply_trust_level(&mut device, level);
            self.file.devices.push(device);
            self.file.devices.len() - 1
        };
        self.file.revision = next_revision;
        self.file.devices[index].revision = next_revision;
        if let Err(error) = write_store_file(&self.path, &self.file) {
            self.file = previous;
            return Err(error);
        }
        Ok(&self.file.devices[index])
    }

    /// 码授权重连时清除撤销标记(2026-12-23: 用户规则"一律不审批"——
    /// 正确连接码即充分授权, 已撤销设备可通过码重新获得信任)。
    pub(crate) fn clear_revocation_if_revoked(&mut self, device_id: &str) {
        if let Some(device) = self
            .file
            .devices
            .iter_mut()
            .find(|device| device.device_id == device_id)
        {
            device.revoked_at_ms = None;
        }
    }

    pub(crate) fn revoke(
        &mut self,
        device_id: &str,
        now_ms: u64,
    ) -> Result<&TrustedDevice, DeviceIdentityError> {
        if !valid_device_id(device_id) {
            return Err(DeviceIdentityError::new(
                "trust-device-id-invalid",
                "设备 ID 格式无效",
            ));
        }
        let index = self
            .file
            .devices
            .iter()
            .position(|device| device.device_id == device_id)
            .ok_or_else(|| {
                DeviceIdentityError::new("trust-device-not-found", "未找到该可信设备")
            })?;
        let previous = self.file.clone();
        let next_revision = self.file.revision.saturating_add(1);
        let device = &mut self.file.devices[index];
        device.view_trusted = false;
        device.control_trusted = false;
        device.control_auth_version = 0;
        device.revoked_at_ms = Some(now_ms);
        device.revision = next_revision;
        self.file.revision = next_revision;
        if let Err(error) = write_store_file(&self.path, &self.file) {
            self.file = previous;
            return Err(error);
        }
        Ok(&self.file.devices[index])
    }

    /// 本地备注名: 与对方自报的 name 独立持久化 —— 重连(add_or_update)只覆盖
    /// name/platform 等自报字段, 不动 local_name, 用户备注不会丢失。
    /// name 为空 = 清除备注(展示回退到自报名)。
    pub(crate) fn rename(
        &mut self,
        device_id: &str,
        name: &str,
    ) -> Result<&TrustedDevice, DeviceIdentityError> {
        if !valid_device_id(device_id) {
            return Err(DeviceIdentityError::new(
                "trust-device-id-invalid",
                "设备 ID 格式无效",
            ));
        }
        let trimmed = name.trim();
        if trimmed.chars().count() > 40 {
            return Err(DeviceIdentityError::new(
                "trust-name-too-long",
                "备注名过长(最多 40 字)",
            ));
        }
        let index = self
            .file
            .devices
            .iter()
            .position(|device| device.device_id == device_id)
            .ok_or_else(|| {
                DeviceIdentityError::new("trust-device-not-found", "未找到该可信设备")
            })?;
        let previous = self.file.clone();
        let next_revision = self.file.revision.saturating_add(1);
        let device = &mut self.file.devices[index];
        device.local_name = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
        device.revision = next_revision;
        self.file.revision = next_revision;
        if let Err(error) = write_store_file(&self.path, &self.file) {
            self.file = previous;
            return Err(error);
        }
        Ok(&self.file.devices[index])
    }
}

pub(crate) fn trust_store_lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn trust_store_path() -> Option<PathBuf> {
    crate::server::ui_pref_dir().map(|dir| dir.join(TRUST_FILE_NAME))
}

fn read_store_file(path: &Path) -> Result<TrustStoreFile, DeviceIdentityError> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(TrustStoreFile::default())
        }
        Err(error) => {
            return Err(DeviceIdentityError::new(
                "trust-store-read-failed",
                format!("无法读取可信设备库: {error}"),
            ))
        }
    };
    if !metadata.is_file() || metadata.len() > TRUST_FILE_MAX_BYTES {
        return Err(DeviceIdentityError::new(
            "trust-store-invalid",
            "可信设备库文件类型或大小无效",
        ));
    }
    let bytes = fs::read(path).map_err(|error| {
        DeviceIdentityError::new(
            "trust-store-read-failed",
            format!("无法读取可信设备库: {error}"),
        )
    })?;
    let file = serde_json::from_slice::<TrustStoreFile>(&bytes).map_err(|error| {
        DeviceIdentityError::new(
            "trust-store-invalid",
            format!("可信设备库格式无效: {error}"),
        )
    })?;
    Ok(file)
}

fn write_store_file(path: &Path, file: &TrustStoreFile) -> Result<(), DeviceIdentityError> {
    let bytes = serde_json::to_vec_pretty(file).map_err(|error| {
        DeviceIdentityError::new(
            "trust-store-encode-failed",
            format!("无法编码可信设备库: {error}"),
        )
    })?;
    crate::server::write_secret_atomic(path, &bytes).map_err(|error| {
        DeviceIdentityError::new(
            "trust-store-write-failed",
            format!("无法保存可信设备库: {error}"),
        )
    })
}

fn validate_store(file: &TrustStoreFile) -> Result<(), DeviceIdentityError> {
    if file.schema_version != TRUST_SCHEMA_VERSION {
        return Err(DeviceIdentityError::new(
            "trust-schema-unsupported",
            "可信设备库版本不受支持",
        ));
    }
    if file.devices.len() > TRUSTED_DEVICES_MAX {
        return Err(DeviceIdentityError::new(
            "trust-store-too-large",
            "可信设备库条目超过上限",
        ));
    }
    let mut seen = std::collections::HashSet::with_capacity(file.devices.len());
    for device in &file.devices {
        if device.schema_version != TRUST_SCHEMA_VERSION
            || !valid_device_id(&device.device_id)
            || !valid_control_code(&device.control_code)
            || !seen.insert(device.device_id.as_str())
            || device.revision > file.revision
            || device.name != normalize_name(&device.name)
            || device.platform != normalize_platform(&device.platform)
        {
            return Err(DeviceIdentityError::new(
                "trust-store-invalid",
                "可信设备库包含无效或重复记录",
            ));
        }
        if device.revoked_at_ms.is_some() && (device.view_trusted || device.control_trusted) {
            return Err(DeviceIdentityError::new(
                "trust-store-invalid",
                "已撤销设备仍保留可信权限",
            ));
        }
        if device.control_trusted && !device.view_trusted {
            return Err(DeviceIdentityError::new(
                "trust-store-invalid",
                "可信控制设备必须同时具备观看信任",
            ));
        }
        let public_key = super::device_identity::decode_public_key(&device.public_key)?;
        if device.device_id != super::device_identity::device_id_from_public_key(&public_key) {
            return Err(DeviceIdentityError::new(
                "trust-store-invalid",
                "可信设备的设备 ID 与公钥不匹配",
            ));
        }
        if device.control_code != control_code_from_public_key(&public_key) {
            return Err(DeviceIdentityError::new(
                "trust-store-invalid",
                "可信设备控制码与公钥不匹配",
            ));
        }
    }
    Ok(())
}

fn normalized_peer(peer: PeerDescriptor) -> Result<PeerDescriptor, DeviceIdentityError> {
    if !valid_device_id(&peer.device_id) {
        return Err(DeviceIdentityError::new(
            "trust-device-id-invalid",
            "设备 ID 格式无效",
        ));
    }
    if !valid_control_code(&peer.control_code) {
        return Err(DeviceIdentityError::new(
            "trust-control-code-invalid",
            "设备控制码格式无效",
        ));
    }
    let public_key = super::device_identity::decode_public_key(&peer.public_key)?;
    if peer.device_id != super::device_identity::device_id_from_public_key(&public_key) {
        return Err(DeviceIdentityError::new(
            "trust-device-id-mismatch",
            "设备 ID 与公钥不匹配",
        ));
    }
    if peer.control_code != control_code_from_public_key(&public_key) {
        return Err(DeviceIdentityError::new(
            "trust-control-code-mismatch",
            "设备控制码与公钥不匹配",
        ));
    }
    let name = normalize_name(&peer.name);
    if name.is_empty() {
        return Err(DeviceIdentityError::new(
            "trust-device-name-invalid",
            "设备名称不能为空",
        ));
    }
    let platform = normalize_platform(&peer.platform);
    if platform.is_empty() {
        return Err(DeviceIdentityError::new(
            "trust-device-platform-invalid",
            "设备平台不能为空",
        ));
    }
    Ok(PeerDescriptor {
        device_id: peer.device_id,
        public_key: peer.public_key,
        control_code: peer.control_code,
        name,
        platform,
    })
}

fn normalize_name(value: &str) -> String {
    value
        .chars()
        .filter(|ch| !is_unsafe_display_char(*ch))
        .take(DEVICE_NAME_MAX_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

fn normalize_platform(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        .take(DEVICE_PLATFORM_MAX_CHARS)
        .collect::<String>()
        .to_ascii_lowercase()
}

fn apply_trust_level(device: &mut TrustedDevice, level: TrustLevel) {
    match level {
        TrustLevel::View => {
            device.view_trusted = true;
            device.control_trusted = false;
            device.control_auth_version = 0;
        }
        TrustLevel::Control => {
            device.view_trusted = true;
            device.control_trusted = true;
            device.control_auth_version = 2;
        }
    }
}

fn trusted_device_json(device: &TrustedDevice) -> serde_json::Value {
    serde_json::json!({
        "schemaVersion": device.schema_version,
        "deviceId": device.device_id,
        "publicKey": device.public_key,
        "fingerprint": super::device_identity::fingerprint_from_public_key_str(&device.public_key).unwrap_or_default(),
        "controlCode": device.control_code,
        "name": device.name,
        "platform": device.platform,
        "addedAtMs": device.added_at_ms,
        "lastSeenAtMs": device.last_seen_at_ms,
        "revision": device.revision,
        "viewTrusted": device.view_trusted,
        "controlTrusted": device.control_trusted && device.control_auth_version >= 2,
        "revokedAtMs": device.revoked_at_ms,
        "localName": device.local_name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::share::device_identity::{device_id_from_public_key, verify_fields};
    use base64::Engine as _;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "ccflash-trust-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ))
    }

    fn peer(seed: u8, name: &str) -> PeerDescriptor {
        let key = ed25519_dalek::SigningKey::from_bytes(&[seed; 32]);
        let public_key = key.verifying_key().to_bytes();
        PeerDescriptor {
            device_id: device_id_from_public_key(&public_key),
            public_key: base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(public_key),
            control_code: control_code_from_public_key(&public_key),
            name: name.into(),
            platform: "macos".into(),
        }
    }

    #[test]
    fn trust_store_roundtrips_and_reloads() {
        let path = temp_path("roundtrip");
        let mut store = TrustedDeviceStore::load_path(path.clone()).expect("load");
        let peer = peer(7, "Office Mac");
        let added = store
            .add_or_update(peer.clone(), TrustLevel::View, 100)
            .expect("add")
            .clone();
        assert!(added.view_trusted);
        assert!(!added.control_trusted);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        drop(store);
        let reloaded = TrustedDeviceStore::load_path(path.clone()).expect("reload");
        assert_eq!(reloaded.active_count(), 1);
        assert_eq!(reloaded.revision(), 1);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn legacy_control_grant_is_reduced_to_view_on_load() {
        let path = temp_path("legacy-control");
        let mut store = TrustedDeviceStore::load_path(path.clone()).expect("load");
        let peer = peer(91, "Old peer");
        store.add_or_update(peer.clone(), TrustLevel::Control, 100).expect("add");
        let mut file: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
        file["devices"][0].as_object_mut().expect("device").remove("controlAuthVersion");
        std::fs::write(&path, serde_json::to_vec(&file).expect("encode")).expect("write");
        let reloaded = TrustedDeviceStore::load_path(path.clone()).expect("reload");
        assert_eq!(reloaded.peer_policy(&peer.device_id).expect("policy").level, TrustLevel::View);
        assert_eq!(reloaded.list_json(false)["devices"][0]["controlTrusted"], false);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn duplicate_id_with_different_key_is_rejected_before_lookup() {
        let path = temp_path("key-mismatch");
        let mut store = TrustedDeviceStore::load_path(path.clone()).expect("load");
        let peer = peer(8, "Mac");
        store
            .add_or_update(peer.clone(), TrustLevel::View, 100)
            .expect("add");
        let mut changed = peer;
        let other = ed25519_dalek::SigningKey::from_bytes(&[9; 32]);
        changed.public_key = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(other.verifying_key().to_bytes());
        let error = store
            .add_or_update(changed, TrustLevel::View, 101)
            .expect_err("must reject");
        assert_eq!(error.code, "trust-device-id-mismatch");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn revoked_device_cannot_be_silently_retrusted() {
        let path = temp_path("revoke");
        let mut store = TrustedDeviceStore::load_path(path.clone()).expect("load");
        let peer = peer(10, "Laptop");
        store
            .add_or_update(peer.clone(), TrustLevel::Control, 100)
            .expect("add");
        store.revoke(&peer.device_id, 200).expect("revoke");
        let error = store
            .add_or_update(peer, TrustLevel::View, 300)
            .expect_err("must stay revoked");
        assert_eq!(error.code, "trust-device-revoked");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn rename_keeps_local_name_across_reconnect_and_allows_clear() {
        let path = temp_path("rename");
        let mut store = TrustedDeviceStore::load_path(path.clone()).expect("load");
        let device = peer(14, "Laptop");
        store
            .add_or_update(device.clone(), TrustLevel::Control, 100)
            .expect("add");
        // 备注名落盘且 list 暴露 localName
        store.rename(&device.device_id, "  航坤的笔记本  ").expect("rename");
        let listed = store.list_json(false);
        assert_eq!(listed["devices"][0]["localName"], "航坤的笔记本");
        // 重连(同 id+公钥, 对方改了自报名): 自报 name 更新, local_name 备注不丢
        let mut renamed_peer = device.clone();
        renamed_peer.name = "对方自报的新名字".into();
        store
            .add_or_update(renamed_peer, TrustLevel::Control, 300)
            .expect("reconnect");
        let listed = store.list_json(false);
        assert_eq!(listed["devices"][0]["localName"], "航坤的笔记本");
        assert_eq!(listed["devices"][0]["name"], "对方自报的新名字");
        // 未知设备报错(用另一把公钥派生的合法格式 id)
        let unknown = peer(15, "Unknown");
        let error = store
            .rename(&unknown.device_id, "x")
            .expect_err("unknown");
        assert_eq!(error.code, "trust-device-not-found");
        // 空串清除备注(展示回退自报名)
        store.rename(&device.device_id, "   ").expect("clear");
        let listed = store.list_json(false);
        assert!(listed["devices"][0]["localName"].is_null());
        // 超长备注拒绝
        let error = store
            .rename(&device.device_id, &"长".repeat(41))
            .expect_err("too long");
        assert_eq!(error.code, "trust-name-too-long");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn revoked_state_and_fingerprint_are_exposed() {
        let path = temp_path("revoked-state");
        let mut store = TrustedDeviceStore::load_path(path.clone()).expect("load");
        let laptop = peer(12, "Laptop");
        store
            .add_or_update(laptop.clone(), TrustLevel::Control, 100)
            .expect("add");
        assert!(!store.is_revoked(&laptop.device_id));
        assert!(store.revoked_at_ms(&laptop.device_id).is_none());
        let listed = store.list_json(false);
        let fp = listed["devices"][0]["fingerprint"].as_str().unwrap_or_default();
        assert_eq!(fp.len(), 24);
        assert_eq!(fp.split('-').count(), 5);
        store.revoke(&laptop.device_id, 200).expect("revoke");
        assert!(store.is_revoked(&laptop.device_id));
        assert_eq!(store.revoked_at_ms(&laptop.device_id), Some(200));
        let listed = store.list_json(true);
        assert_eq!(listed["devices"][0]["revokedAtMs"], 200);
        // code 授权重连: 显式返回 restored=true 并恢复 Control 信任
        let restored = store
            .restore_and_add_or_update(laptop.clone(), TrustLevel::Control, 300)
            .expect("restore");
        assert!(restored);
        assert!(!store.is_revoked(&laptop.device_id));
        assert_eq!(store.last_seen_at_ms(&laptop.device_id), Some(300));
        assert_eq!(store.peer_policy(&laptop.device_id).expect("policy").level, TrustLevel::Control);
        // 未撤销设备的普通更新不误报 restored
        let fresh_peer = peer(13, "Phone");
        let restored = store
            .restore_and_add_or_update(fresh_peer.clone(), TrustLevel::View, 400)
            .expect("fresh add");
        assert!(!restored);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn trusted_descriptor_requires_signature_owned_key() {
        let peer = peer(11, "Mac");
        let public_key =
            super::super::device_identity::decode_public_key(&peer.public_key).expect("public key");
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&[11; 32]);
        let payload = [b"challenge".as_slice()];
        let signature = {
            use ed25519_dalek::Signer;
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
                signing_key
                    .sign(&super::super::device_identity::signing_payload(
                        b"pair-test",
                        &payload,
                    ))
                    .to_bytes(),
            )
        };
        verify_fields(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(public_key),
            b"pair-test",
            &payload,
            &signature,
        )
        .expect("signature");
    }
}

