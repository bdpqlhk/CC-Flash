//! 云端 Key 代理(cloud-proxy)客户端配置: 本机没有百度/讯飞凭据时的显式回退。
//!
//! 客户端只持有服务基址与访问令牌, 绝不配置上游 Key:
//!   CCFLASH_RELAY_URL          服务基址(http/https, 可带路径前缀, 如 https://cloud.example.com)
//!   CCFLASH_RELAY_HOST_TOKEN   访问令牌(≥32 字符; 与服务端 CCFLASH_CLOUD_TOKEN 同一值)
//!
//! 本地凭据始终优先: 只要本机存在任一上游凭证就直连官方接口, 不会走这里。
//! 任一变量缺失/非法即视为未配置(返回 None), 错误信息不包含令牌原文。

use reqwest::Url;

pub(crate) const RELAY_URL_ENV: &str = "CCFLASH_RELAY_URL";
pub(crate) const RELAY_TOKEN_ENV: &str = "CCFLASH_RELAY_HOST_TOKEN";
pub(crate) const OCR_PATH: &str = "/cloud/ocr";
pub(crate) const IFLYTEK_PATH: &str = "/cloud/iflytek";
pub(crate) const MIN_TOKEN_LEN: usize = 32;
pub(crate) const MAX_TOKEN_LEN: usize = 4096;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CloudProxyConfig {
    /// 规范化后的基址: 无尾斜杠(保留路径前缀), 如 `https://cloud.example.com[/ccflash]`。
    base_url: String,
    token: String,
}

