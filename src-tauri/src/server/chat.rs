//! 聊天: 消息/文件事件持久化(原全局状态段) + WS 聊天通道
//! 从 server.rs 拆出(P0 结构手术); 经 `use super::*` 回接 server 作用域,
//! crate 内路径 `crate::server::<item>` 由 server.rs 的 `pub use` 重导出保持不变。

use super::*;

// ---------------------------------------------------------------- //
// 全局状态
// ---------------------------------------------------------------- //

#[derive(Clone, Deserialize, Serialize)]
pub struct ChatMsg {
    pub id: u64,
    pub nickname: String,
    pub message: String,
    pub timestamp: f64,
    /// 来源 IP 只用于服务端日志, 不落盘也不下发给客户端
    #[serde(skip_serializing, default)]
    #[allow(dead_code)]
    pub ip: String,
    /// 引用回复: 被引用消息的快照(昵称 + 内容), 原消息删除后引用仍可读
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<ChatQuote>,
    /// 客户端幂等键: 响应丢失后的同一条消息重试沿用同一 id, 服务端据此去重。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// 稳定的发送方标识(浏览器/壳本地生成): 用于判断"这条是不是我发的",
    /// 不再用昵称比较(同昵称多设备/改昵称后旧消息会错位)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_id: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct ChatQuote {
    pub id: u64,
    pub nickname: String,
    pub message: String,
    /// 直发场景由客户端快照兜底, 来源不可验证; 前端加“外部引用”标记
    #[serde(default)]
    pub external: bool,
}

/// 文件投递事件：与文本聊天分开持久化，避免整目录上传把 200 条聊天上限挤爆；
/// GET /api/chat 一并下发，客户端在时间线里渲染为可下载/分享的文件卡片。
/// 刷新浏览器或重启 App 后仍能看到"发送过哪些文件"。
#[derive(Clone, Deserialize, Serialize)]
pub struct FileEvent {
    pub name: String,
    pub size: u64,
    #[serde(default)]
    pub uploader: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_id: Option<String>,
    pub timestamp: f64,
}

pub(crate) const FILE_EVENT_MAX: usize = 200;

// 目录标识仅写本地历史，不进入 ChatList。旧记录无法确定归属，保留但不匹配。
#[derive(Deserialize, Serialize)]
pub(crate) struct StoredFileEvent {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scope: String,
    #[serde(flatten)]
    pub event: FileEvent,
}

pub(crate) async fn file_scope(share: &Path) -> String {
    use sha2::{Digest, Sha256};
    let root = tokio::fs::canonicalize(share).await;
    let path = root.as_deref().unwrap_or(share);
    format!("{:x}:", Sha256::digest(path.as_os_str().as_encoded_bytes()))
}

// 仅成功加载或确认首次创建后发布可写路径。
pub(crate) static FILE_HISTORY: OnceLock<PathBuf> = OnceLock::new();

pub(crate) fn load_persistent<T: Default + serde::de::DeserializeOwned>(
    writable: &OnceLock<PathBuf>,
    name: &str,
) -> T {
    if cfg!(test) {
        return T::default();
    }
    let Some(dir) = ui_pref_dir() else {
        push_log_err(format!("{name} 配置目录不可用，本次仅保存在内存中"));
        return T::default();
    };
    load_persistent_at(writable, dir.join(name))
}

pub(super) fn load_persistent_at<T: Default + serde::de::DeserializeOwned>(
    writable: &OnceLock<PathBuf>,
    path: PathBuf,
) -> T {
    match read_persistent_at(&path) {
        Ok(value) => {
            let _ = writable.set(path);
            value
        }
        Err(reason) => {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            push_log_err(format!(
                "{name} {reason}，原件未改动，本次仅保存在内存中；请备份并修复后重启应用"
            ));
            T::default()
        }
    }
}

fn read_persistent_at<T: Default + serde::de::DeserializeOwned>(
    path: &Path,
) -> Result<T, &'static str> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| "解析失败"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
            _ => Err("读取失败"),
        },
        Err(_) => Err("读取失败"),
    }
}

pub(crate) fn file_events() -> &'static Mutex<VecDeque<StoredFileEvent>> {
    static F: OnceLock<Mutex<VecDeque<StoredFileEvent>>> = OnceLock::new();
    F.get_or_init(|| Mutex::new(load_persistent(&FILE_HISTORY, "file-history.json")))
}

pub(crate) fn schedule_chat_next_id_save(id: u64) {
    static PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let Some(Some(paths)) = CHAT_STORAGE.paths.get() else {
        return;
    };
    let path = &paths.next_id;
    if PENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(500));
        loop {
            // 与 flush_persistents 的 chat-next-id 直写共用同一把锁:
            // 否则停服/退出 flush 的新值与调度线程的旧值仍可乱序落盘
            let (cur, ok) = {
                let _g = chat_save_lock().lock().unwrap_or_else(|e| e.into_inner());
                let cur = NEXT_CHAT_ID.load(Ordering::SeqCst).max(id);
                (
                    cur,
                    write_secret_atomic(path, cur.to_string().as_bytes()).is_ok(),
                )
            };
            if !ok {
                // 写失败不空转重试(否则磁盘故障+持续发消息会变成热自旋):
                // 下一条消息会重新调度, 停服/退出还有 flush_persistents 兜底
                PENDING.store(false, Ordering::SeqCst);
                push_log_err("聊天 id 高水位落盘失败：重启后可能复用已删除消息的 id".into());
                return;
            }
            // 先放行再检查：放行前合并的更新在这里可见，放行后的更新可自行调度。
            // 若已有新线程接手，不再写盘，也不能清掉它的 PENDING。
            PENDING.store(false, Ordering::SeqCst);
            if NEXT_CHAT_ID.load(Ordering::SeqCst) <= cur || PENDING.swap(true, Ordering::SeqCst) {
                return;
            }
        }
    });
}

