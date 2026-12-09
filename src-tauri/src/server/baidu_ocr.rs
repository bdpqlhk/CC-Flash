// 百度智能云通用文字识别代理: 手机浏览器拍照 → 本服务 → 百度云 → 文字回传。
// 凭证只存电脑本地: 环境变量 BAIDU_OCR_API_KEY/BAIDU_OCR_SECRET_KEY 优先,
// 其次 ~/.ccflash-baidu-ocr.json (600, {"api_key":"..","secret_key":".."}),
// 绝不进前端分发物; Secret 泄漏面 = 本地文件, 与讯飞语音凭证同模式。
// 未配置: 识别请求回 503(不用 401 —— 客户端把 401 当配对失效清码), 前端给配置指引
// (扫码识别二维码不受影响)。
// 免费额度有限(标准版月额度), 引擎侧不做重试/降级, 失败原样上抛给前端提示。

use std::sync::OnceLock;
use axum::http::StatusCode;
use axum::{Json, response::IntoResponse, response::Response};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use serde::Serialize;
use serde_json::Value;

use super::paths::err;

const TOKEN_URL: &str = "https://aip.baidubce.com/oauth/2.0/token";
const OCR_URL: &str = "https://aip.baidubce.com/rest/2.0/ocr/v1/general_basic";
const TOKEN_TTL_MARGIN_SECS: u64 = 5 * 24 * 3600; // 百度下发 30 天, 提前 5 天换

#[derive(Serialize)]
pub(crate) struct OcrResult {
    text: String,
}

fn token_cache() -> &'static std::sync::Mutex<Option<(String, u64)>> {
    static CACHE: OnceLock<std::sync::Mutex<Option<(String, u64)>>> = OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(None))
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

/// access_token: 服务端缓存(百度下发 30 天, 提前 5 天刷新), 避免每次识别都换 token。
async fn access_token() -> Result<String, (StatusCode, String)> {
    {
        let cache = token_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((token, expires_at)) = cache.as_ref() {
            if now_unix() < *expires_at {
                return Ok(token.clone());
            }
        }
    }
    // 凭证文件可能在慢速盘: spawn_blocking(与 status()/voice.rs 同纪律, 审查第 1 遍 P3)
    let creds = tokio::task::spawn_blocking(creds)
        .await
        .unwrap_or(None);
    let Some((api_key, secret_key)) = creds else {
        // 503(服务端未就绪)而非 401: 客户端 apiFetch 把 401 一律按「配对失效」
        // 处理(清码+弹配对框), 未配置凭证的 401 会误清已配对的令牌(终审第 6 遍 P1)
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "云端文字识别未配置：请在电脑端放置凭证文件或设置环境变量".to_string(),
        ));
    };
    let resp = http()
        .post(TOKEN_URL)
        .query(&[
            ("grant_type", "client_credentials"),
            ("client_id", api_key.as_str()),
            ("client_secret", secret_key.as_str()),
        ])
        .send()
        .await
        .map_err(|e| {
            // 脱敏: reqwest 错误 Display 携带完整 URL(查询串含 client_secret),
            // 只保留查询串之前的部分, 客户端不收到任何凭证(终审第 3 遍 P1)
            let brief = e.to_string().split('?').next().unwrap_or("").to_string();
            (StatusCode::BAD_GATEWAY, format!("百度认证请求失败: {brief}"))
        })?;
    let v: Value = serde_json::from_str(&resp.text().await.unwrap_or_default())
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("百度认证响应解析失败: {e}")))?;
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
    let expires_in = v.get("expires_in").and_then(|x| x.as_u64()).unwrap_or(2592000);
    *token_cache().lock().unwrap_or_else(|e| e.into_inner()) =
        Some((token.clone(), now_unix() + expires_in.saturating_sub(TOKEN_TTL_MARGIN_SECS)));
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
    if bytes.len() > 3 * 1024 * 1024 {
        return err(StatusCode::PAYLOAD_TOO_LARGE, "图片过大(上限 3MB)");
    }
    let token = match access_token().await {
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
        Err(e) => return err(StatusCode::BAD_GATEWAY, format!("百度识别响应解析失败: {e}")),
    };
    if let Some(code) = v.get("error_code") {
        let msg = v
            .get("error_msg")
            .and_then(|x| x.as_str())
            .unwrap_or("未知错误")
            .to_string();
        // 110/111 = access_token 失效: 清缓存, 下次自动重取
        if code.as_i64() == Some(110) || code.as_i64() == Some(111) {
            *token_cache().lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        // 17/19 = 免费额度耗尽: 中文明确提示(百度原文是英文, 用户看不懂)
        let status = match code.as_i64() {
            Some(17) | Some(19) => StatusCode::TOO_MANY_REQUESTS,
            _ => StatusCode::BAD_GATEWAY,
        };
        let user_msg = if code.as_i64() == Some(17) || code.as_i64() == Some(19) {
            "百度 OCR 免费额度已用完：请购买资源包，或等待额度重置".to_string()
        } else {
            format!("百度 OCR: {msg}")
        };
        return err(status, user_msg);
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
    Json(OcrResult { text }).into_response()
}
