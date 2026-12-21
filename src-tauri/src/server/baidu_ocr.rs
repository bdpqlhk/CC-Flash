// 百度智能云通用文字识别代理: 手机浏览器拍照 → 本服务 → 百度云(或云端 key 代理) → 文字回传。
// 凭证解析(本地始终优先):
//   1. 本机凭证: 环境变量 BAIDU_OCR_API_KEY/BAIDU_OCR_SECRET_KEY,
//      其次 ~/.ccflash-cloud.json 的 baidu_ocr 段 / ~/.ccflash-baidu-ocr.json(600);
//   2. 本机无凭证时, 若配置了云端代理(CCFLASH_RELAY_URL + CCFLASH_RELAY_HOST_TOKEN),
//      把原始图片字节转发到 {base}/cloud/ocr, 由云端代理调用百度并回传原始 JSON。
// 上游密钥绝不进前端分发物; 云端模式下客户端只持有代理基址与访问令牌。
// 未配置: 识别请求回 503(不用 401 —— 客户端把 401 当配对失效清码), 前端给配置指引
// (扫码识别二维码不受影响)。
// 免费额度有限(标准版月额度), 引擎侧不做重试/降级, 失败原样上抛给前端提示。

use axum::http::StatusCode;
use axum::{response::IntoResponse, response::Response, Json};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use serde::Serialize;
use serde_json::Value;
use std::sync::OnceLock;

use super::cloud_proxy::{self, CloudProxyConfig};
use super::paths::err;

const TOKEN_URL: &str = "https://aip.baidubce.com/oauth/2.0/token";
const OCR_URL: &str = "https://aip.baidubce.com/rest/2.0/ocr/v1/general_basic";
const TOKEN_TTL_MARGIN_SECS: u64 = 5 * 24 * 3600; // 百度下发 30 天, 提前 5 天换
const NOT_CONFIGURED_MSG: &str =
    "云端文字识别未配置：请在电脑端放置凭证文件、设置环境变量，或配置云端代理（CCFLASH_RELAY_URL/CCFLASH_RELAY_HOST_TOKEN）";

#[derive(Serialize)]
pub(crate) struct OcrResult {
    text: String,
}

fn token_cache() -> &'static std::sync::Mutex<Option<(String, u64)>> {
    static CACHE: OnceLock<std::sync::Mutex<Option<(String, u64)>>> = OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(None))
}

/// token 换取单飞锁(遍2 P3-8): 缓存过期瞬间并发的识别请求若各自去换 token
/// 会形成惊群(百度侧按调用量风控)。跨 await 的 tokio Mutex, 锁内重查缓存。
fn token_fetch_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn http() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    // 出站超时(连接 10s / 总 30s): 百度侧挂起时不能占死请求与内存(终审第 2 遍 P2)
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .expect("reqwest client 构建失败")
    })
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 凭证: 环境变量优先(便于 CI/无头验证), 其次凭证文件(桌面 App 主通道)。
fn creds() -> Option<(String, String)> {
    match (
        std::env::var("BAIDU_OCR_API_KEY"),
        std::env::var("BAIDU_OCR_SECRET_KEY"),
    ) {
        (Ok(a), Ok(s)) if !a.is_empty() && !s.is_empty() => Some((a, s)),
        _ => crate::server::cloud_creds::baidu_ocr(),
    }
}

/// 识别目标: 本地凭证优先; 本机无凭据时回退云端 key 代理。
enum OcrTarget {
    Local((String, String)),
    Cloud(CloudProxyConfig),
}

fn select_ocr_target(
    local: Option<(String, String)>,
    cloud: Option<CloudProxyConfig>,
) -> Option<OcrTarget> {
    if let Some(creds) = local {
        return Some(OcrTarget::Local(creds));
    }
    cloud.map(OcrTarget::Cloud)
}

fn resolve_ocr_target() -> Option<OcrTarget> {
    select_ocr_target(creds(), CloudProxyConfig::from_env())
}