fn trim_chat_history(q: &mut VecDeque<ChatMsg>) {
    let mut total = chat_history_chars(q);
    while q.len() > CHAT_MAX || total > CHAT_TOTAL_MAX_CHARS {
        let Some(old) = q.pop_front() else { break };
        total = total.saturating_sub(chat_msg_chars(&old));
    }
}

/// 聊天历史落盘串行化: 调用方在锁内只做内存序列化, 慢磁盘 IO 交给 spawn_blocking。
/// 序号保证"较新的快照不会被迟到的旧写覆盖"; 固定 tmp 名由保存锁串行化, 不会互相踩踏。
pub(crate) static CHAT_SAVE_SEQ: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
pub(crate) fn chat_save_lock() -> &'static Mutex<u64> {
    static SAVED_SEQ: Mutex<u64> = Mutex::new(0);
    &SAVED_SEQ
}

pub(crate) fn chat_history_json(msgs: &[ChatMsg]) -> Option<Vec<u8>> {
    serde_json::to_vec(msgs).ok()
}

pub(crate) fn write_chat_history_bytes(path: &Path, json: &[u8]) -> bool {
    if let Some(dir) = path.parent() {
        if std::fs::create_dir_all(dir).is_err() {
            return false;
        }
    }
    // 内部是"临时文件 + fsync + 原子 rename"; 失败必须返回 false,
    // 否则序号继续前移, 下一次更旧/更小快照也可能被误认为已落盘。
    write_secret_atomic(path, json).is_ok()
}

/// 异步落盘: 聊天 handler 不再在 async 上下文里做磁盘 IO(共享目录/磁盘忙时
/// 会阻塞 tokio worker, 拖慢 WS 心跳与所有 API)。首次调用后按序号串行写。
pub(crate) fn chat_save_seq() -> u64 {
    CHAT_SAVE_SEQ.fetch_add(1, Ordering::SeqCst) + 1
}

pub(crate) fn commit_chat_snapshot(
    saved: &Mutex<u64>,
    seq: u64,
    write: impl FnOnce() -> bool,
) -> bool {
    let mut saved = saved.lock().unwrap_or_else(|e| e.into_inner());
    if seq <= *saved {
        return true;
    }
    if !write() {
        return false;
    }
    *saved = seq;
    true
}

pub(crate) fn persist_chat_snapshot(path: &Path, seq: u64, json: &[u8]) {
    if !commit_chat_snapshot(chat_save_lock(), seq, || {
        write_chat_history_bytes(path, json)
    }) {
        push_log_err("聊天历史落盘失败：请检查磁盘空间/权限，当前消息可能在重启后丢失".into());
    }
}

pub(crate) fn schedule_chat_save(seq: u64, json: Option<Vec<u8>>) {
    let (Some(Some(paths)), Some(json)) = (CHAT_STORAGE.paths.get(), json) else {
        return;
    };
    let path = &paths.history;
    let task = move || {
        // 300ms 合并窗口: 连续发送/粘贴时只落最新快照(序号检查会跳过旧任务),
        // 避免 20 万字消息配合大历史时每条都整段重写 + fsync。
        std::thread::sleep(std::time::Duration::from_millis(300));
        persist_chat_snapshot(path, seq, &json);
    };
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        drop(handle.spawn_blocking(task));
    } else {
        task();
    }
}

/// 文件事件的落盘与聊天同款：合并窗口 + 序号，确保迟到的旧快照不会覆盖新快照。
pub(crate) static FILE_SAVE_SEQ: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
pub(crate) static FILE_SAVED_SEQ: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
pub(crate) fn file_save_lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

pub(crate) fn schedule_file_events_save() {
    let Some(path) = FILE_HISTORY.get() else {
        return;
    };
    // 快照与取号必须同一临界区: 否则旧快照可能拿到更大序号最后落盘。
    let (json, seq) = {
        let q = file_events().lock().unwrap_or_else(|e| e.into_inner());
        match serde_json::to_vec(&*q) {
            Ok(j) => (j, FILE_SAVE_SEQ.fetch_add(1, Ordering::SeqCst) + 1),
            Err(e) => {
                push_log_err(format!("文件历史序列化失败：{e}"));
                return;
            }
        }
    };
    let task = move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let _g = file_save_lock().lock().unwrap_or_else(|e| e.into_inner());
        if seq <= FILE_SAVED_SEQ.load(Ordering::SeqCst) {
            return;
        }
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if write_secret_atomic(path, &json).is_ok() {
            FILE_SAVED_SEQ.store(seq, Ordering::SeqCst);
        } else {
            push_log_err(
                "文件历史落盘失败：请检查磁盘空间/权限，当前文件消息可能在重启后丢失".into(),
            );
        }
    };
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        drop(handle.spawn_blocking(task));
    } else {
        task();
    }
}

/// 上传完成后记账为一条"文件消息"，并广播 chat:new 让所有端刷新时间线。
pub(crate) fn record_file_event(
    scope: &str,
    name: String,
    size: u64,
    uploader: String,
    sender_id: Option<String>,
) {
    let key = format!("{scope}{name}");
    for (cache, value) in [
        (uploaders(), Some(uploader.as_str())),
        (uploader_senders(), sender_id.as_deref()),
    ] {
        let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(val) = value.filter(|v| !v.is_empty()) {
            evict_oldest_meta(&mut map, UPLOADERS_CAP - 1_000);
            map.insert(
                key.clone(),
                UpMeta {
                    val: val.to_owned(),
                    seq: next_meta_seq(),
                },
            );
        } else {
            map.remove(&key);
        }
    }
    {
        let mut q = file_events().lock().unwrap_or_else(|e| e.into_inner());
        // 同名重传只保留最新一条: 否则同一路径会在时间线里出现多张卡片
        q.retain(|e| e.scope != scope || e.event.name != name);
        q.push_back(StoredFileEvent {
            scope: scope.to_owned(),
            event: FileEvent {
                name,
                size,
                uploader,
                sender_id,
                timestamp: now_f64(),
            },
        });
        while q.len() > FILE_EVENT_MAX {
            q.pop_front();
        }
    }
    schedule_file_events_save();
    broadcast_event("chat:new");
}

