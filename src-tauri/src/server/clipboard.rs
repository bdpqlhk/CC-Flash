//! 共享剪贴板: 同一服务下所有设备共用的显式文本板
//! 从 server.rs 拆出(P0 结构手术); 经 `use super::*` 回接 server 作用域,
//! crate 内路径 `crate::server::<item>` 由 server.rs 的 `pub use` 重导出保持不变。

use super::*;

// ---------------------------------------------------------------- //
// 共享剪贴板: 同一服务下的所有设备共用一格文本
//
// 局域网页面通常走 http://IP (非安全上下文), 浏览器会禁用 navigator.clipboard,
// 因此不能做"自动同步系统剪贴板"; 这里提供的是显式共享板:
//   任一端把文本贴进面板 → 服务端保存并广播 → 其他端一键复制(execCommand 兜底)。
// ---------------------------------------------------------------- //

pub(crate) const CLIP_MAX_CHARS: usize = 20_000;

#[derive(Clone, Serialize, Deserialize, Default)]
pub(crate) struct SharedClip {
    text: String,
    updated_at: f64,
    from: String,
}

static CLIP_FILE: OnceLock<PathBuf> = OnceLock::new();

pub(crate) fn shared_clip() -> &'static Mutex<SharedClip> {
    static CLIP: OnceLock<Mutex<SharedClip>> = OnceLock::new();
    CLIP.get_or_init(|| Mutex::new(load_persistent(&CLIP_FILE, "shared-clipboard.json")))
}

/// 剪贴板落盘串行化(与聊天历史同思路): 锁内只序列化, 慢 IO 走阻塞线程;
/// 序号保证迟到的旧快照不会覆盖新内容。
pub(crate) static CLIP_SAVE_SEQ: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
pub(crate) static CLIP_SAVED_SEQ: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
pub(crate) fn clip_save_lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}
pub(crate) fn clip_save_seq() -> u64 {
    CLIP_SAVE_SEQ.fetch_add(1, Ordering::SeqCst) + 1
}

pub(crate) fn schedule_clip_save(seq: u64, json: Option<Vec<u8>>) {
    let (Some(path), Some(json)) = (CLIP_FILE.get(), json) else {
        return;
    };
    let task = move || {
        let _g = clip_save_lock().lock().unwrap_or_else(|e| e.into_inner());
        if seq <= CLIP_SAVED_SEQ.load(Ordering::SeqCst) {
            return;
        }
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if write_secret_atomic(path, &json).is_ok() {
            CLIP_SAVED_SEQ.store(seq, Ordering::SeqCst);
        } else {
            // 不推进序号: 下一次更高序号的快照仍会重试, 同时必须让用户看到失败。
            push_log_err("共享剪贴板保存失败：请检查磁盘空间和权限".into());
        }
    };
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        drop(handle.spawn_blocking(task));
    } else {
        task();
    }
}