/// access_token: 服务端缓存(百度下发 30 天, 提前 5 天刷新), 避免每次识别都换 token。
async fn access_token(api_key: &str, secret_key: &str) -> Result<String, (StatusCode, String)> {
    {
        let cache = token_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((token, expires_at)) = cache.as_ref() {
            if now_unix() < *expires_at {
                return Ok(token.clone());
            }
        }
    }
    // 单飞: 拿锁后重查一次缓存 —— 等待期间别的请求可能已完成换取(遍2 P3-8)
    let _fetch_guard = token_fetch_lock().lock().await;
    {
        let cache = token_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((token, expires_at)) = cache.as_ref() {
            if now_unix() < *expires_at {
                return Ok(token.clone());
            }
        }
    }
    let resp = http()
        .post(TOKEN_URL)
        .query(&[
            ("grant_type", "client_credentials"),
            ("client_id", api_key),
            ("client_secret", secret_key),
        ])
        .send()
        .await
        .map_err(|e| {
            // 脱敏: reqwest 错误 Display 携带完整 URL(查询串含 client_secret),
            // 只保留查询串之前的部分, 客户端不收到任何凭证(终审第 3 遍 P1)
            let brief = e.to_string().split('?').next().unwrap_or("").to_string();
            (
                StatusCode::BAD_GATEWAY,
                format!("百度认证请求失败: {brief}"),
            )
        })?;
    let v: Value = serde_json::from_str(&resp.text().await.unwrap_or_default()).map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            format!("百度认证响应解析失败: {e}"),
        )
    })?;
    let token = v
        .get("access_token")
        .and_then(|x| x.as_str())
        .ok_or_else(|| {
            (
                StatusCode::BAD_GATEWAY,
                format!(
                    "百度认证失败: {}",
                    v.get("error_description")
                        .and_then(|x| x.as_str())
                        .unwrap_or("未知错误")
                ),
            )
        })?
        .to_string();
    let expires_in = v
        .get("expires_in")
        .and_then(|x| x.as_u64())
        .unwrap_or(2592000);
    *token_cache().lock().unwrap_or_else(|e| e.into_inner()) = Some((
        token.clone(),
        now_unix() + expires_in.saturating_sub(TOKEN_TTL_MARGIN_SECS),
    ));
    Ok(token)
}

/// POST /api/ocr/baidu (body: 图片原始字节 jpeg/png/bmp; 客户端已缩到 1600px)
/// per-IP 限流: 每次调用消耗百度免费月额度(全端共享), 10 次/分钟/IP,
/// 防单设备把配额几分钟烧光(与 chat_admit 同款固定窗口, 审查第 1 遍 P2)
pub(crate) async fn recognize(
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    bytes: axum::body::Bytes,
) -> Response {
    let peer = super::discovery::normalize_peer(addr.ip());
    if !super::paths::ocr_admit(peer) {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "文字识别请求过于频繁，请稍后再试",
        );
    }
    if bytes.is_empty() {
        return err(StatusCode::BAD_REQUEST, "图片为空");
    }
    // 百度约束是 base64 编码后 ≤4MB(膨胀 4/3) → 原始字节上限约 3MB。
    // 客户端已缩图(jpeg 约 100-500KB); 3MB 兜底保证不会被上游以参数错误拒绝
    // (第二轮深检 P3)
    if bytes.len() > 3 * 1024 * 1024 + 64 * 1024 {
        return err(StatusCode::PAYLOAD_TOO_LARGE, "图片过大(上限 3MB)");
    }
    // 凭证文件可能在慢速盘: 目标解析走 spawn_blocking, 不占 async worker(热读取免重启)
    let target = tokio::task::spawn_blocking(resolve_ocr_target)
        .await
        .unwrap_or(None);
    let (api_key, secret_key) = match target {
        Some(OcrTarget::Cloud(cfg)) => return recognize_cloud(cfg, bytes).await,
        Some(OcrTarget::Local(creds)) => creds,
        None => return err(StatusCode::SERVICE_UNAVAILABLE, NOT_CONFIGURED_MSG),
    };
    let token = match access_token(&api_key, &secret_key).await {
        Ok(t) => t,
        Err((code, msg)) => return err(code, msg),
    };
    let b64 = BASE64.encode(&bytes);
    let resp = match http()
        .post(format!("{OCR_URL}?access_token={token}"))
        .form(&[("image", b64.as_str())])
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            // 同上: URL 查询串含 access_token, 剥离后才允许出现在任何输出里
            let brief = e.to_string().split('?').next().unwrap_or("").to_string();
            eprintln!("[baidu-ocr] 识别请求失败: {brief}");
            return err(
                StatusCode::BAD_GATEWAY,
                "百度识别请求失败，请稍后重试".to_string(),
            );
        }
    };
    let v: Value = match serde_json::from_str(&resp.text().await.unwrap_or_default()) {
        Ok(v) => v,
        Err(e) => {
            return err(
                StatusCode::BAD_GATEWAY,
                format!("百度识别响应解析失败: {e}"),
            )
        }
    };
    // 110/111 = access_token 失效: 清缓存, 下次自动重取
    if matches!(
        v.get("error_code").and_then(|c| c.as_i64()),
        Some(110) | Some(111)
    ) {
        *token_cache().lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    match ocr_payload_to_text(&v) {
        Ok(text) => Json(OcrResult { text }).into_response(),
        Err((code, msg)) => err(code, msg),
    }
}