/// 单调递增的消息 id: 删除最新一条后绝不复用它的 id —— 另一端未及时刷新的
/// "删除 id=X" 会把刚发出的新消息误删。
/// 上次退出是否正常(true=优雅退出/用户主动停止; false=崩溃/被杀)。用于
/// 启动时判断是否需要额外告警"上次可能异常退出, 部分文件可能残留"。P5 崩溃自检。
pub(crate) static NEXT_CHAT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 分配下一条聊天消息 id。落盘调度(schedule_chat_next_id_save 会 spawn OS 线程)
/// 由调用方在锁外调用 —— 不能在 chat_log 临界区内起线程(遍2 P3-6)。
pub(crate) fn next_chat_id() -> u64 {
    NEXT_CHAT_ID.fetch_add(1, Ordering::SeqCst) + 1
}

/// 单条消息计入历史预算的字符数(昵称 + 正文 + 引用快照)。
pub(crate) fn chat_msg_chars(m: &ChatMsg) -> usize {
    m.nickname.chars().count()
        + m.message.chars().count()
        + m.quote
            .as_ref()
            .map(|q| q.nickname.chars().count() + q.message.chars().count())
            .unwrap_or(0)
}
pub(crate) fn chat_history_chars(q: &VecDeque<ChatMsg>) -> usize {
    q.iter().map(chat_msg_chars).sum()
}

struct ChatPaths {
    history: PathBuf,
    next_id: PathBuf,
}

#[derive(Clone, Copy)]
enum ChatAccess {
    Read,
    Write,
}

#[derive(Default)]
struct ChatStorage {
    log: Mutex<VecDeque<ChatMsg>>,
    readable: OnceLock<()>,
    // Published only after both files are read and the recovered state is installed.
    // A published None is the in-memory backend used by existing unit tests.
    paths: OnceLock<Option<ChatPaths>>,
    retry_after: Mutex<Option<std::time::Instant>>,
}

static CHAT_STORAGE: std::sync::LazyLock<ChatStorage> =
    std::sync::LazyLock::new(ChatStorage::default);

impl ChatStorage {
    fn ready_log(&self, access: ChatAccess) -> Option<&Mutex<VecDeque<ChatMsg>>> {
        match access {
            ChatAccess::Read => self.readable.get().map(|_| &self.log),
            ChatAccess::Write => self.paths.get().map(|_| &self.log),
        }
    }

    fn try_load(
        &self,
        now: std::time::Instant,
        dir: impl FnOnce() -> Option<PathBuf>,
        next_id: &std::sync::atomic::AtomicU64,
        access: ChatAccess,
    ) {
        if self.ready_log(access).is_some() {
            return;
        }
        // Avoid piling up blocking workers behind a slow read; a later request retries.
        let Ok(mut retry_after) = self.retry_after.try_lock() else {
            return;
        };
        if self.ready_log(access).is_some() || retry_after.is_some_and(|deadline| now < deadline) {
            return;
        }
        let load = || {
            let dir = dir().ok_or("配置目录不可用")?;
            std::fs::create_dir_all(&dir).map_err(|_| "配置目录不可用")?;
            let paths = ChatPaths {
                history: dir.join("chat-history.json"),
                next_id: dir.join("chat-next-id"),
            };
            // Re-read history on write recovery: the operator may have repaired
            // it since the read-only snapshot was loaded.
            let mut log: VecDeque<ChatMsg> =
                read_persistent_at(&paths.history).map_err(|_| "无法加载聊天历史")?;
            let history_max = log.iter().map(|m| m.id).max().unwrap_or(0);
            trim_chat_history(&mut log);
            *self.log.lock().unwrap_or_else(|e| e.into_inner()) = log;
            let _ = self.readable.set(());
            if matches!(access, ChatAccess::Write) {
                let high_water: u64 =
                    read_persistent_at(&paths.next_id).map_err(|_| "无法加载聊天 ID 高水位")?;
                next_id.store(history_max.max(high_water), Ordering::SeqCst);
                let _ = self.paths.set(Some(paths));
            }
            Ok::<_, &str>(())
        };
        if let Err(reason) = load() {
            *retry_after = Some(std::time::Instant::now() + std::time::Duration::from_secs(1));
            push_log_err(format!("{reason}，原件未改动；修复后将重试"));
        }
    }
}

fn load_chat_storage(access: ChatAccess) {
    if cfg!(test) {
        let _ = CHAT_STORAGE.readable.set(());
        let _ = CHAT_STORAGE.paths.set(None);
    } else {
        CHAT_STORAGE.try_load(
            std::time::Instant::now(),
            ui_pref_dir,
            &NEXT_CHAT_ID,
            access,
        );
    }
}

pub(crate) fn chat_log() -> &'static Mutex<VecDeque<ChatMsg>> {
    load_chat_storage(ChatAccess::Write);
    &CHAT_STORAGE.log
}

async fn ready_chat_log(access: ChatAccess) -> Option<&'static Mutex<VecDeque<ChatMsg>>> {
    if CHAT_STORAGE.ready_log(access).is_none() {
        let _ = tokio::task::spawn_blocking(move || load_chat_storage(access)).await;
    }
    CHAT_STORAGE.ready_log(access)
}

fn chat_storage_unavailable() -> Response {
    err(
        StatusCode::SERVICE_UNAVAILABLE,
        "聊天存储暂不可用，请稍后重试",
    )
}

pub(crate) fn flush_chat_storage() {
    let Some(Some(paths)) = CHAT_STORAGE.paths.get() else {
        return;
    };
    let snapshot = {
        let q = CHAT_STORAGE.log.lock().unwrap_or_else(|e| e.into_inner());
        chat_history_json(&q.iter().cloned().collect::<Vec<_>>())
            .map(|json| (chat_save_seq(), json))
    };
    if let Some((seq, json)) = snapshot {
        persist_chat_snapshot(&paths.history, seq, &json);
    }
    let _g = chat_save_lock().lock().unwrap_or_else(|e| e.into_inner());
    let id = NEXT_CHAT_ID.load(Ordering::SeqCst);
    if write_secret_atomic(&paths.next_id, id.to_string().as_bytes()).is_err() {
        push_log_err("聊天 id 高水位落盘失败".into());
    }
}

