use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{OnceLock, RwLock};

const CONFIG_FILE_NAME: &str = "share-relay-config.json";
const CONFIG_MAX_BYTES: u64 = 16 * 1024;
const MAX_ICE_URLS: usize = 16;
const MAX_SECRET_BYTES: usize = 4096;
const MAX_ICE_URL_BYTES: usize = 512;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RelayFileConfig {
    relay_url: String,
    public_url: String,
    host_token: String,
    #[serde(default)]
    stun_urls: Vec<String>,
    #[serde(default)]
    turn_urls: Vec<String>,
    #[serde(default)]
    turn_secret: Option<String>,
    #[serde(default)]
    turn_ttl_secs: Option<u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct RelayConfigError {
    pub(crate) code: &'static str,
    pub(crate) message: String,
}

impl RelayConfigError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RelaySettingsInput {
    relay_url: String,
    public_url: String,
    #[serde(default)]
    host_token: Option<String>,
    #[serde(default)]
    turn_secret: Option<String>,
    #[serde(default)]
    turn_ttl_secs: Option<u64>,
    #[serde(default)]
    stun_urls: Vec<String>,
    #[serde(default)]
    turn_urls: Vec<String>,
}

impl RelayFileConfig {
    fn validate(&self) -> Option<()> {
        if !valid_http_url(self.relay_url.trim())
            || !valid_http_url(self.public_url.trim())
            || self.host_token.trim().len() < 32
            || self.host_token.len() > MAX_SECRET_BYTES
            || self
                .turn_secret
                .as_ref()
                .is_some_and(|secret| secret.len() > MAX_SECRET_BYTES)
            || self.stun_urls.len() + self.turn_urls.len() > MAX_ICE_URLS
            || self
                .stun_urls
                .iter()
                .any(|value| !valid_ice_url(value, "stun"))
            || self
                .turn_urls
                .iter()
                .any(|value| !valid_ice_url(value, "turn"))
        {
            return None;
        }
        Some(())
    }
}

pub(crate) fn relay_url() -> Option<String> {
    env_value("CCFLASH_RELAY_URL").or_else(|| persisted().map(|config| config.relay_url))
}

pub(crate) fn public_url() -> Option<String> {
    env_value("CCFLASH_RELAY_PUBLIC_URL")
        .or_else(|| persisted().map(|config| config.public_url))
        .or_else(relay_url)
}

pub(crate) fn host_token() -> Option<String> {
    env_value("CCFLASH_RELAY_HOST_TOKEN").or_else(|| persisted().map(|config| config.host_token))
}

pub(crate) fn stun_urls() -> Vec<String> {
    if let Some(value) = env_value("CCFLASH_STUN_URLS") {
        return split_urls(&value);
    }
    persisted()
        .map(|config| config.stun_urls)
        .filter(|urls| !urls.is_empty())
        .unwrap_or_else(|| {
            DEFAULT_STUN_URLS
                .iter()
                .map(|value| (*value).into())
                .collect()
        })
}

// 2026-12-22 深检 P2-23: 修复悬空的 `pub(crate) ` 残留标记(若本文件未来被
// `mod relay_config;` 挂回编译树, 该残留会直接编译失败)。本文件当前为孤儿模块:
// 全仓库无 mod 声明、无调用方, 是否删除或接线(宿主侧 STUN/TURN 配置面)待产品决策。
pub(crate) fn turn_secret() -> Option<String> {
    env_value("CCFLASH_TURN_SECRET").or_else(|| persisted().and_then(|config| config.turn_secret))
}

pub(crate) fn turn_ttl_secs() -> Option<u64> {
    env_value("CCFLASH_TURN_TTL_SECS")
        .and_then(|value| value.parse().ok())
        .or_else(|| persisted().and_then(|config| config.turn_ttl_secs))
}

pub(crate) fn settings_view() -> Value {
    let environment_managed =
        env_value("CCFLASH_RELAY_URL").is_some() || env_value("CCFLASH_RELAY_HOST_TOKEN").is_some();
    let relay_url = relay_url().unwrap_or_default();
    let public_url = public_url().unwrap_or_else(|| relay_url.clone());
    let stun_urls = stun_urls();
    let turn_urls = turn_urls();
    let source = if environment_managed {
        "environment"
    } else if persisted().is_some() {
        "file"
    } else {
        "none"
    };
    json!({
        "ok": true,
        "available": true,
        "source": source,
        "environmentManaged": environment_managed,
        "relayUrl": relay_url,
        "publicUrl": public_url,
        "hostTokenConfigured": host_token().is_some(),
        "turnSecretConfigured": turn_secret().is_some(),
        "turnTtlSecs": turn_ttl_secs().unwrap_or(3600),
        "stunUrls": stun_urls,
        "turnUrls": turn_urls,
    })
}

/// 设置页的“刷新”需要以磁盘为准；运行期缓存只服务高频状态读取。
pub(crate) fn reload_from_disk() {
    replace_cache(load_persisted());
}

pub(crate) fn save_settings(value: Value) -> Result<Value, RelayConfigError> {
    let input = serde_json::from_value::<RelaySettingsInput>(value)
        .map_err(|_| RelayConfigError::new("relay-settings-invalid", "中继设置格式无效"))?;
    let existing = persisted();
    let relay_url = normalize_http_url(&input.relay_url, "relay-invalid", "中继地址无效")?;
    let public_url = if input.public_url.trim().is_empty() {
        relay_url.clone()
    } else {
        normalize_http_url(
            &input.public_url,
            "relay-public-invalid",
            "公网入口地址无效",
        )?
    };
    let host_token = input
        .host_token
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| existing.as_ref().map(|config| config.host_token.clone()))
        .or_else(|| env_value("CCFLASH_RELAY_HOST_TOKEN"))
        .ok_or_else(|| RelayConfigError::new("relay-token-missing", "请输入 Host Token"))?;
    if host_token.len() < 32 {
        return Err(RelayConfigError::new(
            "relay-token-invalid",
            "Host Token 至少需要 32 个字符",
        ));
    }
    if host_token.len() > MAX_SECRET_BYTES {
        return Err(RelayConfigError::new(
            "relay-token-invalid",
            "Host Token 超过长度上限",
        ));
    }
    let turn_secret = input
        .turn_secret
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            existing
                .as_ref()
                .and_then(|config| config.turn_secret.clone())
        })
        .or_else(|| env_value("CCFLASH_TURN_SECRET"));
    if turn_secret
        .as_ref()
        .is_some_and(|secret| secret.len() > MAX_SECRET_BYTES)
    {
        return Err(RelayConfigError::new(
            "relay-turn-secret-invalid",
            "TURN Secret 超过长度上限",
        ));
    }
    let stun_urls = normalize_ice_urls(input.stun_urls, "stun", "STUN 地址无效")?;
    let turn_urls = normalize_ice_urls(input.turn_urls, "turn", "TURN 地址无效")?;
    if stun_urls.len() + turn_urls.len() > MAX_ICE_URLS {
        return Err(RelayConfigError::new(
            "relay-ice-limit",
            "STUN/TURN 服务器总数不能超过 16 个",
        ));
    }
    let config = RelayFileConfig {
        relay_url,
        public_url,
        host_token,
        stun_urls,
        turn_urls,
        turn_secret,
        turn_ttl_secs: Some(input.turn_ttl_secs.unwrap_or(3600).clamp(300, 86_400)),
    };
    if config.validate().is_none() {
        return Err(RelayConfigError::new(
            "relay-settings-invalid",
            "中继设置校验失败",
        ));
    }
    let path = config_path()
        .ok_or_else(|| RelayConfigError::new("relay-path-unavailable", "无法定位中继配置目录"))?;
    let bytes = serde_json::to_vec_pretty(&config)
        .map_err(|_| RelayConfigError::new("relay-save-failed", "无法编码中继配置"))?;
    crate::server::write_secret_atomic(&path, &bytes).map_err(|error| {
        RelayConfigError::new("relay-save-failed", format!("保存配置失败: {error}"))
    })?;
    replace_cache(Some(config));
    Ok(settings_view())
}

