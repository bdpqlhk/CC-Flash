use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroize;

const IDENTITY_SCHEMA_VERSION: u8 = 1;
const IDENTITY_FILE_NAME: &str = "remote-device-identity-v1.json";
#[cfg(any(target_os = "macos", target_os = "linux", test))]
const IDENTITY_SECRET_FILE_NAME: &str = "remote-device-secret-v1";
const IDENTITY_FILE_MAX_BYTES: u64 = 16 * 1024;
const KEYRING_SERVICE: &str = "com.ccflash.app.remote-device.v1";
const KEYRING_ACCOUNT: &str = "ed25519-signing-key-v1";
const KEY_PROVIDER: &str = "os-keyring";
const DEVICE_ID_DOMAIN: &[u8] = b"CCFLASH-DEVICE-ID-V1\0";
const SIGNATURE_DOMAIN: &[u8] = b"CCFLASH-DEVICE-SIGNATURE-V1\0";
/// 人工核对用短指纹的域分隔前缀: 与 deviceId/controlCode 派生完全独立, 避免
/// 同一哈希在不同语义下被复用。指纹只由公开 Ed25519 公钥派生, 不含秘密。
const DEVICE_FINGERPRINT_DOMAIN: &[u8] = b"CCFLASH-DEVICE-FINGERPRINT-V1\0";
const DEVICE_FINGERPRINT_BYTES: usize = 10; // 80 bit → 20 hex, 分组 4 位共 5 组

#[derive(Clone, Debug)]
pub(crate) struct DeviceIdentityError {
    pub(crate) code: &'static str,
    pub(crate) message: String,
}

impl DeviceIdentityError {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeviceMetadata {
    schema_version: u8,
    device_id: String,
    public_key: String,
    control_code: String,
    created_at_ms: u64,
    key_provider: String,
}

pub(crate) struct DeviceIdentity {
    metadata: DeviceMetadata,
    signing_key: SigningKey,
    access_code: String,
}

impl DeviceIdentity {
    pub(crate) fn device_id(&self) -> &str {
        &self.metadata.device_id
    }

    pub(crate) fn public_key(&self) -> &str {
        &self.metadata.public_key
    }

    pub(crate) fn control_code(&self) -> &str {
        &self.metadata.control_code
    }

    /// 本机展示的连接授权码。公开设备描述中的 control_code 只作身份字段。
    pub(crate) fn access_code(&self) -> &str {
        &self.access_code
    }