// ---------------------------------------------------------------- //
// WebSocket: 事件推送(聊天/列表/状态), 轮询为降级通道
// ---------------------------------------------------------------- //

/// WS 发送带超时: 慢客户端/半开连接不读数据时，send 会在内核缓冲上长时间挂起；
/// 不设超时会被单个连接长期占用 WS 许可与任务，拖垮其他客户端。
pub(crate) async fn ws_try_send(
    socket: &mut axum::extract::ws::WebSocket,
    msg: axum::extract::ws::Message,
) -> bool {
    matches!(
        tokio::time::timeout(std::time::Duration::from_secs(5), socket.send(msg)).await,
        Ok(Ok(()))
    )
}

pub(crate) async fn ws_handler(
    ws: axum::extract::ws::WebSocketUpgrade,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
) -> Response {
    let peer = normalize_peer(addr.ip());
    // 连接数上限: 超限直接拒绝, 避免大量空闲连接拖垮服务
    let Ok(ws_permit) = ws_permits().try_acquire() else {
        return err(StatusCode::SERVICE_UNAVAILABLE, "WS 连接数已达上限");
    };
    // 单来源最多 8 条: 全局 64 条否则会被一台设备一次性占满, 其他客户端
    // 永久 503(实时聊天/设备在线态全部失效)。
    let Some(ws_peer_slot) = peer_slot_try_acquire(peer, 8, PeerSlotKind::Ws) else {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "该设备 WS 连接过多，请稍后再试",
        );
    };
    let mut rx = event_bus().subscribe();
    let mut kick = ws_kick().subscribe();
    // log_admit 限流: 高频连断 /ws 会刷满 routine 日志区(1800 条), 挤掉业务事件可见性
    if log_admit(peer) {
        push_log(format!("WS 连接建立 ← {}", peer_display(&peer)));
    }
    // 入站帧不需要数据: 默认 64MiB 消息上限 + panic=abort 意味着少数连接即可 OOM
    let ws = ws.max_message_size(64 * 1024).max_frame_size(16 * 1024);
    ws.on_upgrade(move |mut socket: axum::extract::ws::WebSocket| async move {
        let _ws_permit = ws_permit;
        let _ws_peer_slot = ws_peer_slot;
        // 应用层心跳: 半开连接(漫游/AP 休眠)靠它暴露, 客户端看门狗据此强制重连
        let mut hb = tokio::time::interval(std::time::Duration::from_secs(15));
        loop {
            // 停服信号存在订阅竞态(广播不重放): 在 kick 发出后才 subscribe 的连接
            // 永远收不到, 会一直占着 ws 许可。每轮循环直接以运行状态兜底, 最迟
            // 15s(心跳)退出, 反复启停不会再累积泄漏。
            if !is_running() {
                break;
            }
            tokio::select! {
                _ = kick.recv() => break, // 停服: 主动断开, 别让优雅关闭等挂起的连接
                _ = hb.tick() => {
                    if !ws_try_send(
                        &mut socket,
                        axum::extract::ws::Message::Text("{\"type\":\"hb\"}".into()),
                    )
                    .await
                    {
                        break;
                    }
                }
                ev = rx.recv() => match ev {
                    Ok(msg) => {
                        if !ws_try_send(&mut socket, axum::extract::ws::Message::Text(msg)).await {
                            break;
                        }
                    }
                    // 慢消费者: 事件已丢, 明确通知客户端立即全量同步 —— WS 在线时
                    // 前端停掉了轮询, 静默跳过会让界面永久停在旧状态。
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if !ws_try_send(
                            &mut socket,
                            axum::extract::ws::Message::Text(
                                "{\"type\":\"sync:needed\"}".into(),
                            ),
                        )
                        .await
                        {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                incoming = socket.recv() => match incoming {
                    Some(Ok(axum::extract::ws::Message::Ping(p))) => {
                        if !ws_try_send(&mut socket, axum::extract::ws::Message::Pong(p)).await {
                            break;
                        }
                    }
                    Some(Ok(axum::extract::ws::Message::Close(_))) | None => break,
                    _ => {}
                },
            }
        }
        // 循环退出(停服踢出/发送失败/客户端主动关闭)只记一条断开。
        // 该日志必须在循环体之外: 放在体内会让每 15s 心跳 / 每条广播 / 每个 Ping
        // 都记一条"连接断开", 数小时即可刷爆 2000 条日志环并挤掉 pin 锁定等审计事件
        if log_admit(peer) {
            push_log(format!("WS 连接断开 ← {}", peer_display(&peer)));
        }
    })
}

/// 下发给前端的可调参数: config.rs 为唯一事实, 前端收到后覆盖本地兜底值(消灭双写漂移)
pub(crate) fn frontend_config() -> FrontendConfig {
    FrontendConfig {
        nick_max: NICK_MAX_CHARS,
        msg_max: MSG_MAX_CHARS,
        default_nick: DEFAULT_NICK.into(),
        chat_max: CHAT_MAX,
        poll: PollIntervals {
            chat: POLL_CHAT_MS,
            files: POLL_FILES_MS,
            status: POLL_STATUS_MS,
            logs: POLL_LOGS_MS,
        },
    }
}

/// 偏好 schema 版本(P2-17): 迁移管线唯一入口 —— ui_pref_dir 首次调用时执行一次。
/// 步骤表按版本递增追加; 新增迁移在 STEPS 里加一段即可, 不再散落特例。
pub(crate) const PREFS_SCHEMA_VERSION: u32 = 1;
pub(crate) static PREFS_MIGRATED: OnceLock<()> = OnceLock::new();

pub(crate) fn prefs_migrate_once() {
    if PREFS_MIGRATED.get().is_some() {
        return;
    }
    let dir = match pref_dir_raw() {
        Some(d) => d,
        None => return,
    };
    let _ = std::fs::create_dir_all(&dir);
    let vfile = dir.join("pref-schema-version");
    let _ver = std::fs::read_to_string(&vfile)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    // step 1 (v0→1): 历史实现是在**配置目录**内把 SHARE_DIR_NAME_LEGACY 改名为
    // SHARE_DIR_NAME, 但共享目录从不存于配置目录(真实迁移在 default_share_dir:
    // $HOME/Wlan-Flash-Transfer → $HOME/CC-Flash)。该步实为空操作, 且配置目录若
    // 恰好存在同名目录会被误改名 —— 删除逻辑, 仅保留版本推进(第二轮深检 P3)。
    let _ = std::fs::write(&vfile, PREFS_SCHEMA_VERSION.to_string());
    let _ = PREFS_MIGRATED.set(());
}

pub(crate) fn pref_dir_raw() -> Option<PathBuf> {
    // 平台推导与 ui_pref_dir 同源(单一出处); 每平台分支以 return 提前收敛。
    // Android/iOS 壳: 用 lib.rs 启动时注入的平台数据目录 —— 本函数是聊天/文件历史/
    // 剪贴板/发现身份/TOFU/地址簿等 10 个持久化消费点的单一出处, 缺 mobile 分支
    // 会让手机壳这些数据全部只驻内存, 重启即清空(终审第 2 遍 P2)。
    #[cfg(any(target_os = "android", target_os = "ios"))]
    if let Some(d) = crate::server::ws::platform_default_dir() {
        return Some(d.to_path_buf());
    }
    // debug 构建(本地验证包)必须与正式包使用不同数据目录: 否则两者共用
    // discovery-id, 同时运行会让对端把同一 id 看到两个端口, 发送预检
    // (discoveredPeer 按 id 精确单条匹配)直接判"目标已更改", 且地址簿/收藏互相污染。
    // 三大桌面平台的目录段都用它; android/ios 走上方 platform_default_dir 提前返回
    // (2026-12-22 CI 两轮实锤: 门控窄了 linux E0425, 宽了安卓 unused —— 精确口径)
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let dir_name = if cfg!(debug_assertions) {
        "com.ccflash.app.debug"
    } else {
        "com.ccflash.app"
    };
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var("HOME").ok()?;
        Some(
            Path::new(&home)
                .join("Library/Application Support")
                .join(dir_name),
        )
    }
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var("APPDATA").ok()?;
        Some(Path::new(&base).join(dir_name))
    }
    #[cfg(target_os = "linux")]
    {
        let base = std::env::var("XDG_CONFIG_HOME")
            .ok()
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var("HOME")
                    .ok()
                    .map(|h| Path::new(&h).join(".config"))
            })?;
        Some(base.join(dir_name))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        None
    }
}