/// 解析百度通用文字识别原始 JSON(本地直连与云端代理同一契约) → 文本或映射后的错误。
/// 17/19 = 免费额度耗尽 → 429 中文提示; 其余 error_code → 502 `百度 OCR: <error_msg>`。
pub(crate) fn ocr_payload_to_text(v: &Value) -> Result<String, (StatusCode, String)> {
    if let Some(code) = v.get("error_code") {
        let code_num = code.as_i64();
        let msg = v
            .get("error_msg")
            .and_then(|x| x.as_str())
            .unwrap_or("未知错误");
        // 17/19 = 免费额度耗尽: 中文明确提示(百度原文是英文, 用户看不懂)
        let quota = matches!(code_num, Some(17) | Some(19));
        let status = if quota {
            StatusCode::TOO_MANY_REQUESTS
        } else {
            StatusCode::BAD_GATEWAY
        };
        let user_msg = if quota {
            "百度 OCR 免费额度已用完：请购买资源包，或等待额度重置".to_string()
        } else {
            format!("百度 OCR: {msg}")
        };
        return Err((status, user_msg));
    }
    let text = v
        .get("words_result")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|w| w.get("words").and_then(|x| x.as_str()))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    Ok(text)
}

/// 云端代理 OCR 响应映射(状态码 + 响应体) → 文本或 (给前端的 HTTP 状态, 中文提示)。
/// 关键: 云端 401/403 令牌错误映射为 503/502 而非 401 —— 浏览器 apiFetch 会把 401
/// 当「配对失效」清掉访问令牌并弹配对框, 不能把代理鉴权失败误报成局域网配对失败。
pub(crate) fn parse_cloud_ocr_response(
    status: u16,
    body: &str,
) -> Result<String, (StatusCode, String)> {
    if status == 200 {
        let v: Value = serde_json::from_str(body).map_err(|e| {
            (
                StatusCode::BAD_GATEWAY,
                format!("云端文字识别响应解析失败: {e}"),
            )
        })?;
        return ocr_payload_to_text(&v);
    }
    let detail = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|x| x.as_str())
                .map(|s| s.trim().to_string())
        })
        .filter(|s| !s.is_empty());
    match status {
        401 | 403 => Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "云端 OCR 代理鉴权失败，请检查访问令牌配置（CCFLASH_RELAY_HOST_TOKEN）".to_string(),
        )),
        503 => Err((
            StatusCode::SERVICE_UNAVAILABLE,
            match detail {
                Some(d) => format!("云端文字识别服务未就绪：{d}"),
                None => "云端文字识别服务未就绪，请稍后重试或检查服务端配置".to_string(),
            },
        )),
        413 => Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            detail.unwrap_or_else(|| "图片过大（超过云端代理上限）".to_string()),
        )),
        400 => Err((
            StatusCode::BAD_REQUEST,
            detail.unwrap_or_else(|| "云端 OCR 请求无效".to_string()),
        )),
        429 => Err((
            StatusCode::TOO_MANY_REQUESTS,
            detail.unwrap_or_else(|| "云端文字识别请求过于频繁，请稍后再试".to_string()),
        )),
        other => Err((
            StatusCode::BAD_GATEWAY,
            match detail {
                Some(d) => format!("云端文字识别失败：{d}"),
                None if other == 404 => {
                    "云端文字识别失败（HTTP 404）：请检查服务基址配置（CCFLASH_RELAY_URL）"
                        .to_string()
                }
                None => format!("云端文字识别失败（HTTP {other}），请稍后重试"),
            },
        )),
    }
}