    pub(crate) fn sign_fields(&self, domain: &[u8], fields: &[&[u8]]) -> String {
        let payload = signing_payload(domain, fields);
        let signature = self.signing_key.sign(&payload);
        URL_SAFE_NO_PAD.encode(signature.to_bytes())
    }
}

#[cfg(test)]
impl DeviceIdentity {
    pub(crate) fn from_test_seed(seed: u8) -> Self {
        let signing_key = SigningKey::from_bytes(&[seed; 32]);
        let metadata = new_metadata(&signing_key).expect("test metadata");
        let access_code = access_code_from_secret(&signing_key);
        Self {
            metadata,
            signing_key,
            access_code,
        }
    }
}

pub(crate) trait SecretStore: Send + Sync {
    fn load(&self) -> Result<Option<Vec<u8>>, DeviceIdentityError>;
    fn store(&self, secret: &[u8]) -> Result<(), DeviceIdentityError>;
}

struct KeyringSecretStore;

impl SecretStore for KeyringSecretStore {
    fn load(&self) -> Result<Option<Vec<u8>>, DeviceIdentityError> {
        let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT).map_err(|error| {
            DeviceIdentityError::new(
                "identity-keyring-unavailable",
                format!("无法打开系统安全存储: {error}"),
            )
        })?;
        match entry.get_secret() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(DeviceIdentityError::new(
                "identity-keyring-read-failed",
                format!("无法读取设备私钥: {error}"),
            )),
        }
    }

    fn store(&self, secret: &[u8]) -> Result<(), DeviceIdentityError> {
        let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT).map_err(|error| {
            DeviceIdentityError::new(
                "identity-keyring-unavailable",
                format!("无法打开系统安全存储: {error}"),
            )
        })?;
        entry.set_secret(secret).map_err(|error| {
            DeviceIdentityError::new(
                "identity-keyring-write-failed",
                format!("无法保存设备私钥: {error}"),
            )
        })
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
pub(crate) struct FileSecretStore {
    pub(crate) path: PathBuf,
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
impl SecretStore for FileSecretStore {
    fn load(&self) -> Result<Option<Vec<u8>>, DeviceIdentityError> {
        let metadata = match fs::metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(DeviceIdentityError::new(
                    "identity-secret-read-failed",
                    format!("无法读取设备私钥文件: {error}"),
                ))
            }
        };
        if !metadata.is_file() || metadata.len() != 32 {
            return Err(DeviceIdentityError::new(
                "identity-secret-invalid",
                "设备私钥文件类型或长度无效",
            ));
        }
        let secret = fs::read(&self.path).map_err(|error| {
            DeviceIdentityError::new(
                "identity-secret-read-failed",
                format!("无法读取设备私钥文件: {error}"),
            )
        })?;
        if secret.len() != 32 {
            return Err(DeviceIdentityError::new(
                "identity-secret-invalid",
                "设备私钥文件长度必须为 32 字节",
            ));
        }
        Ok(Some(secret))
    }

    fn store(&self, secret: &[u8]) -> Result<(), DeviceIdentityError> {
        if secret.len() != 32 {
            return Err(DeviceIdentityError::new(
                "identity-secret-invalid",
                "设备私钥长度必须为 32 字节",
            ));
        }
        crate::server::write_secret_atomic(&self.path, secret).map_err(|error| {
            DeviceIdentityError::new(
                "identity-secret-write-failed",
                format!("无法保存设备私钥文件: {error}"),
            )
        })
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
struct MigratingSecretStore {
    file: FileSecretStore,
    keyring: KeyringSecretStore,
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
impl SecretStore for MigratingSecretStore {
    fn load(&self) -> Result<Option<Vec<u8>>, DeviceIdentityError> {
        if let Some(secret) = self.file.load()? {
            return Ok(Some(secret));
        }
        let Some(secret) = self.keyring.load()? else {
            return Ok(None);
        };
        self.file.store(&secret)?;
        Ok(Some(secret))
    }

    fn store(&self, secret: &[u8]) -> Result<(), DeviceIdentityError> {
        self.file.store(secret)
    }
}

pub(crate) fn identity_path() -> Option<PathBuf> {
    crate::server::ui_pref_dir().map(|dir| dir.join(IDENTITY_FILE_NAME))
}

pub(crate) fn public_identity_status() -> Result<serde_json::Value, DeviceIdentityError> {
    let identity = load_shared_identity()?;
    let mut status = metadata_status(&identity.metadata, 0, 0);
    status["controlCode"] = serde_json::Value::String(identity.access_code().into());
    Ok(status)
}

pub(crate) fn load_shared_identity() -> Result<Arc<DeviceIdentity>, DeviceIdentityError> {
    static CACHE: OnceLock<Mutex<Option<Arc<DeviceIdentity>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(identity) = guard.as_ref() {
        return Ok(identity.clone());
    }
    let path = identity_path().ok_or_else(|| {
        DeviceIdentityError::new(
            "identity-path-unavailable",
            "当前平台无法确定设备身份配置目录",
        )
    })?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let store = MigratingSecretStore {
        file: FileSecretStore {
            path: path.with_file_name(IDENTITY_SECRET_FILE_NAME),
        },
        keyring: KeyringSecretStore,
    };
    #[cfg(target_os = "windows")]
    let store = KeyringSecretStore;
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    let store = KeyringSecretStore;
    let identity = Arc::new(load_or_create(&path, &store)?);
    *guard = Some(identity.clone());
    Ok(identity)
}

pub(crate) fn load_or_create(
    path: &Path,
    secret_store: &dyn SecretStore,
) -> Result<DeviceIdentity, DeviceIdentityError> {
    let stored_metadata = read_metadata(path)?;
    let stored_secret = secret_store.load()?;
    let (metadata, signing_key) = match (stored_metadata, stored_secret) {
        (Some(metadata), Some(mut secret)) => {
            validate_metadata_shape(&metadata)?;
            let signing_key = signing_key_from_secret(&secret)?;
            secret.zeroize();
            validate_metadata_matches_key(&metadata, &signing_key)?;
            (metadata, signing_key)
        }
        (Some(_), None) => {
            return Err(DeviceIdentityError::new(
                "identity-key-missing",
                "设备身份文件存在，但系统安全存储中的私钥已丢失；已停止自动重建身份",
            ))
        }
        (None, Some(mut secret)) => {
            let signing_key = signing_key_from_secret(&secret)?;
            secret.zeroize();
            let metadata = new_metadata(&signing_key)?;
            write_metadata(path, &metadata)?;
            (metadata, signing_key)
        }
        (None, None) => {
            let mut secret = [0u8; 32];
            secure_random(&mut secret)?;
            let signing_key = SigningKey::from_bytes(&secret);
            let store_result = secret_store.store(&secret);
            secret.zeroize();
            store_result?;
            let metadata = new_metadata(&signing_key)?;
            // 元数据写失败时私钥仍可被下次启动重新读取并重建身份，不能继续使用半初始化状态。
            write_metadata(path, &metadata)?;
            (metadata, signing_key)
        }
    };
    let access_code = access_code_from_secret(&signing_key);
    Ok(DeviceIdentity {
        metadata,
        signing_key,
        access_code,
    })
}

fn access_code_from_secret(signing_key: &SigningKey) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"CCFLASH-PRIVATE-ACCESS-CODE-V1\0");
    hasher.update(signing_key.to_bytes());
    let digest = hasher.finalize();
    let value = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
    let mut code = 100_000 + value % 900_000;
    if code.to_string() == control_code_from_public_key(&signing_key.verifying_key().to_bytes()) {
        code = 100_000 + (code - 100_000 + 1) % 900_000;
    }
    code.to_string()
}