pub(crate) fn ui_pref_dir() -> Option<PathBuf> {
    prefs_migrate_once();
    pref_dir_raw()
}

pub(crate) fn read_ui_pref(key: &str) -> Option<String> {
    let p = ui_pref_dir()?.join(format!("pref-{key}"));
    std::fs::read_to_string(p)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// UI 主题偏好要读 2 个 pref 文件: 本文件自律"async handler 内不做同步磁盘 IO"
/// (慢速网络 home/休眠外接盘上一次 open+read 可挂数百 ms, 而本接口被前端 2.5s 轮询),
/// 合并为一次 spawn_blocking(审查 S6)
pub(crate) async fn ui_prefs_async() -> (Option<String>, Option<String>) {
    tokio::task::spawn_blocking(|| (read_ui_pref("ui-theme"), read_ui_pref("ui-mode")))
        .await
        .unwrap_or((None, None))
}

pub(crate) async fn info() -> Response {
    let snapshot = service_snapshot();
    // pinEnabled 只暴露"是否开启", 不下发码值 —— 浏览器/移动壳据此清理本地陈旧配对码
    let pin_enabled = access_pin()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some();
    let (ui_theme, ui_mode) = ui_prefs_async().await;
    Json(InfoResponse {
        ip: snapshot.ip,
        port: snapshot.port,
        running: snapshot.running,
        phase: snapshot.phase,
        version: APP_VERSION.into(),
        config: frontend_config(),
        pin_enabled,
        open_lan: open_lan(),
        lan_active: LAN_ACTIVE.load(Ordering::Relaxed),
        ui_theme,
        ui_mode,
    })
    .into_response()
}

pub(crate) async fn ctrl_status() -> Response {
    let snapshot = service_snapshot();
    let (ui_theme, ui_mode) = ui_prefs_async().await;
    // HTTP 状态不携带共享目录、PIN 码值和磁盘信息; 与桌面 IPC 的敏感字段边界不变。
    Json(InfoResponse {
        ip: snapshot.ip,
        port: snapshot.port,
        running: snapshot.running,
        phase: snapshot.phase,
        version: APP_VERSION.into(),
        config: frontend_config(),
        pin_enabled: access_pin()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some(),
        open_lan: open_lan(),
        lan_active: LAN_ACTIVE.load(Ordering::Relaxed),
        ui_theme,
        ui_mode,
    })
    .into_response()
}

// ---------------------------------------------------------------- //
// 聊天 REST API(自 api.rs 并入): GET/POST/DELETE /api/chat 与引用清洗
// ---------------------------------------------------------------- //

/// 聊天列表的借用视图: 直接序列化 `&ChatMsg`, 不再逐条 clone 成
/// `serde_json::Value`。历史上限 200 条 / 200 万字符, 旧实现会在锁内
/// 复制一遍全部字符串再构造 Value 树, 多客户端并发拉取时峰值内存翻倍。
#[derive(serde::Serialize)]
pub(crate) struct ChatList<'a> {
    messages: Vec<&'a ChatMsg>,
    /// 文件投递事件(独立上限 200 条): 与文本消息一起下发, 客户端渲染为文件卡片
    files: Vec<FileEvent>,
}

