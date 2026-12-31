//! 局域网文件服务(axum 重写版; 大体沿袭 Python 版 API 形态, 但已扩展
//! 子目录/WebSocket 等 —— 与旧 Python 版及 ≤1.1.7 分片客户端不再兼容:
//! 协议已改为单请求整文件直传, X-Upload-Offset 被忽略，X-Upload-Id 用于回执查询，旧客户端
//! 分片上传会产生碎片文件, 需两端同版本配套使用)。
//!
//! API:
//!   GET  /                    → 前端页面(嵌入 ../dist)
//!   GET  /api/files           → 文件列表 JSON(递归, 相对路径作文件名, 隐藏断点/标记产物)
//!   GET  /api/download/*name  → 流式下载(Content-Disposition 带 RFC5987)
//!   POST /api/upload          → 请求头 X-Filename(URL 编码, 支持子目录) + X-File-Size;
//!                                写入隐藏临时文件，校验并落盘后原子发布，不覆盖同名文件
//!   GET  /api/upload_progress → 断点查询三态: 账本 Valid 按账本求和 / Missing 按
//!                                part 长度兜底 / Invalid 恒 0(兼容遗留 .ccpart 断点)
//!   GET  /api/upload_status   → 上传会话状态查询(在途/已转正)
//!   POST /api/upload_cancel   → 取消在途上传并清理断点/临时文件
//!   GET  /api/chat            → 聊天记录(保留最近 200 条)
//!   POST /api/chat            → 昵称截 20 字、消息上限 20 万字(超限 400, 可带 quote 引用快照)
//!   DELETE /api/chat/{id}     → 删除单条消息
//!   GET/POST/DELETE /api/clipboard → 同一服务下所有设备共用的文本剪贴板(2 万字上限)
//!   DELETE /api/delete-bound/*name → 删除文件(须回传列表的 X-CC-Share-Run)
//!   POST /api/share-ticket    → 签发一次性下载票据(短时效分享链接)
//!   POST /api/media-session   → 签发视频播放媒体会话票据
//!   POST /api/hello           → 设备上线登记(昵称/平台, 驱动附近设备表)
//!   GET  /api/devices         → 附近设备列表
//!   POST /api/discovery/probe → 手动/分级网段探测
//!   GET  /api/receiver-check  → 接收端连通性自检(返回 receiverId/协议版本)
//!   GET  /api/voice/status    → 实时语音转写是否已配置凭证
//!   GET  /api/voice/iat       → 实时语音转写 WS 代理(浏览器 PCM ↔ 讯飞, 仅本机来源)
//!   POST /api/ocr/baidu       → 百度云通用文字识别代理(图片 base64 → 文本)
//!   GET  /api/info            → { ip, port, running, version, config }
//!   GET/POST /api/control/*   → 桌面端服务启停/状态/日志/收藏地址(仅桌面壳使用)
//!   POST /api/ui-log          → 前端关键异常上报进服务日志(仅回环来源, 全局限流)
//!   GET  /ws                  → WebSocket 事件推送(聊天/列表/状态变化, 轮询为降级通道)
//!   GET  /share + /api/share/v5/* + /ws/share → 桌面共享(v5 协议, 见 share/api.rs)
//!
//! 路径安全:URL 解码 → 逐段校验(拒绝空/./.. 与非法字符);下载/删除前再做
//! canonicalize + 前缀越界校验,双重防护等价于旧版 basename 方案。

use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Path as AxPath, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Extension, Json, Router,
};
use futures_util::StreamExt;
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Mutex, OnceLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::Emitter;
use tokio::sync::{broadcast, oneshot};