fn new_metadata(signing_key: &SigningKey) -> Result<DeviceMetadata, DeviceIdentityError> {
    let public_key = signing_key.verifying_key().to_bytes();
    Ok(DeviceMetadata {
        schema_version: IDENTITY_SCHEMA_VERSION,
        device_id: device_id_from_public_key(&public_key),
        public_key: URL_SAFE_NO_PAD.encode(public_key),
        control_code: control_code_from_public_key(&public_key),
        created_at_ms: unix_ms(),
        key_provider: KEY_PROVIDER.into(),
    })
}

fn metadata_status(
    metadata: &DeviceMetadata,
    trusted_devices: usize,
    trust_revision: u64,
) -> serde_json::Value {
    serde_json::json!({
        "available": true,
        "schemaVersion": metadata.schema_version,
        "deviceId": metadata.device_id,
        "publicKey": metadata.public_key,
        "controlCode": metadata.control_code,
        "fingerprint": fingerprint_from_public_key_str(&metadata.public_key).unwrap_or_default(),
        "createdAtMs": metadata.created_at_ms,
        "keyProvider": metadata.key_provider,
        "trustedDevices": trusted_devices,
        "trustRevision": trust_revision,
    })
}

fn read_metadata(path: &Path) -> Result<Option<DeviceMetadata>, DeviceIdentityError> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(DeviceIdentityError::new(
                "identity-metadata-read-failed",
                format!("无法读取设备身份文件: {error}"),
            ))
        }
    };
    if !metadata.is_file() || metadata.len() > IDENTITY_FILE_MAX_BYTES {
        return Err(DeviceIdentityError::new(
            "identity-metadata-invalid",
            "设备身份文件类型或大小无效",
        ));
    }
    let bytes = fs::read(path).map_err(|error| {
        DeviceIdentityError::new(
            "identity-metadata-read-failed",
            format!("无法读取设备身份文件: {error}"),
        )
    })?;
    let parsed = serde_json::from_slice::<DeviceMetadata>(&bytes).map_err(|error| {
        DeviceIdentityError::new(
            "identity-metadata-invalid",
            format!("设备身份文件格式无效: {error}"),
        )
    })?;
    Ok(Some(parsed))
}

fn write_metadata(path: &Path, metadata: &DeviceMetadata) -> Result<(), DeviceIdentityError> {
    let bytes = serde_json::to_vec_pretty(metadata).map_err(|error| {
        DeviceIdentityError::new(
            "identity-metadata-encode-failed",
            format!("无法编码设备身份: {error}"),
        )
    })?;
    crate::server::write_secret_atomic(path, &bytes).map_err(|error| {
        DeviceIdentityError::new(
            "identity-metadata-write-failed",
            format!("无法保存设备身份: {error}"),
        )
    })
}

fn signing_key_from_secret(secret: &[u8]) -> Result<SigningKey, DeviceIdentityError> {
    let secret: [u8; 32] = secret.try_into().map_err(|_| {
        DeviceIdentityError::new("identity-key-invalid", "系统安全存储中的设备私钥长度无效")
    })?;
    Ok(SigningKey::from_bytes(&secret))
}