pub(crate) async fn chat_get(
    State(share): State<PathBuf>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
) -> Response {
    let peer = super::discovery::normalize_peer(addr.ip());
    let Ok(_permit) = chat_read_permits().try_acquire() else {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "聊天历史读取并发过多，请稍后重试",
        );
    };
    // 单来源槽位(限 2): 单设备并发慢速拉取(单次响应可达数 MB)不得占满全局闸,
    // 挤掉其他设备的聊天读取(终审第 4 遍 P3, 第 5 遍复核补齐丢失的修复)
    let _peer_slot = super::ws::peer_slot_try_acquire(peer, 2, super::ws::PeerSlotKind::ChatRead);
    if _peer_slot.is_none() {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "该设备聊天读取并发过多，请稍后重试",
        );
    }
    let Some(log) = ready_chat_log(ChatAccess::Read).await else {
        return chat_storage_unavailable();
    };
    let scope = file_scope(&share).await;
    chat_list_response(log, file_events(), &scope)
}

fn chat_list_response(
    log: &Mutex<VecDeque<ChatMsg>>,
    transfers: &Mutex<VecDeque<StoredFileEvent>>,
    scope: &str,
) -> Response {
    // 锁内只做快照克隆, 序列化(约 200 条 × 数千字)放到锁外: async worker
    // 持 std Mutex 整段 to_vec 会占住运行时线程, 与聊天写入互相拖累
    let msgs: Vec<ChatMsg> = log
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .cloned()
        .collect();
    let files = transfers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|e| e.scope == scope)
        .map(|e| e.event.clone())
        .collect();
    // ip 仅进服务端日志, 不随接口下发 —— 局域网内没必要让所有客户端互相看到地址
    let body = match serde_json::to_vec(&ChatList {
        messages: msgs.iter().collect(),
        files,
    }) {
        Ok(b) => b,
        Err(e) => {
            push_log_err(format!("聊天历史序列化失败：{e}"));
            return err(StatusCode::INTERNAL_SERVER_ERROR, "聊天历史序列化失败");
        }
    };
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

#[derive(serde::Deserialize)]
pub(crate) struct ChatIn {
    pub(crate) nickname: Option<String>,
    pub(crate) message: String,
    /// 引用回复: 客户端传被引用消息的快照; 字段全部可选, 旧客户端不传即普通消息
    #[serde(default)]
    pub(crate) quote: Option<ChatQuoteIn>,
    /// 客户端幂等键(旧客户端不传则不去重)
    #[serde(default, alias = "clientId")]
    pub(crate) client_id: Option<String>,
    /// 稳定发送方 id(旧客户端不传则为 None, 前端回退昵称判断)
    #[serde(default, alias = "senderId")]
    pub(crate) sender_id: Option<String>,
    /// 直发通道标记: 仅直发允许客户端引用快照兜底(前端标记“外部引用”)
    #[serde(default, alias = "directQuote")]
    pub(crate) direct_quote: Option<bool>,
}

/// 引用预览最多保留 200 个字符(与前端 startQuote 的 clampChars(200) 一致)。
pub(crate) const QUOTE_PREVIEW_CHARS: usize = 200;
pub(crate) fn quote_text(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| *c != '\0' && *c != '\u{1}')
        .collect();
    let mut out: String = cleaned.chars().take(QUOTE_PREVIEW_CHARS).collect();
    if cleaned.chars().count() > QUOTE_PREVIEW_CHARS {
        out.push('…');
    }
    out
}