use crate::config::{
    APP_VERSION, BODY_GATE_GLOBAL, BODY_PEER_MAX, CHAT_MAX, CHAT_PREVIEW_CHARS,
    CHAT_READ_PERMITS, CHAT_TOTAL_MAX_CHARS, CHAT_WRITE_PERMITS, CHUNK_HINT, CONN_GLOBAL_MAX,
    DEFAULT_NICK, DEFAULT_PORT,
    DISCOVERY_SCAN_BATCH_HOSTS, DISCOVERY_SCAN_BATCH_PAUSE_MS, DISCOVERY_SCAN_TOTAL_MAX_HOSTS,
    DOWNLOAD_PERMITS, FILES_LIST_MAX, FILES_PERMITS, LOG_RATE_CAP, MSG_MAX_CHARS, NICK_MAX_CHARS,
    NOISY_GET_PATHS, PEER_BINDINGS_CAP, PIN_ENABLED_PREF_FILE, PIN_PREF_FILE, POLL_CHAT_MS,
    POLL_FILES_MS, POLL_LOGS_MS, POLL_STATUS_MS, PORT_PREF_FILE, PORT_PROBE_EXTRA, PORT_RANGE_END,
    PROBE_TABLE_CAP, PROTO_VERSION, SHARE_DIR_NAME, SHARE_DIR_NAME_LEGACY, SHARE_PREF_FILE,
    TICKET_FAIL_FREE, TICKET_FAIL_WINDOW_SECS, UPLOADERS_CAP, UPLOAD_FREE_CHECK_BYTES,
    UPLOAD_FREE_RESERVE_BYTES, UPLOAD_IDLE_TIMEOUT_SECS, UPLOAD_MAX_DEPTH,
    UPLOAD_MAX_DURATION_SECS, UPLOAD_META_PERMITS, UPLOAD_PART_META_SUFFIX, UPLOAD_PART_SUFFIX,
    UPLOAD_PART_TTL_SECS, UPLOAD_PERMITS, WS_PERMITS,
};
// 日志子系统在 logs.rs(2026-12-04 审查 P1-1 首块): 条目/环形队列/写入/限流/清空;
// server 各子模块经此 re-export + `use super::*` 取用, "来源→限流键"包装在 discovery。
pub(crate) use crate::logs::{
    clear_logs, log_admit_key, now_ts, push_log, push_log_err, push_log_lvl, push_log_lvl_mod,
    push_log_ok, push_log_warn, push_receipt_persist_fail, req_log,
};

// ---------------------------------------------------------------- //
// 模块拆分(P0 结构手术): 功能域独立子模块; pub use 保持 crate::server:: 原路径
// ---------------------------------------------------------------- //
pub(crate) mod assets;
pub(crate) mod baidu_ocr;
pub(crate) mod chat;
pub(crate) mod clipboard;
pub(crate) mod cloud_proxy;
pub(crate) mod commands;
pub(crate) mod contracts;
pub(crate) mod diagnostics;
pub(crate) mod discovery;
#[cfg(test)]
pub(crate) mod meta_evict_tests;
pub(crate) mod paths;
pub(crate) mod pin;
pub(crate) mod runtime;
#[cfg(test)]
pub(crate) mod tests;
pub(crate) mod transfer;
pub(crate) mod voice;
pub(crate) mod ws;
/// 客户端来源可读化: 回环地址指"本机", 局域网直接显示 IP(12-31 日志可读性优化)
pub(crate) fn peer_display(ip: &std::net::IpAddr) -> String {
    if ip.is_loopback() {
        "本机".to_string()
    } else {
        ip.to_string()
    }
}

/// 前端关键异常上报: 桌面壳/本机页面的 JS 异常写进服务日志环, 面板成为单一事实来源。
/// 仅回环来源可写 —— 局域网设备不得向服务日志注入伪造条目(防嫁祸/社会工程);
/// 限流复用 log_admit_key(回环单键 → 全局 60 条/分), 防异常风暴刷环。
async fn ui_log(
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
    body: String,
) -> Response {
    let peer = normalize_peer(addr.ip());
    if !peer.is_loopback() {
        return err(StatusCode::FORBIDDEN, "仅本机应用可上报日志");
    }
    if !log_admit_key(peer) {
        return err(StatusCode::TOO_MANY_REQUESTS, "上报过于频繁，请稍后再试");
    }
    // 手动解析 JSON(体量 <4KB; 避免 Json 提取器对 Content-Type 的 415 纠缠)
    let v: serde_json::Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(_) => return err(StatusCode::BAD_REQUEST, "请求体不是合法 JSON"),
    };
    let msg = v.get("msg").and_then(|x| x.as_str()).unwrap_or("").trim();
    if msg.is_empty() {
        return err(StatusCode::BAD_REQUEST, "缺少 msg");
    }
    let level = match v.get("level").and_then(|x| x.as_str()) {
        Some("warn") => "warn",
        Some("info") => "info",
        _ => "err",
    };
    let ctx = v.get("ctx").and_then(|x| x.as_str()).unwrap_or("").trim();
    let line = if ctx.is_empty() {
        msg.to_string()
    } else {
        format!("[{ctx}] {msg}")
    };
    push_log_lvl(level, format!("前端：{line}"));
    Json(serde_json::json!({ "ok": true })).into_response()
}