fn validate_metadata_shape(metadata: &DeviceMetadata) -> Result<(), DeviceIdentityError> {
    if metadata.schema_version != IDENTITY_SCHEMA_VERSION {
        return Err(DeviceIdentityError::new(
            "identity-schema-unsupported",
            "设备身份文件版本不受支持",
        ));
    }
    if metadata.key_provider != KEY_PROVIDER {
        return Err(DeviceIdentityError::new(
            "identity-provider-invalid",
            "设备身份私钥存储类型无效",
        ));
    }
    if !valid_device_id(&metadata.device_id) {
        return Err(DeviceIdentityError::new(
            "identity-device-id-invalid",
            "设备 ID 格式无效",
        ));
    }
    if !valid_control_code(&metadata.control_code) {
        return Err(DeviceIdentityError::new(
            "identity-control-code-invalid",
            "设备控制码格式无效",
        ));
    }
    let public_key = decode_public_key(&metadata.public_key)?;
    if metadata.device_id != device_id_from_public_key(&public_key) {
        return Err(DeviceIdentityError::new(
            "identity-device-id-mismatch",
            "设备 ID 与公钥不匹配",
        ));
    }
    if metadata.control_code != control_code_from_public_key(&public_key) {
        return Err(DeviceIdentityError::new(
            "identity-control-code-mismatch",
            "设备控制码与公钥不匹配",
        ));
    }
    Ok(())
}

fn validate_metadata_matches_key(
    metadata: &DeviceMetadata,
    signing_key: &SigningKey,
) -> Result<(), DeviceIdentityError> {
    let expected = URL_SAFE_NO_PAD.encode(signing_key.verifying_key().to_bytes());
    if metadata.public_key != expected {
        return Err(DeviceIdentityError::new(
            "identity-key-mismatch",
            "设备身份公钥与系统安全存储中的私钥不匹配",
        ));
    }
    Ok(())
}

pub(crate) fn device_id_from_public_key(public_key: &[u8; 32]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(DEVICE_ID_DOMAIN);
    hasher.update(public_key);
    let digest = hasher.finalize();
    format!("dev_{}", URL_SAFE_NO_PAD.encode(&digest[..20]))
}

pub(crate) fn control_code_from_public_key(public_key: &[u8; 32]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"CCFLASH-CONTROL-CODE-V1\0");
    hasher.update(public_key);
    let digest = hasher.finalize();
    let value = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
    (100_000 + value % 900_000).to_string()
}

/// 由 Ed25519 公钥派生人工核对短指纹(非秘密, 可与对方屏幕逐组比对)。
/// 域分隔哈希: SHA-256("CCFLASH-DEVICE-FINGERPRINT-V1\0" || public_key) 取前 10 字节,
/// 输出 `XXXX-XXXX-XXXX-XXXX-XXXX`(大写十六进制)。
pub(crate) fn fingerprint_from_public_key(public_key: &[u8; 32]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(DEVICE_FINGERPRINT_DOMAIN);
    hasher.update(public_key);
    let digest = hasher.finalize();
    let hex = digest[..DEVICE_FINGERPRINT_BYTES]
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<String>();
    hex.as_bytes()
        .chunks(4)
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("-")
}

pub(crate) fn fingerprint_from_public_key_str(
    public_key: &str,
) -> Result<String, DeviceIdentityError> {
    let bytes = decode_public_key(public_key)?;
    Ok(fingerprint_from_public_key(&bytes))
}