/// 云端分支: 原始图片字节 + Bearer 转发 `{base}/cloud/ocr`, 解析百度原始 JSON。
async fn cloud_ocr_request(
    cfg: &CloudProxyConfig,
    image: &[u8],
) -> Result<String, (StatusCode, String)> {
    let url = cfg
        .http_url(cloud_proxy::OCR_PATH)
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("云端文字识别地址无效: {e}")))?;
    let resp = http()
        .post(url)
        .bearer_auth(cfg.token())
        .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
        .body(image.to_vec())
        .send()
        .await
        .map_err(|e| {
            // 访问令牌在 Authorization 头, URL 仅含基址; 仍剥离查询串并只留简短描述
            let brief = e.to_string().split('?').next().unwrap_or("").to_string();
            eprintln!("[baidu-ocr] 云端代理请求失败: {brief}");
            (
                StatusCode::BAD_GATEWAY,
                "云端文字识别请求失败，请检查网络或服务地址后重试".to_string(),
            )
        })?;
    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    parse_cloud_ocr_response(status, &body)
}

async fn recognize_cloud(cfg: CloudProxyConfig, bytes: axum::body::Bytes) -> Response {
    match cloud_ocr_request(&cfg, &bytes).await {
        Ok(text) => Json(OcrResult { text }).into_response(),
        Err((code, msg)) => err(code, msg),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cloud_cfg() -> CloudProxyConfig {
        CloudProxyConfig::from_parts("https://cloud.example.com", &"k".repeat(32)).unwrap()
    }

    #[test]
    fn local_baidu_credentials_take_priority_over_cloud() {
        let local = Some(("ak".to_string(), "sk".to_string()));
        match select_ocr_target(local, Some(cloud_cfg())) {
            Some(OcrTarget::Local((a, s))) => {
                assert_eq!(a, "ak");
                assert_eq!(s, "sk");
            }
            _ => panic!("有本地凭证时必须本地直连"),
        }
        assert!(matches!(
            select_ocr_target(None, Some(cloud_cfg())),
            Some(OcrTarget::Cloud(_))
        ));
        assert!(select_ocr_target(None, None).is_none());
    }

    #[test]
    fn payload_joins_words_and_maps_error_codes() {
        let v = json!({
            "log_id": 1,
            "words_result": [{"words": "第一行"}, {"words": "第二行"}],
            "words_result_num": 2
        });
        assert_eq!(ocr_payload_to_text(&v).unwrap(), "第一行\n第二行");
        assert_eq!(ocr_payload_to_text(&json!({})).unwrap(), "");
        assert_eq!(
            ocr_payload_to_text(&json!({"words_result": [{"no_words": true}]})).unwrap(),
            ""
        );

        for code in [17, 19] {
            let (status, msg) =
                ocr_payload_to_text(&json!({"error_code": code, "error_msg": "quota"})).unwrap_err();
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(msg, "百度 OCR 免费额度已用完：请购买资源包，或等待额度重置");
        }
        let (status, msg) = ocr_payload_to_text(&json!({
            "error_code": 216201, "error_msg": "image format error"
        }))
        .unwrap_err();
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(msg, "百度 OCR: image format error");
        let (status, msg) = ocr_payload_to_text(&json!({"error_code": 1})).unwrap_err();
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(msg, "百度 OCR: 未知错误");
    }

    #[test]
    fn cloud_200_parses_raw_baidu_json() {
        let body = r#"{"log_id":9,"words_result":[{"words":"HELLO CLOUD OCR 2026"}]}"#;
        assert_eq!(
            parse_cloud_ocr_response(200, body).unwrap(),
            "HELLO CLOUD OCR 2026"
        );
        // 百度 API 级错误在云端同样 HTTP 200 透传, 由文案与状态码映射识别
        let (status, msg) =
            parse_cloud_ocr_response(200, r#"{"error_code":17,"error_msg":"Open api qps request limit reached"}"#)
                .unwrap_err();
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert!(msg.contains("免费额度已用完"));
        let (status, msg) =
            parse_cloud_ocr_response(200, r#"{"error_code":18,"error_msg":"Open api daily request limit reached"}"#)
                .unwrap_err();
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(msg, "百度 OCR: Open api daily request limit reached");
        let (status, msg) = parse_cloud_ocr_response(200, "<html>not json").unwrap_err();
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(msg.contains("云端文字识别响应解析失败"));
    }

    #[test]
    fn cloud_auth_and_unready_never_surface_401() {
        for status in [401, 403] {
            let (code, msg) =
                parse_cloud_ocr_response(status, r#"{"error":"未授权"}"#).unwrap_err();
            assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE);
            assert_ne!(code, StatusCode::UNAUTHORIZED);
            assert!(msg.contains("访问令牌"));
        }
        let (code, msg) =
            parse_cloud_ocr_response(503, r#"{"error":"百度 OCR 未配置"}"#).unwrap_err();
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(msg, "云端文字识别服务未就绪：百度 OCR 未配置");
        let (code, msg) = parse_cloud_ocr_response(503, "").unwrap_err();
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE);
        assert!(msg.contains("未就绪"));
    }

    #[test]
    fn cloud_proxy_error_mapping() {
        let (code, msg) =
            parse_cloud_ocr_response(413, r#"{"error":"图片过大（上限 8 MiB）"}"#).unwrap_err();
        assert_eq!(code, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(msg, "图片过大（上限 8 MiB）");
        let (code, msg) = parse_cloud_ocr_response(400, r#"{"error":"图片为空"}"#).unwrap_err();
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert_eq!(msg, "图片为空");
        let (code, msg) = parse_cloud_ocr_response(429, r#"{"error":"稍后再试"}"#).unwrap_err();
        assert_eq!(code, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(msg, "稍后再试");
        let (code, msg) =
            parse_cloud_ocr_response(502, r#"{"error":"百度识别请求失败，请稍后重试"}"#).unwrap_err();
        assert_eq!(code, StatusCode::BAD_GATEWAY);
        assert_eq!(msg, "云端文字识别失败：百度识别请求失败，请稍后重试");
        let (code, msg) = parse_cloud_ocr_response(500, "oops").unwrap_err();
        assert_eq!(code, StatusCode::BAD_GATEWAY);
        assert_eq!(msg, "云端文字识别失败（HTTP 500），请稍后重试");
        let (code, msg) = parse_cloud_ocr_response(404, "").unwrap_err();
        assert_eq!(code, StatusCode::BAD_GATEWAY);
        assert!(msg.contains("CCFLASH_RELAY_URL"));
    }

    /// 真实云端端到端冒烟(默认忽略; 需真实基址/令牌, 不打印令牌):
    /// ```bash
    /// CCFLASH_RELAY_URL=https://cloud.example.com CCFLASH_RELAY_HOST_TOKEN=... \
    /// CCFLASH_E2E_OCR_IMAGE=/path/to/text.jpg \
    ///   cargo test --lib cloud_ocr_live -- --ignored --nocapture
    /// ```
    #[tokio::test]
    #[ignore = "需要真实 CCFLASH_RELAY_URL/CCFLASH_RELAY_HOST_TOKEN 与测试图片"]
    async fn cloud_ocr_live_roundtrip() {
        let cfg = CloudProxyConfig::from_env().expect("缺少有效的 CCFLASH_RELAY_URL/CCFLASH_RELAY_HOST_TOKEN");
        let image_path = std::env::var("CCFLASH_E2E_OCR_IMAGE").expect("需要 CCFLASH_E2E_OCR_IMAGE 指向含文字的图片");
        let image = std::fs::read(&image_path).expect("读取测试图片失败");
        let text = cloud_ocr_request(&cfg, &image).await.expect("云端 OCR 失败");
        eprintln!("[cloud-ocr-live] 识别文本: {text:?}");
        assert!(!text.trim().is_empty(), "真实云端 OCR 未识别出文字");
        if let Ok(expect) = std::env::var("CCFLASH_E2E_OCR_EXPECT") {
            assert!(
                text.contains(&expect),
                "OCR 结果未包含期望文本 {expect:?}: {text:?}"
            );
        }
    }
}