pub(crate) use assets::*;
pub(crate) use chat::*;
pub(crate) use clipboard::*;
pub(crate) use commands::*;
pub(crate) use contracts::*;
pub(crate) use diagnostics::*;
pub(crate) use discovery::*;
pub(crate) use paths::*;
pub(crate) use pin::*;
pub(crate) use runtime::*;
pub(crate) use transfer::*;
pub(crate) use voice::*;
pub(crate) use ws::*;
// ---------------------------------------------------------------- //
// 路由组装
// ---------------------------------------------------------------- //

/// JSON/表单请求在进入 handler 前就会缓冲 body；限大小之外再加一层全局许可，
/// 避免大量小请求同时把 axum 的 body 缓冲堆到内存上限。
fn body_gate() -> &'static tokio::sync::Semaphore {
    static S: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    S.get_or_init(|| tokio::sync::Semaphore::new(BODY_GATE_GLOBAL))
}
/// 单来源 body 许可: 只靠全局 32 个许可时, 一个 IP 开 32 条慢 body 就能
/// 把所有聊天/剪贴板/分享请求挤成 429。按来源再限 4 条, 并给 handler 30s
/// 超时, 超时/断连时许可随 Drop 释放。
fn body_peer_gate() -> &'static Mutex<HashMap<std::net::IpAddr, u32>> {
    static M: OnceLock<Mutex<HashMap<std::net::IpAddr, u32>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}
struct BodyPeerGuard(Option<std::net::IpAddr>);
impl Drop for BodyPeerGuard {
    fn drop(&mut self) {
        let Some(p) = self.0 else { return };
        let mut m = body_peer_gate().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = m.get_mut(&p) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                m.remove(&p);
            }
        }
    }
}
async fn body_gate_mw(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let path = req.uri().path();
    let body_route = matches!(
        path,
        "/api/chat"
            | "/api/discovery/probe"
            | "/api/clipboard"
            | "/api/share-ticket"
            | "/api/share/v5/claim"
            | "/api/media-session"
            | "/api/hello"
            | "/api/ocr/baidu"
    ) && req.method() == axum::http::Method::POST;
    if body_route {
        let peer = req
            .extensions()
            .get::<axum::extract::ConnectInfo<SocketAddr>>()
            .map(|ci| normalize_peer(ci.0.ip()));
        if let Some(p) = peer {
            let mut m = body_peer_gate().lock().unwrap_or_else(|e| e.into_inner());
            if m.len() > LOG_RATE_CAP {
                m.retain(|_, n| *n > 0);
            }
            // 与其它来源级限流一致按 /64 聚合; 用完整 IPv6 地址时一个 /64
            // 轮换 8 个地址就能占满全局 32 个 body 许可。
            let n = m.entry(rate_key(p)).or_insert(0);
            if *n >= BODY_PEER_MAX {
                return err(StatusCode::TOO_MANY_REQUESTS, "该设备请求过多，请稍后重试");
            }
            *n += 1;
        }
        let _peer_guard = BodyPeerGuard(peer.map(rate_key));
        let Ok(permit) = body_gate().try_acquire() else {
            return err(StatusCode::TOO_MANY_REQUESTS, "请求过多，请稍后重试");
        };
        let res =
            match tokio::time::timeout(std::time::Duration::from_secs(30), next.run(req)).await {
                Ok(r) => r,
                Err(_) => err(StatusCode::REQUEST_TIMEOUT, "请求处理超时"),
            };
        drop(permit);
        return res;
    }
    next.run(req).await
}