pub(crate) fn valid_device_id(value: &str) -> bool {
    let Some(encoded) = value.strip_prefix("dev_") else {
        return false;
    };
    encoded.len() == 27
        && encoded
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(crate) fn decode_public_key(value: &str) -> Result<[u8; 32], DeviceIdentityError> {
    let bytes = URL_SAFE_NO_PAD.decode(value).map_err(|_| {
        DeviceIdentityError::new("identity-public-key-invalid", "设备公钥不是合法 Base64URL")
    })?;
    bytes.try_into().map_err(|_| {
        DeviceIdentityError::new("identity-public-key-invalid", "设备公钥长度必须为 32 字节")
    })
}

pub(crate) fn verify_fields(
    public_key: &str,
    domain: &[u8],
    fields: &[&[u8]],
    signature: &str,
) -> Result<(), DeviceIdentityError> {
    let public_key = decode_public_key(public_key)?;
    let verifying_key = VerifyingKey::from_bytes(&public_key).map_err(|_| {
        DeviceIdentityError::new(
            "identity-public-key-invalid",
            "设备公钥不是合法 Ed25519 公钥",
        )
    })?;
    let signature = URL_SAFE_NO_PAD.decode(signature).map_err(|_| {
        DeviceIdentityError::new("identity-signature-invalid", "设备签名不是合法 Base64URL")
    })?;
    let signature: [u8; 64] = signature.try_into().map_err(|_| {
        DeviceIdentityError::new("identity-signature-invalid", "设备签名长度必须为 64 字节")
    })?;
    let signature = Signature::from_bytes(&signature);
    verifying_key
        .verify_strict(&signing_payload(domain, fields), &signature)
        .map_err(|_| {
            DeviceIdentityError::new("identity-signature-verification-failed", "设备签名验证失败")
        })
}

pub(crate) fn signing_payload(domain: &[u8], fields: &[&[u8]]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(
        SIGNATURE_DOMAIN.len()
            + domain.len()
            + fields.iter().map(|field| 4 + field.len()).sum::<usize>(),
    );
    payload.extend_from_slice(SIGNATURE_DOMAIN);
    payload.extend_from_slice(&(domain.len() as u32).to_be_bytes());
    payload.extend_from_slice(domain);
    for field in fields {
        payload.extend_from_slice(&(field.len() as u32).to_be_bytes());
        payload.extend_from_slice(field);
    }
    payload
}

pub(crate) fn valid_control_code(value: &str) -> bool {
    value.len() == 6 && value.bytes().all(|byte| byte.is_ascii_digit()) && value != "000000"
}

pub(crate) fn is_unsafe_display_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{061c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
        )
}

pub(crate) fn generate_control_code() -> String {
    const SPAN: u32 = 900_000;
    const LIMIT: u32 = (u32::MAX / SPAN) * SPAN;
    loop {
        let mut bytes = [0u8; 4];
        crate::server::fill_random(&mut bytes);
        let value = u32::from_be_bytes(bytes);
        if value < LIMIT {
            return (100_000 + value % SPAN).to_string();
        }
    }
}