pub(crate) fn reset_settings() -> Result<Value, RelayConfigError> {
    let path = config_path()
        .ok_or_else(|| RelayConfigError::new("relay-path-unavailable", "无法定位中继配置目录"))?;
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(RelayConfigError::new(
                "relay-reset-failed",
                format!("恢复默认失败: {error}"),
            ))
        }
    }
    replace_cache(None);
    Ok(settings_view())
}

fn persisted() -> Option<RelayFileConfig> {
    cache()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

fn cache() -> &'static RwLock<Option<RelayFileConfig>> {
    static CONFIG: OnceLock<RwLock<Option<RelayFileConfig>>> = OnceLock::new();
    CONFIG.get_or_init(|| RwLock::new(load_persisted()))
}

fn replace_cache(value: Option<RelayFileConfig>) {
    *cache()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = value;
}

fn load_persisted() -> Option<RelayFileConfig> {
    let path = config_path()?;
    load_file(&path).ok().flatten()
}

fn config_path() -> Option<std::path::PathBuf> {
    crate::server::ui_pref_dir().map(|dir| dir.join(CONFIG_FILE_NAME))
}

fn load_file(path: &std::path::Path) -> Result<Option<RelayFileConfig>, String> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    if !metadata.is_file() || metadata.len() > CONFIG_MAX_BYTES {
        return Err("relay config file is invalid".into());
    }
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let config =
        serde_json::from_slice::<RelayFileConfig>(&bytes).map_err(|error| error.to_string())?;
    Ok(config.validate().map(|_| config))
}