/// 退出/停服前同步落盘: 300ms 合并窗口内的最后一次写入不能因为进程结束而丢。
/// 调用方(停服/退出事件)不持有任何状态锁, 这里逐个快照后直接原子写。
pub fn flush_persistents() {
    flush_chat_storage();
    if let Some(path) = FILE_HISTORY.get() {
        // 快照与取序号必须在同一临界区: 分离时在途调度任务(200ms 合并窗口)可用
        // 更新的序号把本快照标记为已保存, 停服瞬间最后一条文件事件不落盘(终审 P3,
        // 与 chat 分支/调度侧同款修复对齐)
        let snapshot = {
            let q = file_events().lock().unwrap_or_else(|e| e.into_inner());
            serde_json::to_vec(&*q)
                .ok()
                .map(|json| (FILE_SAVE_SEQ.fetch_add(1, Ordering::SeqCst) + 1, json))
        };
        if let Some((seq, json)) = snapshot {
            // 与 schedule_file_events_save 共用 file_save_lock + 序号推进:
            // 停服/退出的直写不能被在途调度任务用旧快照覆盖(200ms 合并窗口内)
            let _g = file_save_lock().lock().unwrap_or_else(|e| e.into_inner());
            if seq > FILE_SAVED_SEQ.load(Ordering::SeqCst) {
                if write_secret_atomic(path, &json).is_ok() {
                    FILE_SAVED_SEQ.store(seq, Ordering::SeqCst);
                } else {
                    push_log_err("文件历史保存失败".into());
                }
            }
        }
    }
    if let Some(path) = CLIP_FILE.get() {
        // 快照与取号同临界区(fetch_add 专属序号): 用 load 会拿到在途调度任务的
        // 更大序号把本快照标成"已保存", 且直写旧快照会回滚新内容(终审第 6 遍 P3,
        // 第 4 遍只改了 file-events 分支, 本分支漏改 —— 与 chat/file-events 对齐)
        let snapshot = {
            let c = shared_clip().lock().unwrap_or_else(|e| e.into_inner());
            serde_json::to_vec(&*c)
                .ok()
                .map(|json| (clip_save_seq(), json))
        };
        if let Some((seq, json)) = snapshot {
            // 与 schedule_clip_save 共用 clip_save_lock + 序号推进
            let _g = clip_save_lock().lock().unwrap_or_else(|e| e.into_inner());
            if seq > CLIP_SAVED_SEQ.load(Ordering::SeqCst) {
                if write_secret_atomic(path, &json).is_ok() {
                    CLIP_SAVED_SEQ.store(seq, Ordering::SeqCst);
                } else {
                    push_log_err("共享剪贴板保存失败".into());
                }
            }
        }
    }
    // 账本: 快照+取号同临界区, 经专用保存锁与在途调度写互斥(2027-01-01 深检 P1)
    if let Some((seq, bytes)) = crate::server::discovery::upload_results_snapshot_with_seq() {
        crate::server::discovery::upload_results_write_locked(&crate::server::discovery::upload_results_file(), seq, &bytes);
    }
    // 设备绑定/最近设备/地址簿的常规保存有 3-5s 合并窗口; 退出前必须补一次,
    // 否则最后几秒的收藏/TOFU 绑定会丢(2026-12-03 深查 P3)。
    // peer_bindings(TOFU 安全表)/peer_cache: 快照+取号同临界区, 经保存锁与合并窗口
    // 调度写互斥 —— 退出直写不再被旧快照覆盖, 也不覆盖更新的调度快照
    // (2027-01-01 深检 P2, favorites/upload_results 同款)
    if let Some(path) = peer_bindings_file() {
        let (seq, json) = {
            let m = peer_bindings().lock().unwrap_or_else(|e| e.into_inner());
            (
                crate::server::discovery::persist_take_seq(),
                serde_json::to_vec(&*m).ok(),
            )
        };
        if let Some(json) = json {
            crate::server::discovery::persist_write_locked(
                crate::server::discovery::bindings_write_lock(),
                crate::server::discovery::bindings_saved(),
                &path,
                seq,
                &json,
                "设备绑定记录保存失败，重启后身份保护将重置",
            );
        }
    }
    if let Some(path) = peer_cache_file() {
        let (seq, json) = {
            let m = peer_cache().lock().unwrap_or_else(|e| e.into_inner());
            (
                crate::server::discovery::persist_take_seq(),
                serde_json::to_vec(&*m).ok(),
            )
        };
        if let Some(json) = json {
            crate::server::discovery::persist_write_locked(
                crate::server::discovery::peer_cache_write_lock(),
                crate::server::discovery::peer_cache_saved(),
                &path,
                seq,
                &json,
                "最近设备列表保存失败",
            );
        }
    }
    // 地址簿: 走统一 flush(与 favorites_save 的 300ms 合并线程互斥), 防旧快照覆盖
    if favorites_file().is_some() {
        crate::server::discovery::favorites_flush_now();
    }
    // 设备昵称/端口缓存(300ms 合并窗口): 退出前补写, 否则重启后恢复列表示
    // 旧昵称/旧端口(第二轮深检 P3)
    if let Some(path) = crate::server::discovery::device_nickname_file() {
        let (seq, json) = {
            let m = crate::server::discovery::device_nicknames()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            (
                crate::server::discovery::persist_take_seq(),
                serde_json::to_vec(&*m).ok(),
            )
        };
        if let Some(json) = json {
            crate::server::discovery::persist_write_locked(
                crate::server::discovery::nickname_write_lock(),
                crate::server::discovery::nickname_saved(),
                &path,
                seq,
                &json,
                "设备昵称保存失败",
            );
        }
    }
}