impl std::fmt::Debug for CloudProxyConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 令牌不进日志/panic 输出
        f.debug_struct("CloudProxyConfig")
            .field("base_url", &self.base_url)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl CloudProxyConfig {
    /// 校验并规范化基址:
    /// - 只允许 http/https, 必须有主机名;
    /// - 拒绝 userinfo / query / fragment(避免令牌或参数混进基址);
    /// - 去尾斜杠, 保留路径前缀(如 `https://example.com/ccflash/` → `.../ccflash`)。
    pub(crate) fn parse_base_url(raw: &str) -> Result<String, String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err("云端代理基址为空".to_string());
        }
        let mut url = Url::parse(raw).map_err(|e| format!("云端代理基址无效: {e}"))?;
        match url.scheme() {
            "http" | "https" => {}
            other => return Err(format!("云端代理基址只支持 http/https，收到 {other}")),
        }
        if url.host_str().map(|h| h.is_empty()).unwrap_or(true) {
            return Err("云端代理基址缺少主机名".to_string());
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err("云端代理基址不允许包含用户名或密码".to_string());
        }
        if url.query().is_some() {
            return Err("云端代理基址不允许包含查询参数(?…)".to_string());
        }
        if url.fragment().is_some() {
            return Err("云端代理基址不允许包含片段(#…)".to_string());
        }
        let path = url.path().trim_end_matches('/').to_string();
        if path.is_empty() {
            url.set_path("/");
        } else {
            url.set_path(&path);
        }
        let normalized = url.as_str().trim_end_matches('/').to_string();
        if normalized.is_empty() {
            return Err("云端代理基址无效".to_string());
        }
        Ok(normalized)
    }

    /// 校验访问令牌: 32..=4096 个可见 ASCII 字符(HTTP 头安全, 无空白/控制字符)。
    pub(crate) fn validate_token(raw: &str) -> Result<String, String> {
        let token = raw.trim();
        if token.len() < MIN_TOKEN_LEN {
            return Err(format!("访问令牌长度不足(至少 {MIN_TOKEN_LEN} 字符)"));
        }
        if token.len() > MAX_TOKEN_LEN {
            return Err(format!("访问令牌过长(上限 {MAX_TOKEN_LEN} 字符)"));
        }
        if !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("访问令牌包含空白、控制字符或非 ASCII 字符".to_string());
        }
        Ok(token.to_string())
    }

    pub(crate) fn from_parts(base_url: &str, token: &str) -> Result<Self, String> {
        Ok(Self {
            base_url: Self::parse_base_url(base_url)?,
            token: Self::validate_token(token)?,
        })
    }

    /// 从进程环境读取; 任一变量缺失/非法都返回 None(不 panic, 不打印令牌)。
    pub(crate) fn from_env() -> Option<Self> {
        let base = std::env::var(RELAY_URL_ENV).ok()?;
        let token = std::env::var(RELAY_TOKEN_ENV).ok()?;
        Self::from_parts(&base, &token).ok()
    }

    pub(crate) fn token(&self) -> &str {
        &self.token
    }

    /// 云端 HTTP 端点: `{base}{path}`(path 以 `/` 开头)。
    pub(crate) fn http_url(&self, path: &str) -> Result<Url, String> {
        if !path.starts_with('/') {
            return Err("云端代理端点路径必须以 / 开头".to_string());
        }
        Url::parse(&format!("{}{}", self.base_url, path))
            .map_err(|e| format!("云端代理地址无效: {e}"))
    }

    /// 云端 WebSocket 端点: http→ws, https→wss, 保留主机、端口与路径前缀。
    pub(crate) fn ws_url(&self, path: &str) -> Result<Url, String> {
        let mut url = self.http_url(path)?;
        let scheme = match url.scheme() {
            "https" => "wss",
            "http" => "ws",
            other => return Err(format!("云端代理基址协议不支持 WebSocket: {other}")),
        };
        url.set_scheme(scheme)
            .map_err(|_| "云端代理 WebSocket 地址转换失败".to_string())?;
        Ok(url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(ch: char, len: usize) -> String {
        std::iter::repeat(ch).take(len).collect()
    }

    #[test]
    fn base_url_normalizes_trailing_slash_and_keeps_prefix() {
        assert_eq!(
            CloudProxyConfig::parse_base_url("https://cloud.example.com/").unwrap(),
            "https://cloud.example.com"
        );
        assert_eq!(
            CloudProxyConfig::parse_base_url("https://cloud.example.com").unwrap(),
            "https://cloud.example.com"
        );
        assert_eq!(
            CloudProxyConfig::parse_base_url("  http://62.234.52.102:8787/ccflash///  ").unwrap(),
            "http://62.234.52.102:8787/ccflash"
        );
        assert_eq!(
            CloudProxyConfig::parse_base_url("http://[2001:db8::1]:8787/prefix/").unwrap(),
            "http://[2001:db8::1]:8787/prefix"
        );
    }

    #[test]
    fn base_url_rejects_unsupported_or_ambiguous_forms() {
        for (raw, needle) in [
            ("", "为空"),
            ("cloud.example.com", "无效"),
            ("ftp://cloud.example.com", "http/https"),
            ("ws://cloud.example.com", "http/https"),
            ("https://user:pass@cloud.example.com", "用户名或密码"),
            ("https://user@cloud.example.com", "用户名或密码"),
            ("https://cloud.example.com/?x=1", "查询参数"),
            ("https://cloud.example.com/path?a=b", "查询参数"),
            ("https://cloud.example.com/#frag", "片段"),
            ("https://cloud.example.com/#", "片段"),
        ] {
            let err = CloudProxyConfig::parse_base_url(raw).unwrap_err();
            assert!(err.contains(needle), "raw={raw:?} err={err}");
        }
    }

    #[test]
    fn endpoints_derive_from_base_and_prefix() {
        let cfg = CloudProxyConfig::from_parts(
            "https://cloud.example.com/ccflash/",
            &token('a', MIN_TOKEN_LEN),
        )
        .unwrap();
        assert_eq!(
            cfg.http_url(OCR_PATH).unwrap().as_str(),
            "https://cloud.example.com/ccflash/cloud/ocr"
        );
        assert_eq!(
            cfg.ws_url(IFLYTEK_PATH).unwrap().as_str(),
            "wss://cloud.example.com/ccflash/cloud/iflytek"
        );

        let plain = CloudProxyConfig::from_parts(
            "http://127.0.0.1:8787",
            &token('b', MIN_TOKEN_LEN + 4),
        )
        .unwrap();
        assert_eq!(
            plain.http_url(OCR_PATH).unwrap().as_str(),
            "http://127.0.0.1:8787/cloud/ocr"
        );
        assert_eq!(
            plain.ws_url(IFLYTEK_PATH).unwrap().as_str(),
            "ws://127.0.0.1:8787/cloud/iflytek"
        );
        assert!(plain.ws_url("cloud/iflytek").is_err());
    }

    #[test]
    fn token_validation_bounds_and_charset() {
        assert!(CloudProxyConfig::validate_token(&token('x', MIN_TOKEN_LEN)).is_ok());
        assert!(CloudProxyConfig::validate_token(&token('x', MIN_TOKEN_LEN - 1)).is_err());
        assert!(CloudProxyConfig::validate_token(&token('x', MAX_TOKEN_LEN)).is_ok());
        assert!(CloudProxyConfig::validate_token(&token('x', MAX_TOKEN_LEN + 1)).is_err());
        assert!(CloudProxyConfig::validate_token("").is_err());
        // 首尾空白被 trim; 中间空白/控制字符/非 ASCII 一律拒绝
        assert_eq!(
            CloudProxyConfig::validate_token(&format!("  {}  \n", token('k', 40))).unwrap(),
            token('k', 40)
        );
        for bad in [
            format!("{} {}", token('a', 20), token('b', 20)),
            format!("{}\n{}", token('a', 20), token('b', 20)),
            format!("{}\r{}", token('a', 20), token('b', 20)),
            format!("{}中{}", token('a', 16), token('b', 16)),
        ] {
            let err = CloudProxyConfig::validate_token(&bad).unwrap_err();
            assert!(err.contains("空白、控制字符或非 ASCII"), "{err}");
        }
    }

    #[test]
    fn debug_redacts_token() {
        let secret = token('s', 40);
        let cfg = CloudProxyConfig::from_parts("https://cloud.example.com", &secret).unwrap();
        let shown = format!("{cfg:?}");
        assert!(shown.contains("https://cloud.example.com"));
        assert!(!shown.contains(&secret));
        assert!(shown.contains("redacted"));
        assert_eq!(cfg.token(), secret);
        assert_eq!(cfg.base_url, "https://cloud.example.com");
    }

    #[test]
    fn from_env_requires_both_valid_values() {
        // 仅本测试模块读写这两个变量; 用锁防止自身测试并行互扰, 结束后恢复现场。
        static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let old_url = std::env::var(RELAY_URL_ENV).ok();
        let old_token = std::env::var(RELAY_TOKEN_ENV).ok();
        let restore = |url: Option<String>, tok: Option<String>| {
            match url {
                Some(v) => std::env::set_var(RELAY_URL_ENV, v),
                None => std::env::remove_var(RELAY_URL_ENV),
            }
            match tok {
                Some(v) => std::env::set_var(RELAY_TOKEN_ENV, v),
                None => std::env::remove_var(RELAY_TOKEN_ENV),
            }
        };

        std::env::set_var(RELAY_URL_ENV, " https://cloud.example.com/ ");
        std::env::remove_var(RELAY_TOKEN_ENV);
        assert!(CloudProxyConfig::from_env().is_none());

        std::env::set_var(RELAY_TOKEN_ENV, token('t', 16)); // 太短
        assert!(CloudProxyConfig::from_env().is_none());

        let good = token('g', 32);
        std::env::set_var(RELAY_TOKEN_ENV, &good);
        let cfg = CloudProxyConfig::from_env().expect("有效基址+令牌应被识别");
        assert_eq!(cfg.base_url, "https://cloud.example.com");
        assert_eq!(cfg.token(), good);

        restore(old_url, old_token);
    }
}
