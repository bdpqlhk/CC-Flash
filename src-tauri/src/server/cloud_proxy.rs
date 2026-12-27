//! 云端 Key 代理(cloud-proxy)客户端配置: 语音/OCR 的唯一上游通道。
//!
//! 客户端只持有服务基址(内置常量, 非机密); 讯飞/百度 Key 只存云端容器, 绝不进客户端。
//! 运行时零配置(2026-12-26 用户拍板): 不读配置文件、不读环境变量;
//! 防滥用由云端 per-IP 限流与并发名额兜底。

use reqwest::Url;

// 内置云端代理地址: 用户自有云(腾讯云, Caddy /cloud/* → cloud-proxy; 讯飞/百度 Key 只存云端容器)。
// 地址即全部配置(2026-12-26 用户拍板: 云端去令牌改公开+Caddy/cloud-proxy 限流;
// 不入源码/不进二进制的机密不存在——防滥用由服务端 per-IP 限流与并发名额兜底)。
const BUILT_IN_CLOUD_PROXY_URL: &str = "http://62.234.52.102";
pub(crate) const OCR_PATH: &str = "/cloud/ocr";
pub(crate) const IFLYTEK_PATH: &str = "/cloud/iflytek";

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CloudProxyConfig {
    /// 规范化后的基址: 无尾斜杠(保留路径前缀), 如 `https://cloud.example.com[/ccflash]`。
    base_url: String,
}

impl std::fmt::Debug for CloudProxyConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 令牌不进日志/panic 输出
        f.debug_struct("CloudProxyConfig")
            .field("base_url", &self.base_url)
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

    pub(crate) fn from_parts(base_url: &str) -> Result<Self, String> {
        Ok(Self {
            base_url: Self::parse_base_url(base_url)?,
        })
    }


    /// 内置云端代理(2026-12-26 用户拍板: 语音/OCR 全走云端, 零运行时配置——
    /// 不读配置文件、不读环境变量)。令牌缺失(产物未注入)时返回 None →
    /// 调用方走 not_configured 干净降级。不 panic, 不打印令牌。
    pub(crate) fn built_in() -> Option<Self> {
        Self::from_parts(BUILT_IN_CLOUD_PROXY_URL).ok()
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
        let cfg = CloudProxyConfig::from_parts("https://cloud.example.com/ccflash/").unwrap();
        assert_eq!(
            cfg.http_url(OCR_PATH).unwrap().as_str(),
            "https://cloud.example.com/ccflash/cloud/ocr"
        );
        assert_eq!(
            cfg.ws_url(IFLYTEK_PATH).unwrap().as_str(),
            "wss://cloud.example.com/ccflash/cloud/iflytek"
        );

        let plain = CloudProxyConfig::from_parts("http://127.0.0.1:8787").unwrap();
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



}
