//! 前端静态资源(嵌入 ../dist, 由 vite build 产出)
//! 从 server.rs 拆出(P0 结构手术); 经 `use super::*` 回接 server 作用域,
//! crate 内路径 `crate::server::<item>` 由 server.rs 的 `pub use` 重导出保持不变。

use super::*;

// ---------------------------------------------------------------- //
// 前端静态资源(嵌入 ../dist, 由 vite build 产出)
// ---------------------------------------------------------------- //

#[cfg(test)]
#[derive(rust_embed::RustEmbed)]
#[folder = "../dist"]
pub(crate) struct Frontend;

#[cfg(not(test))]
static FRONTEND_RESOLVER: OnceLock<tauri::AssetResolver<tauri::Wry>> = OnceLock::new();

pub(crate) const FAVICON: &[u8] = include_bytes!("../../assets/favicon.png");

/// 生产构建只嵌入一份前端资源: Tauri 自定义协议与本机 HTTP 服务共用
/// AssetResolver 返回的同一份字节, 避免 dist 在二进制中出现两次。
pub(crate) fn install_frontend_resolver(
    resolver: tauri::AssetResolver<tauri::Wry>,
) -> Result<(), &'static str> {
    #[cfg(test)]
    {
        let _ = resolver;
        Ok(())
    }
    #[cfg(not(test))]
    {
        FRONTEND_RESOLVER
            .set(resolver)
            .map_err(|_| "frontend asset resolver already installed")
    }
}

fn frontend_asset(path: &str) -> Option<Vec<u8>> {
    #[cfg(test)]
    {
        Frontend::get(path).map(|asset| asset.data.into_owned())
    }
    #[cfg(not(test))]
    {
        FRONTEND_RESOLVER
            .get()?
            .get_for_scheme(path.to_string(), false)
            .map(|asset| asset.bytes)
    }
}

pub(crate) async fn favicon_handler() -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/png".to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        FAVICON,
    )
        .into_response()
}

/// 静态页面/资源的安全响应头: 网页端没有 Tauri 的 CSP 注入, 这里补第二道防线 ——
/// 防 MIME 嗅探、防被任意页面 iframe 点击劫持(浏览器地址栏/局域网 IP 场景)。
pub(crate) fn static_headers(mime: &str, cache: &'static str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_str(mime).unwrap());
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    h.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        HeaderName::from_static("x-frame-options"),
        HeaderValue::from_static("SAMEORIGIN"),
    );
    h.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    // 浏览器版没有 Tauri 注入的 CSP, 这里补齐脚本级防线:
    // - 脚本只允许同源构建产物(无 eval/无内联);
    // - 样式允许内联(Vue 动态 style / 主题变量);
    // - 图片/媒体允许 data:/blob:(预览缩略图与下载 blob);
    // - 同源 WebSocket 由 'self' 按 CSP3 的 http→ws / https→wss 升级规则匹配
    //   (能跑本页面的内核都实现了 CSP3; 不再放行 ws:/wss: 任意主机);
    // - 其余外连一律禁止(更新检查走 GitHub 的 connect-src 白名单, 由 Tauri 壳内的
    //   CSP 管; 浏览器版更新检查在 fetchLatestRelease 里失败即静默, 不影响主功能)。
    h.insert(
        HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static(
            "default-src 'self'; \
             script-src 'self'; \
             style-src 'self' 'unsafe-inline'; \
             img-src 'self' data: blob:; \
             media-src 'self' blob:; \
             font-src 'self' data:; \
             connect-src 'self' https://api.github.com; \
             object-src 'none'; \
             base-uri 'self'; \
             frame-ancestors 'self'",
        ),
    );
    h
}

pub(crate) async fn static_handler(uri: axum::http::Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    // 未知 API 路径返回 404 JSON(与 Python 版一致), 不做 SPA 兜底
    if path == "api" || path.starts_with("api/") {
        return err(StatusCode::NOT_FOUND, "Not Found");
    }
    let path = if path.is_empty() { "index.html" } else { path };
    // index.html 必须 no-store: 否则手机浏览器缓存旧版页面, 新服务端的协议头会
    // 对旧页面整链 400。构建产物(/assets/ 下文件名带内容 hash)可以长期 immutable
    // 缓存 —— iOS 二次打开/切回页面不必重新下载 300KB+ 的 JS。
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-store"
    };
    match frontend_asset(path) {
        Some(data) => (static_headers(mime_for_path(Path::new(path)), cache), data).into_response(),
        None => {
            // 资源文件(带扩展名或 /assets/)缺失必须 404, 不能 SPA 兜底成 index.html:
            // 升级后旧页面/Service Worker 请求已删除的 /assets/old-hash.js 会拿到
            // text/html, <script type="module"> 解析失败 → 整页白屏, 且动态 import
            // 会被永久缓存为 rejected。无扩展名的路径才回 SPA 首页。
            let last = path.rsplit('/').next().unwrap_or("");
            if path.starts_with("assets/") || last.contains('.') {
                return err(StatusCode::NOT_FOUND, "Not Found");
            }
            match frontend_asset("index.html") {
                Some(data) => {
                    (static_headers("text/html; charset=utf-8", "no-store"), data).into_response()
                }
                None => err(
                    StatusCode::NOT_FOUND,
                    "前端资源未构建(先执行 npm run build)",
                ),
            }
        }
    }
}