#[derive(serde::Deserialize)]
pub(crate) struct ChatQuoteIn {
    id: Option<u64>,
    // 直发目标没有本机历史, 或原消息已滚出 200 条窗口时用快照兜底;
    // 房间内 id 命中时仍以服务端历史为准(防伪造)
    #[serde(default)]
    nickname: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

pub(crate) async fn chat_post(
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
    Json(body): Json<ChatIn>,
) -> Response {
    let peer = normalize_peer(addr.ip());
    let Ok(_permit) = chat_write_permits().try_acquire() else {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "消息发送并发过多，请稍后重试",
        );
    };
    if !chat_admit(peer) {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "消息发送过于频繁，请稍后再试",
        );
    }
    // 剥 NUL 与 U+0001: 前端 mdChat 用 \u0001 做块级占位符包裹已转义的代码块,
    // 消息体携带占位符可把代码块内容"搬运"到任意位置(渲染错乱; 无 XSS, 内容已转义)。
    // 旧注释写 \u0000 与实现/前端均已漂移 —— 两个控制字符都剥(N2-4)
    let text = body
        .message
        .trim()
        .chars()
        .filter(|c| *c != '\0' && *c != '\u{1}')
        .collect::<String>();
    if text.is_empty() {
        return err(StatusCode::BAD_REQUEST, "消息内容不能为空");
    }
    let nickname = (body.nickname.unwrap_or_default().trim().to_string())
        .chars()
        // 与消息体/quote_text 同口径: 剥 NUL 与 U+0001(前端 mdChat 块级占位符), 防昵称携带进渲染管线
        .filter(|c| *c != '\0' && *c != '\u{1}')
        .take(NICK_MAX_CHARS)
        .collect::<String>();
    let nickname = if nickname.is_empty() {
        DEFAULT_NICK.into()
    } else {
        nickname
    };
    // 超限必须明确拒绝: 旧实现静默截断后仍回 ok, 发送方以为已发出、接收方只看到前半段。
    let text_len = text.chars().count();
    if text_len > MSG_MAX_CHARS {
        return err(
            StatusCode::BAD_REQUEST,
            format!("消息超过 {MSG_MAX_CHARS} 字符上限（当前 {text_len}），请删减后再发送"),
        );
    }
    let message = text;
    let Some(log) = ready_chat_log(ChatAccess::Write).await else {
        return chat_storage_unavailable();
    };
    // 发送方 id 只接受字母数字/连字符/下划线, 限长 64, 防止任意内容进入历史与前端比较
    let sender_id = body
        .sender_id
        .map(|v| {
            v.chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .take(64)
                .collect::<String>()
        })
        .filter(|v| !v.is_empty());
    // 引用: 房间内 id 命中时以服务端历史为准(防伪造); 未命中(直发/已滚出窗口)
    // 才回退客户端快照。快照与展示统一截断 200 字, 避免整段 20 万字进气泡/预算。
    let direct_quote = body.direct_quote.unwrap_or(false);
    let quote = body.quote.and_then(|q| {
        let id = q.id.unwrap_or(0);
        let stored = if id == 0 {
            None
        } else {
            log.lock().ok().and_then(|log| {
                log.iter().find(|m| m.id == id).map(|m| {
                    // 历史条目的昵称按同口径再洗一遍: 修复前入库的昵称可能仍带占位符
                    let nickname: String = m
                        .nickname
                        .chars()
                        .filter(|c| *c != '\0' && *c != '\u{1}')
                        .collect();
                    (nickname, quote_text(&m.message))
                })
            })
        };
        if let Some((nickname, message)) = stored {
            return Some(ChatQuote {
                id,
                nickname,
                message,
                external: false,
            });
        }
        // 只有直发通道允许客户端快照兜底(对端没有本机历史); 房间内未命中的 id
        // 一律丢弃, 不再接受客户端任意昵称/正文伪造引用。
        if id != 0 || !direct_quote {
            return None;
        }
        let fallback_nick = q
            .nickname
            .unwrap_or_default()
            .trim()
            .chars()
            // 直发引用兜底与 chat_post/quote_text/历史条目同口径: 剥 NUL 与 U+0001
            .filter(|c| *c != '\0' && *c != '\u{1}')
            .take(NICK_MAX_CHARS)
            .collect::<String>();
        let fallback_msg = quote_text(q.message.as_deref().unwrap_or_default().trim());
        if fallback_msg.is_empty() {
            return None;
        }
        Some(ChatQuote {
            id: 0,
            nickname: if fallback_nick.is_empty() {
                DEFAULT_NICK.into()
            } else {
                fallback_nick
            },
            message: fallback_msg,
            external: true,
        })
    });
    let client_id = body
        .client_id
        .unwrap_or_default()
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(64)
        .collect::<String>();
    let client_id = (!client_id.is_empty()).then_some(client_id);
    // id 分配与入队必须在同一临界区: 分两段加锁时并发发送会算出重复 id,
    // 前端 :key="m.id" 出现重复键导致列表渲染错乱。
    // 锁内只做内存序列化, 落盘交给 schedule_chat_save 的阻塞线程(见函数注释)。
    let (msg, snap, seq) = {
        let mut q = log.lock().unwrap_or_else(|e| e.into_inner());
        // 同一来源 + 同一 client_id 视为重试: 直接返回已有 id, 不重复入队/广播。
        // 必须比对来源(ip): 只比 client_id 时, 另一台设备提交相同 id 会被误判重复而静默丢消息。
        if let Some(cid) = client_id.as_deref() {
            let peer_s = peer.to_string();
            // ip 随历史落盘是 skip_serializing: 重启加载后 ip="" —— 此时回退为
            // 仅按 client_id 判重(客户端 UUID, 跨设备碰撞可忽略), 否则"响应丢失+
            // 服务重启后重试"会产生重复消息(X2-4)。新消息仍严格比对来源。
            if let Some(existing) = q.iter().rev().find(|m| {
                m.client_id.as_deref() == Some(cid) && (m.ip == peer_s || m.ip.is_empty())
            }) {
                return Json(serde_json::json!({
                    "ok": true, "id": existing.id, "duplicate": true
                }))
                .into_response();
            }
        }
        let id = next_chat_id();
        let msg = ChatMsg {
            id,
            nickname,
            message,
            timestamp: now_f64(),
            ip: peer.to_string(),
            quote,
            client_id,
            sender_id,
        };
        q.push_back(msg.clone());
        // 条数 + 总字符双上限: 20 万字 × 200 条可达数千万字符, 会拖垮内存、历史落盘
        // 与全量拉取。正常 2 千字消息 200 条约 40 万字符, 不受影响。
        trim_chat_history(&mut q);
        // 快照克隆进锁(纯 memcpy), serde 序列化移到锁外 —— 与 chat_get 同款纪律:
        // 20 万字消息场景下锁内 to_vec 是毫秒级, 会与并发写者互相拖累(审查 P2-1)。
        let snap: Vec<ChatMsg> = q.iter().cloned().collect();
        // 取号必须与快照在同一把锁内: 否则"先快照后取号"的线程可能拿到
        // 更大的序号，把更旧的快照放到最后落盘(丢最新消息/复活已删消息)。
        let seq = chat_save_seq();
        (msg, snap, seq)
    };
    // id 高水位落盘调度会 spawn OS 线程: 挪到临界区之外(遍2 P3-6)
    schedule_chat_next_id_save(msg.id);
    let save = chat_history_json(&snap);
    schedule_chat_save(seq, save);
    let id = msg.id;
    let preview: String = msg.message.chars().take(CHAT_PREVIEW_CHARS).collect();
    let dots = if msg.message.chars().count() > CHAT_PREVIEW_CHARS {
        "…"
    } else {
        ""
    };
    push_log(format!("聊天 {}: {preview}{dots} ← {}", msg.nickname, peer));
    broadcast_event("chat:new");
    Json(serde_json::json!({ "ok": true, "id": id })).into_response()
}