pub(crate) fn secure_random(bytes: &mut [u8]) -> Result<(), DeviceIdentityError> {
    getrandom::getrandom(bytes).map_err(|error| {
        DeviceIdentityError::new(
            "identity-entropy-unavailable",
            format!("系统安全随机源不可用: {error}"),
        )
    })
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct MemorySecretStore {
        secret: Mutex<Option<Vec<u8>>>,
    }

    impl SecretStore for MemorySecretStore {
        fn load(&self) -> Result<Option<Vec<u8>>, DeviceIdentityError> {
            Ok(self
                .secret
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone())
        }

        fn store(&self, secret: &[u8]) -> Result<(), DeviceIdentityError> {
            *self
                .secret
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(secret.to_vec());
            Ok(())
        }
    }

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "ccflash-device-{name}-{}-{}",
            std::process::id(),
            unix_ms()
        ))
    }

    #[test]
    fn identity_is_stable_across_reloads() {
        let path = temp_path("stable");
        let store = MemorySecretStore::default();
        let first = load_or_create(&path, &store).expect("first identity");
        let second = load_or_create(&path, &store).expect("reload identity");
        assert_eq!(first.device_id(), second.device_id());
        assert_eq!(first.public_key(), second.public_key());
        assert_eq!(first.control_code(), second.control_code());
        assert!(valid_device_id(first.device_id()));
        assert!(valid_control_code(first.control_code()));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn file_secret_store_roundtrips_with_private_permissions() {
        let path = temp_path("secret");
        let store = FileSecretStore { path: path.clone() };
        let secret = [17u8; 32];
        store.store(&secret).expect("store secret");
        assert_eq!(store.load().expect("load secret"), Some(secret.to_vec()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path)
                .expect("secret metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = fs::remove_file(path);
    }

    #[test]
    fn metadata_status_exposes_control_code_without_private_key() {
        let path = temp_path("public-status");
        let store = MemorySecretStore::default();
        load_or_create(&path, &store).expect("identity");
        let metadata = read_metadata(&path).expect("metadata").expect("exists");
        let status = metadata_status(&metadata, 2, 7);
        assert_eq!(status["available"], true);
        assert_eq!(status["controlCode"], metadata.control_code);
        assert_eq!(status["trustedDevices"], 2);
        assert_eq!(status["trustRevision"], 7);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn missing_key_never_rotates_existing_identity() {
        let path = temp_path("missing-key");
        let store = MemorySecretStore::default();
        let first = load_or_create(&path, &store).expect("first identity");
        let device_id = first.device_id().to_string();
        *store
            .secret
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        let error = match load_or_create(&path, &store) {
            Ok(_) => panic!("missing key must fail"),
            Err(error) => error,
        };
        assert_eq!(error.code, "identity-key-missing");
        let metadata = read_metadata(&path).expect("metadata").expect("exists");
        assert_eq!(metadata.device_id, device_id);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn signatures_are_domain_separated_and_tamper_evident() {
        let path = temp_path("signature");
        let store = MemorySecretStore::default();
        let identity = load_or_create(&path, &store).expect("identity");
        let fields = [b"pairing-id".as_slice(), b"challenge".as_slice()];
        let signature = identity.sign_fields(b"pair-domain", &fields);
        verify_fields(identity.public_key(), b"pair-domain", &fields, &signature)
            .expect("valid signature");
        assert!(
            verify_fields(identity.public_key(), b"other-domain", &fields, &signature).is_err()
        );
        let tampered = [b"pairing-id".as_slice(), b"tampered".as_slice()];
        assert!(
            verify_fields(identity.public_key(), b"pair-domain", &tampered, &signature).is_err()
        );
        let _ = fs::remove_file(path);
    }

    #[test]
    fn short_fingerprint_is_domain_separated_and_stable() {
        let key_a = [7u8; 32];
        let key_b = [8u8; 32];
        let fp_a = fingerprint_from_public_key(&key_a);
        assert_eq!(fp_a, fingerprint_from_public_key(&key_a));
        assert_ne!(fp_a, fingerprint_from_public_key(&key_b));
        // 5 组 × 4 位大写十六进制, 与 deviceId(dev_…) / 控制码(6 位数字)形态区分明显
        assert_eq!(fp_a.len(), 24);
        assert_eq!(fp_a.split('-').count(), 5);
        assert!(fp_a
            .bytes()
            .all(|b| b == b'-' || b.is_ascii_digit() || (b'A'..=b'F').contains(&b)));
        assert!(!fp_a.starts_with("dev_") && !valid_device_id(&fp_a));
        // 与 deviceId 派生使用不同域: 同一公钥的指纹不等于 deviceId 的哈希前缀
        let encoded = URL_SAFE_NO_PAD.encode(key_a);
        assert_eq!(
            fingerprint_from_public_key_str(&encoded).expect("valid key"),
            fp_a
        );
    }

    #[test]
    fn control_code_and_device_id_validation_are_strict() {
        assert!(valid_control_code("100000"));
        assert!(valid_control_code("999999"));
        assert!(!valid_control_code("000000"));
        assert!(!valid_control_code("12345"));
        assert!(!valid_control_code("12345a"));
        assert!(!valid_device_id("dev_short"));
        assert!(!valid_device_id("device_abcdefghijklmnopqrstuvwxyz"));
        let public_key = [42u8; 32];
        let code = control_code_from_public_key(&public_key);
        assert_eq!(code, control_code_from_public_key(&public_key));
        assert!(valid_control_code(&code));
        assert!(is_unsafe_display_char('\u{202e}'));
        assert!(is_unsafe_display_char('\u{2066}'));
        assert!(is_unsafe_display_char('\u{200b}'));
        assert!(!is_unsafe_display_char('A'));
    }

    #[test]
    #[ignore = "writes and removes a temporary credential in the OS keychain"]
    fn os_keyring_roundtrip() {
        let service = format!(
            "com.ccflash.app.device-identity-test.{}.{}",
            std::process::id(),
            unix_ms()
        );
        let entry = keyring::Entry::new(&service, "roundtrip").expect("keyring entry");
        let secret = b"ccflash-ed25519-keyring-roundtrip";
        entry.set_secret(secret).expect("set keyring secret");
        assert_eq!(entry.get_secret().expect("get keyring secret"), secret);
        entry.delete_credential().expect("delete keyring secret");
        assert!(matches!(entry.get_secret(), Err(keyring::Error::NoEntry)));
    }
}