pub(crate) async fn clipboard_get() -> Response {
    let c = shared_clip()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "text": c.text,
            "updatedAt": c.updated_at,
            "from": c.from,
            "maxChars": CLIP_MAX_CHARS,
        })),
    )
        .into_response()
}

#[derive(serde::Deserialize)]
pub(crate) struct ClipIn {
    text: Option<String>,
    from: Option<String>,
}

pub(crate) async fn clipboard_post(
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
    Json(body): Json<ClipIn>,
) -> Response {
    let peer = normalize_peer(addr.ip());
    // 剪贴板含最高 2 万字且每次落盘: 限流防止单设备高频 POST 拖慢磁盘/worker。
    // 正常自动同步约 40 次/分钟, 240 次/分钟不会误伤。
    if !clip_admit(peer) {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "剪贴板更新过于频繁，请稍后再试",
        );
    }
    // 与聊天一样剥 NUL/U+0001 并截断: 内容来自客户端, 不能信任其长度/控制字符
    let raw_len = body.text.as_deref().map(|t| t.chars().count()).unwrap_or(0);
    let stripped = body
        .text
        .as_deref()
        .map(|t| t.chars().filter(|c| *c == '\0' || *c == '\u{1}').count())
        .unwrap_or(0);
    let text = body
        .text
        .unwrap_or_default()
        .chars()
        .filter(|c| *c != '\0' && *c != '\u{1}')
        .take(CLIP_MAX_CHARS)
        .collect::<String>();
    // 截断判定用"过滤控制字符后的长度"(take 恒截到上限, 不能反推):
    // 20005 字含 5 个 NUL 时实际无需截断, 不应报 truncated(第三轮 P3)
    let truncated = raw_len - stripped > CLIP_MAX_CHARS;
    if text.trim().is_empty() {
        return err(StatusCode::BAD_REQUEST, "剪贴板内容不能为空");
    }
    let from = body
        .from
        .unwrap_or_default()
        .trim()
        .chars()
        .filter(|c| *c != '\0' && !c.is_control())
        .take(NICK_MAX_CHARS)
        .collect::<String>();
    let (updated, save, seq) = {
        let mut c = shared_clip().lock().unwrap_or_else(|e| e.into_inner());
        c.text = text.clone();
        c.updated_at = now_f64();
        c.from = if from.is_empty() {
            DEFAULT_NICK.into()
        } else {
            from
        };
        // 锁内只序列化; 落盘交给阻塞线程。取号同样在锁内, 防止旧快照后落盘。
        let save = serde_json::to_vec(&*c).ok();
        let seq = if save.is_some() { clip_save_seq() } else { 0 };
        (c.updated_at, save, seq)
    };
    schedule_clip_save(seq, save);
    // 日志只记长度与来源, 不落内容 —— 共享剪贴板可能含密码/验证码
    push_log(format!(
        "共享剪贴板更新 {} 字 ← {}",
        text.chars().count(),
        peer
    ));
    broadcast_event("clipboard:changed");
    Json(serde_json::json!({ "ok": true, "updatedAt": updated, "truncated": truncated }))
        .into_response()
}

pub(crate) async fn clipboard_delete(
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
) -> Response {
    let peer = normalize_peer(addr.ip());
    // 与 POST 共用限流: 每次清空都会落盘 + 广播, 不能无限循环调用
    if !clip_admit(peer) {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "剪贴板更新过于频繁，请稍后再试",
        );
    }
    let (had_content, save, seq) = {
        let mut c = shared_clip().lock().unwrap_or_else(|e| e.into_inner());
        let had = !c.text.is_empty() || !c.from.is_empty();
        *c = SharedClip::default();
        let save = serde_json::to_vec(&*c).ok();
        let seq = if save.is_some() { clip_save_seq() } else { 0 };
        (had, save, seq)
    };
    if !had_content {
        // 已经是空槽: 跳过磁盘写与广播, 高频空删除不再制造 I/O/广播风暴
        return Json(serde_json::json!({ "ok": true })).into_response();
    }
    schedule_clip_save(seq, save);
    push_log("共享剪贴板已清空".into());
    broadcast_event("clipboard:changed");
    Json(serde_json::json!({ "ok": true })).into_response()
}