/// 删除单条聊天消息(局域网可信模型: 任何接入设备都可删)。
/// 广播 chat:changed 让所有在线端重拉; 轮询端下一次 loadChat 自然收敛。
pub(crate) async fn chat_delete(
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
    axum::extract::Path(id): axum::extract::Path<u64>,
) -> Response {
    let peer = normalize_peer(addr.ip());
    // 删除同样会重写整段历史: 不限流时可用 DELETE 洪水持续消耗磁盘 IO
    if !chat_del_admit(peer) {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "删除操作过于频繁，请稍后再试",
        );
    }
    let Some(log) = ready_chat_log(ChatAccess::Write).await else {
        return chat_storage_unavailable();
    };
    // 锁内只克隆, serde 序列化移到锁外(P2-1 纪律): 20 万字历史锁内序列化毫秒级,
    // 会与并发 chat_get/chat_post 互相拖累(与 chat_get/chat_post 同款修正)
    let snapshot = {
        let mut q = log.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = q.iter().position(|m| m.id == id) {
            q.remove(pos);
            // 引用快照含原文: 原消息被删除后必须一并清掉, 否则删除只是从列表隐藏
            for m in q.iter_mut() {
                if m.quote.as_ref().map(|x| x.id) == Some(id) {
                    m.quote = None;
                }
            }
            // 取号必须在同一把锁内: 锁外取号时并发 chat_post(S1) 后本请求取到
            // S2>S1, 删除快照不含新消息却最后落盘 → 重启后新消息丢失(第二轮深检 P2)
            Some((q.iter().cloned().collect::<Vec<_>>(), chat_save_seq()))
        } else {
            None
        }
    };
    let (removed, save, seq) = match snapshot {
        Some((v, seq)) => (true, chat_history_json(&v), seq),
        None => (false, None, 0),
    };
    if removed {
        schedule_chat_save(seq, save);
    }
    if !removed {
        return err(StatusCode::NOT_FOUND, "消息不存在");
    }
    push_log(format!("聊天消息已删除 id={id}"));
    broadcast_event("chat:changed");
    Json(serde_json::json!({ "ok": true })).into_response()
}

#[cfg(test)]
mod storage_recovery_tests {
    use super::*;
    use std::{
        sync::atomic::AtomicU64,
        time::{Duration, Instant},
    };
    use ChatAccess::{Read, Write};

    #[tokio::test]
    async fn chat_storage_retries_failures_without_replacing_readable_history() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let mut nonce = [0; 8];
        getrandom::getrandom(&mut nonce).unwrap();
        let dir = Fixture(PathBuf::from(format!(
            ".chat-storage-recovery-{:016x}",
            u64::from_ne_bytes(nonce)
        )));
        std::fs::create_dir(&dir.0).unwrap();
        let history = dir.0.join("chat-history.json");
        let high_water = dir.0.join("chat-next-id");
        let original = br#"[{"id":42,"nickname":"peer","message":"original","timestamp":1}]"#;

        // A directory at the history path reliably causes a read error on all platforms.
        std::fs::create_dir(&history).unwrap();
        let held = history.join("held.json");
        std::fs::write(&held, original).unwrap();
        std::fs::write(&high_water, b"80").unwrap();
        let store = ChatStorage::default();
        let id = AtomicU64::new(0);
        let retry = |access| {
            store.try_load(
                Instant::now() + Duration::from_secs(2),
                || Some(dir.0.clone()),
                &id,
                access,
            )
        };
        retry(Read);
        assert!(store.ready_log(Read).is_none());
        assert!(store.ready_log(Write).is_none());
        assert!(store.paths.get().is_none());
        assert_eq!(std::fs::read(&held).unwrap(), original);
        assert_eq!(std::fs::read(&high_water).unwrap(), b"80");

        // A readable history alone must not authorize writes if the high-water file is bad.
        std::fs::rename(&held, dir.0.join("held.json")).unwrap();
        std::fs::remove_dir(&history).unwrap();
        std::fs::rename(dir.0.join("held.json"), &history).unwrap();
        std::fs::write(&high_water, b"invalid").unwrap();
        retry(Read);
        assert!(store.ready_log(Read).is_some());
        assert!(store.ready_log(Write).is_none());
        retry(Write);
        assert!(store.ready_log(Write).is_none());
        assert!(
            store.paths.get().is_none(),
            "save and flush must remain disabled"
        );
        assert_eq!(id.load(Ordering::SeqCst), 0);
        assert_eq!(std::fs::read(&history).unwrap(), original);
        assert_eq!(std::fs::read(&high_water).unwrap(), b"invalid");

        let transfers = dir.0.join("file-history.json");
        let transfer_json = br#"[
            {"scope":"this-share","name":"report.pdf","size":4,"uploader":"peer","timestamp":2},
            {"scope":"other-share","name":"private.pdf","size":4,"uploader":"peer","timestamp":3}
        ]"#;
        std::fs::write(&transfers, transfer_json).unwrap();
        let response = chat_list_response(
            store.ready_log(Read).unwrap(),
            &Mutex::new(read_persistent_at(&transfers).unwrap()),
            "this-share",
        );
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["messages"][0]["id"], 42);
        assert_eq!(body["files"].as_array().unwrap().len(), 1);
        assert_eq!(body["files"][0]["name"], "report.pdf");
        assert_eq!(std::fs::read(&transfers).unwrap(), transfer_json);

        std::fs::write(&high_water, b"80").unwrap();
        // Repairing the high-water file alone must not enable writes from a
        // cached history that no longer matches the original.
        std::fs::write(&history, b"invalid").unwrap();
        retry(Write);
        assert!(store.ready_log(Write).is_none());
        assert_eq!(store.ready_log(Read).unwrap().lock().unwrap()[0].id, 42);
        assert_eq!(std::fs::read(&history).unwrap(), b"invalid");
        std::fs::write(&history, original).unwrap();
        retry(Write);
        let mut log = store.ready_log(Write).unwrap().lock().unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].id, 42);
        assert_eq!(log[0].message, "original");
        assert_eq!(id.load(Ordering::SeqCst), 80);
        assert_eq!(
            store.paths.get().unwrap().as_ref().unwrap().history,
            history
        );
        assert_eq!(std::fs::read(&history).unwrap(), original);

        let mut added = log[0].clone();
        added.id = id.fetch_add(1, Ordering::SeqCst) + 1;
        added.message = "after recovery".into();
        log.push_back(added);
        assert!(write_chat_history_bytes(
            &history,
            &serde_json::to_vec(&*log).unwrap()
        ));
        let saved: VecDeque<ChatMsg> = read_persistent_at(&history).unwrap();
        assert_eq!(saved[0].message, "original");
        assert_eq!(
            (saved[1].id, saved[1].message.as_str()),
            (81, "after recovery")
        );
    }
}