fn router(share: PathBuf) -> Router {
    use tower_http::compression::Predicate as _; // .and() 的扩展方法
    let mut run = [0u8; 16];
    fill_random(&mut run);
    let run = ShareRun(run.iter().map(|b| format!("{b:02x}")).collect());
    let router = Router::new()
        .route("/api/files", get(files))
        .route("/api/download/*name", get(download))
        .route("/api/upload", post(upload))
        .route("/api/upload_progress", get(upload_progress))
        .route("/api/upload_status", get(upload_status))
        .route("/api/upload_cancel", post(upload_cancel))
        .route("/api/delete/*name", delete(delete_file))
        // The new client must never send a conditional delete to a legacy
        // route that would ignore the condition.
        .route("/api/delete-bound/*name", delete(delete_file))
        // 单条消息 20 万字符(UTF-8 中文 3B/emoji 4B) + 引用快照最坏约 1.6MB;
        // 256KB 只够 ASCII 2 万字, 会把合法的中文 20 万字符请求提前 413。
        // 2MB 覆盖消息+引用, 具体长度仍由 MSG_MAX_CHARS 校验。
        .route(
            "/api/chat",
            get(chat_get)
                .post(chat_post)
                .layer(DefaultBodyLimit::max(2 * 1024 * 1024)),
        )
        .route("/api/chat/:id", delete(chat_delete))
        .route(
            "/api/clipboard",
            get(clipboard_get)
                .post(clipboard_post)
                .delete(clipboard_delete)
                .layer(DefaultBodyLimit::max(128 * 1024)),
        )
        .route(
            "/api/share-ticket",
            post(share_ticket).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/api/media-session",
            post(media_session).layer(DefaultBodyLimit::max(4 * 1024)),
        )
        .route(
            "/api/hello",
            post(device_hello).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route("/api/devices", get(device_list))
        .route(RECEIVER_CHECK, get(receiver_check))
        .route(
            "/api/discovery/probe",
            post(discovery_probe).layer(DefaultBodyLimit::max(4 * 1024)),
        )
        .route("/ws", get(ws_handler))
        .route("/api/voice/status", get(voice_status))
        .route("/api/voice/iat", get(voice_ws_handler))
        .route(
            "/api/ocr/baidu",
            post(crate::server::baidu_ocr::recognize)
                // 图片 body 上限与 handler 兜底一致(原始 ≤3MB ≈ base64 ≤4MB 百度约束)
                .layer(DefaultBodyLimit::max(3 * 1024 * 1024)),
        )
        .route("/api/info", get(info))
        .route("/api/control/status", get(ctrl_status))
        .route("/api/control/start", post(ctrl_start))
        .route("/api/control/stop", post(ctrl_stop))
        .route("/api/control/logs", get(ctrl_logs))
        .route("/api/control/logs/clear", post(ctrl_logs_clear))
        .route(
            "/api/control/favorites",
            get(ctrl_favorites_list).post(ctrl_favorites_add),
        )
        .route("/api/control/favorites/remove", post(ctrl_favorites_remove))
        .route(
            "/api/ui-log",
            post(ui_log).layer(DefaultBodyLimit::max(4 * 1024)),
        )
        .route("/favicon.ico", get(favicon_handler))
        // fallback 必须在 layer 之前注册: axum 的 Router::layer 不会包裹之后才
        // 替换的 fallback, 否则静态页面完全绕过 Host/Origin 校验与请求日志。
        .fallback(static_handler);
    #[cfg(all(feature = "share-desktop", desktop))]
    let router = router.merge(crate::share::api::router());
    router
        // 鉴权(log_middleware)必须早于 body 闸门: 未通过 PIN/Origin 的
        // 慢请求不能占用全局 body 许可。
        .layer(axum::middleware::from_fn(body_gate_mw))
        .layer(axum::middleware::from_fn(log_middleware))
        // 压缩只作用于内存体(JSON/HTML/CSS/JS)。带 Content-Disposition 的是文件
        // 下载/预览(流式文件体): 压缩流式体会产出空响应, 浏览器因此取消下载
        // (2026-12-05 六遍深查 P1, 12-04 引入 gzip 时回归)。文件多为已压缩格式,
        // 下载不压缩只影响传输编码, 响应内容与业务逻辑不变。
        .layer(
            tower_http::compression::CompressionLayer::new().compress_when(
                tower_http::compression::DefaultPredicate::new().and(
                    (|_status: StatusCode,
                      _version: axum::http::Version,
                      headers: &HeaderMap,
                      _ext: &axum::http::Extensions| {
                        !headers.contains_key(header::CONTENT_DISPOSITION)
                    })
                        as fn(
                            StatusCode,
                            axum::http::Version,
                            &HeaderMap,
                            &axum::http::Extensions,
                        ) -> bool,
                ),
            ),
        )
        .layer(tower_http::cors::CorsLayer::permissive()) // 桌面窗口跨源调用 API
        .layer(Extension(run))
        .with_state(share)
}