fn normalize_http_url(
    raw: &str,
    code: &'static str,
    message: &'static str,
) -> Result<String, RelayConfigError> {
    let value = raw.trim().trim_end_matches('/').to_string();
    if !valid_http_url(&value) {
        return Err(RelayConfigError::new(code, message));
    }
    Ok(value)
}

fn normalize_ice_urls(
    values: Vec<String>,
    scheme: &str,
    message: &'static str,
) -> Result<Vec<String>, RelayConfigError> {
    let mut normalized = Vec::new();
    for value in values {
        let value = value.trim().to_string();
        if value.is_empty() || normalized.contains(&value) {
            continue;
        }
        if value.len() > MAX_ICE_URL_BYTES {
            return Err(RelayConfigError::new("relay-ice-invalid", message));
        }
        if !valid_ice_url(&value, scheme) {
            return Err(RelayConfigError::new("relay-ice-invalid", message));
        }
        normalized.push(value);
        if normalized.len() > MAX_ICE_URLS {
            break;
        }
    }
    Ok(normalized)
}

fn valid_ice_url(value: &str, scheme: &str) -> bool {
    let Some(rest) = value.strip_prefix(&format!("{scheme}:")) else {
        return false;
    };
    let host_port = rest.split('?').next().unwrap_or_default();
    let Some((host, port)) = host_port.rsplit_once(':') else {
        return false;
    };
    !host.trim().is_empty()
        && !host.chars().any(char::is_whitespace)
        && port.parse::<u16>().is_ok_and(|port| port > 0)
}

fn split_urls(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn valid_http_url(value: &str) -> bool {
    reqwest::Url::parse(value).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some_and(|host| !host.is_empty())
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_config() -> RelayFileConfig {
        RelayFileConfig {
            relay_url: "http://62.234.52.102".into(),
            public_url: "http://62.234.52.102".into(),
            host_token: "a".repeat(48),
            stun_urls: vec!["stun:stun.example.com:3478".into()],
            turn_urls: vec!["turn:62.234.52.102:3478?transport=udp".into()],
            turn_secret: Some("b".repeat(48)),
            turn_ttl_secs: Some(3600),
        }
    }

    #[test]
    fn persisted_config_is_strictly_validated() {
        let path = std::env::temp_dir().join(format!(
            "ccflash-relay-config-{}-{}.json",
            std::process::id(),
            super::super::model::unix_ms()
        ));
        let valid = valid_config();
        std::fs::write(&path, serde_json::to_vec(&valid).expect("json")).expect("write");
        assert!(load_file(&path).expect("load").is_some());
        let mut invalid = valid;
        invalid.relay_url = "file:///tmp/relay".into();
        std::fs::write(&path, serde_json::to_vec(&invalid).expect("json")).expect("write");
        assert!(load_file(&path).expect("load").is_none());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn legacy_config_without_stun_urls_remains_readable() {
        let path = std::env::temp_dir().join(format!(
            "ccflash-relay-legacy-{}-{}.json",
            std::process::id(),
            super::super::model::unix_ms()
        ));
        let legacy = json!({
            "relayUrl": "http://62.234.52.102",
            "publicUrl": "http://62.234.52.102",
            "hostToken": "a".repeat(48),
            "turnUrls": ["turn:62.234.52.102:3478?transport=udp"],
            "turnSecret": "b".repeat(48),
            "turnTtlSecs": 3600
        });
        std::fs::write(&path, serde_json::to_vec(&legacy).expect("json")).expect("write");
        assert!(load_file(&path).expect("load").is_some());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn ice_url_validation_accepts_stun_turn_and_rejects_bad_values() {
        assert!(valid_ice_url("stun:stun.l.google.com:19302", "stun"));
        assert!(valid_ice_url(
            "turn:62.234.52.102:3478?transport=udp",
            "turn"
        ));
        assert!(!valid_ice_url("http://62.234.52.102", "turn"));
        assert!(!valid_ice_url("turn:host-only", "turn"));
    }
}

