//! API 实现: files/download/upload/chat/info/control 等端点
//! 从 server.rs 拆出(P0 结构手术); 经 `use super::*` 回接 server 作用域,
//! crate 内路径 `crate::server::<item>` 由 server.rs 的 `pub use` 重导出保持不变。

use super::*;
#[cfg(test)]
use crate::test_support::state_lock;

#[derive(Clone)]
pub(crate) struct ShareRun(pub(crate) String);

pub(crate) const SHARE_RUN_HEADER: &str = "x-cc-share-run";

impl ShareRun {
    pub(crate) fn matches(&self, value: &str) -> bool {
        value == self.0
    }

    pub(crate) fn accepts_optional(&self, headers: &HeaderMap, download_query: Option<&str>) -> bool {
        headers
            .get_all(SHARE_RUN_HEADER)
            .iter()
            .all(|v| v.to_str().is_ok_and(|v| self.matches(v)))
            && download_query
                .into_iter()
                .flat_map(|q| q.split('&'))
                .filter_map(|pair| {
                    let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                    (key == "shareRun").then_some(value)
                })
                .all(|v| self.matches(v))
    }
}

fn active_upload_ids() -> &'static Mutex<HashSet<String>> {
    static IDS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    IDS.get_or_init(Default::default)
}

struct UploadIdLease(String);

impl Drop for UploadIdLease {
    fn drop(&mut self) {
        active_upload_ids()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

struct DownloadBodyLease {
    _alive: DownloadAlive,
    range: Option<std::sync::Arc<RangeReservation>>,
}

impl Drop for DownloadBodyLease {
    fn drop(&mut self) {
        if let Some(range) = &self.range {
            range.settle();
        }
    }
}

// ---------------------------------------------------------------- //
// API 实现
// ---------------------------------------------------------------- //

#[derive(Serialize)]
pub(crate) struct FileEntry {
    pub(crate) name: String,
    size: u64,
    modified: f64,
    /// 上传者昵称: 本次进程内上传过的文件才有; 重启后旧文件为 None
    #[serde(skip_serializing_if = "Option::is_none")]
    uploader: Option<String>,
    /// 上传者稳定 id: 用于前端判断"这个文件是不是我发的"(改昵称/同昵称多设备不错位)
    #[serde(skip_serializing_if = "Option::is_none")]
    sender_id: Option<String>,
}

/// 递归收集文件(深度上限 8, 跳过上传断点临时文件); name 为相对路径
/// 返回 true = 因文件数/访问预算提前退出(真正的"截断"); 恰好收满 5000 条
/// 但目录已遍历完的场景返回 false —— 旧实现用 `len >= MAX` 推断, 正好 5000 个
/// 文件时会误报"文件过多", 前端还因此停掉列表 diff(第二轮深检 P3)。
pub(crate) fn collect_files(
    dir: &Path,
    base: &Path,
    depth: usize,
    out: &mut Vec<FileEntry>,
    visited: &mut usize,
) -> bool {
    // depth 为当前目录相对层级(根=0), 其内文件路径段数 = depth+1;
    // 用 >= 而非 >: 否则 8 层目录里的文件(9 段)会进列表, 但 safe_rel_path 拒收 9 段,
    // 出现"列得出、下载/删除全 400"的自相矛盾
    if depth >= UPLOAD_MAX_DEPTH {
        return false; // 深度剪枝不是"文件过多"截断
    }
    if *visited >= FILES_LIST_MAX * 4 {
        return true; // 目录访问预算; 文件数预算在"确认可列"后判断(覆盖目录边界)
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut truncated = false;
    for e in rd.flatten() {
        if *visited >= FILES_LIST_MAX * 4 {
            return true; // 目录访问预算耗尽: 空目录树也不能无限拖垮阻塞线程池
        }
        *visited += 1;
        let p = e.path();
        let Some(rel) = relative_api_name(base, &p) else {
            continue;
        };
        // 先看自身类型再 follow: 指向目录的符号链接若先 metadata 会递归到共享目录之外
        // (并可形成环); 列表/下载/删除的越界校验虽会拒绝，也不能把界外文件名/metadata 列出来。
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let Ok(md) = e.metadata() else { continue };
        if md.is_dir() {
            truncated |= collect_files(&p, base, depth + 1, out, visited);
            continue;
        }
        // FIFO/设备节点等非普通文件取不回也删不了，不进列表
        if !md.is_file() {
            continue;
        }
        let fname = rel.rsplit('/').next().unwrap();
        // 用户自建的同后缀文件(内容不是系统令牌)是合法数据, 必须出现在列表里
        let user_ccup = fname.to_ascii_lowercase().ends_with(".ccup") && !is_system_ccup(&p);
        if (is_part_artifact(&p, fname) && !user_ccup) || is_junk_file(fname) {
            continue; // 断点续传中间文件/元数据、系统垃圾文件(.DS_Store 等)不进列表
        }
        // 正在上传的最终名文件带 .{名}.ccup 标记: 不列进列表, 避免用户下载半截
        // ("ok" 标记是已完成但标记删除失败, 仍要列出/可下载)
        if marker_is_incomplete(&p) {
            continue;
        }
        let modified = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        // 预算判断放到"确认可列"之后: 恰好 5000 个可见文件后跟着 .DS_Store/
        // 空目录等不可列项时, 旧实现会误报截断, 前端因此停掉列表 diff(第三轮深检)
        if out.len() >= FILES_LIST_MAX {
            return true;
        }
        out.push(FileEntry {
            name: rel,
            size: md.len(),
            modified,
            uploader: None,
            sender_id: None,
        });
    }
    truncated
}

pub(crate) async fn files(
    State(share): State<PathBuf>,
    Extension(run): Extension<ShareRun>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
) -> Response {
    let peer = normalize_peer(addr.ip());
    let Ok(files_permit) = files_permits().clone().try_acquire_owned() else {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "文件列表刷新过快，请稍后重试",
        );
    };
    // 全局 2 个许可必须再按来源限 1 条: 两台慢请求即可让所有设备刷新失败。
    let Some(_peer_slot) = peer_slot_try_acquire(peer, 1, PeerSlotKind::Files) else {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "该设备文件列表请求过多，请稍后再试",
        );
    };
    // 同步递归遍历放进阻塞线程: 大目录时别把 tokio worker 卡住(饿死 WS 心跳等其他任务)。
    // 根目录不可读(外接盘拔出/网络盘断开/权限变化)同样在闭包内检测并返回 Err ——
    // 在 async 体内直接 read_dir 会卡死 tokio worker(第三轮终局 P2)
    let scope = file_scope(&share).await;
    let collected = tokio::task::spawn_blocking(move || -> Result<_, ()> {
        // 许可必须在遍历任务内部持有: handler 被断连取消时许可不会提前归还,
        // 否则可以靠"请求后立刻断开"绕过全局 2 个遍历限制。
        let _files_permit = files_permit;
        if std::fs::read_dir(&share).is_err() {
            return Err(());
        }
        let mut out: Vec<FileEntry> = Vec::new();
        let mut visited = 0usize;
        let collect_truncated = collect_files(&share, &share, 0, &mut out, &mut visited);
        // 补上传者昵称: 遍历时不加锁, 这里一次性查映射
        {
            let mut up = uploaders().lock().unwrap_or_else(|e| e.into_inner());
            // 裁剪: 外部删除/改名后条目会永久残留, 无界增长会拖慢每次列表请求。
            // 列表截断(>5000)时 out 只是遍历序前缀——此时裁剪会把窗口外文件的
            // 上传者/发送者映射永久误删(内存表无重建来源), 必须跳过(审查 P3)。
            let names: std::collections::HashSet<&str> =
                out.iter().map(|f| f.name.as_str()).collect();
            let truncated = collect_truncated;
            if !truncated {
                up.retain(|k, _| match k.strip_prefix(scope.as_str()) {
                    Some(name) => names.contains(name),
                    None => true,
                });
            }
            evict_oldest_meta(&mut up, 9_000);
            for f in &mut out {
                if let Some(e) = up.get(&format!("{scope}{}", f.name)) {
                    f.uploader = Some(e.val.clone());
                }
            }
        }
        {
            let senders = uploader_senders().lock().unwrap_or_else(|e| e.into_inner());
            for f in &mut out {
                if let Some(e) = senders.get(&format!("{scope}{}", f.name)) {
                    f.sender_id = Some(e.val.clone());
                }
            }
        }
        // 重启后 uploaders 内存表为空: 用持久化文件事件补上传者, 保证“按上传者搜索”可用
        {
            let hist = file_events().lock().unwrap_or_else(|e| e.into_inner());
            if !hist.is_empty() {
                let mut map: std::collections::HashMap<&str, &str> =
                    std::collections::HashMap::new();
                let mut sid_map: std::collections::HashMap<&str, &str> =
                    std::collections::HashMap::new();
                for row in hist.iter().filter(|e| e.scope == scope) {
                    let ev = &row.event;
                    if !ev.uploader.is_empty() {
                        map.insert(ev.name.as_str(), ev.uploader.as_str());
                    }
                    if let Some(sid) = ev.sender_id.as_deref().filter(|s| !s.is_empty()) {
                        sid_map.insert(ev.name.as_str(), sid);
                    }
                }
                for f in &mut out {
                    if f.uploader.is_none() {
                        if let Some(nick) = map.get(f.name.as_str()) {
                            f.uploader = Some((*nick).to_string());
                        }
                    }
                    if f.sender_id.is_none() {
                        if let Some(sid) = sid_map.get(f.name.as_str()) {
                            f.sender_id = Some((*sid).to_string());
                        }
                    }
                }
            }
        }
        out.sort_by(|a, b| b.modified.total_cmp(&a.modified));
        Ok((out, visited, collect_truncated))
    })
    .await;
    let Ok(Ok((out, _visited, truncated))) = collected else {
        // 闭包内 read_dir 失败或任务 panic: 明确报错而不是回空列表
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "共享目录暂时不可读，请检查磁盘或权限",
        );
    };
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "files": out, "truncated": truncated, "shareRun": run.0 })),
    )
        .into_response()
}

pub(crate) async fn download(
    State(share): State<PathBuf>,
    reservation: Option<Extension<std::sync::Arc<RangeReservation>>>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
    axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>,
    headers: HeaderMap,
    AxPath(raw): AxPath<String>,
) -> Response {
    use tokio::io::AsyncSeekExt;
    let peer = normalize_peer(addr.ip());
    // 并发闸: 超限立即 429, 不排队(每条下载固定占用一块流式缓冲)
    let Ok(download_permit) = download_permits().try_acquire() else {
        return err(StatusCode::TOO_MANY_REQUESTS, "下载并发过多，请稍后重试");
    };
    // 单来源并发上限 8(总闸 32): 否则一台设备慢读 32 条即可让全员 429
    let Some(download_slot) = peer_slot_try_acquire(peer, 8, PeerSlotKind::Download) else {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "该设备下载并发过多，请稍后再试",
        );
    };
    // 通配路由捕获值带前导 "/", 先去掉再做相对路径校验(读路径不拦保留设备名, 否则既有文件取不回)
    let Some(name) = safe_rel_path(raw.trim_start_matches('/'), false) else {
        return err(StatusCode::BAD_REQUEST, "非法的文件名");
    };
    let Some((path, resolved_name)) = resolve_existing_async(&share, &name).await else {
        // 过 log_admit: 未认证设备可循环 404 刷满 2000 条日志环(审查 B2-4)
        if log_admit(peer) {
            push_log_err(format!(
                "下载失败 {name}：文件不存在 ← {}",
                peer_display(&peer)
            ));
        }
        return err(StatusCode::NOT_FOUND, "文件不存在");
    };
    // 标记检查 / 元数据 / 打开文件都是同步 fs 调用: 共享目录在 NFS、休眠外接盘或深目录时
    // 单次 stat/open 可能挂起数百毫秒, 直接跑在 async handler 里会卡住 tokio worker,
    // 连带冻结 WS 心跳与所有其它请求。统一放进阻塞线程。
    let open_path = path.clone();
    let opened = tokio::task::spawn_blocking(move || {
        // 内部产物/系统垃圾文件不对外: 列表里看不到, 也不能靠猜名字直接下载
        // (如 .DS_Store 会泄露目录历史、.ccup 会泄露上传会话令牌)。
        let real_base = open_path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if is_junk_file(real_base) {
            return Err((StatusCode::NOT_FOUND, "文件不存在".to_string()));
        }
        if is_part_artifact(&open_path, real_base) {
            let user_ccup =
                real_base.to_ascii_lowercase().ends_with(".ccup") && !is_system_ccup(&open_path);
            if !user_ccup {
                return Err((StatusCode::NOT_FOUND, "文件不存在".to_string()));
            }
        }
        // 上传中的文件带 .{名}.ccup 标记: 拒绝下载, 否则客户端会拿到 200 的半截文件
        if marker_is_incomplete(&open_path) {
            return Err((
                StatusCode::CONFLICT,
                "文件正在上传中，请稍后再下载".to_string(),
            ));
        }
        // 先 stat 再 open: FIFO/设备节点上 File::open 会阻塞到有写端, 每条请求
        // 占死一个 blocking 线程(B2-21); metadata 不打开文件, 不会卡
        let pre = std::fs::metadata(&open_path)
            .map_err(|_| (StatusCode::NOT_FOUND, "文件不存在".to_string()))?;
        if !pre.is_file() {
            return Err((StatusCode::BAD_REQUEST, "不是文件".to_string()));
        }
        let file = std::fs::File::open(&open_path)
            .map_err(|_| (StatusCode::NOT_FOUND, "文件不存在".to_string()))?;
        // 用打开后的句柄取元数据: stat 与 open 之间文件被替换时, 避免
        // Content-Length/ETag 来自旧文件、字节来自新文件(静默截断/拼接)。
        let meta = file
            .metadata()
            .map_err(|_| (StatusCode::NOT_FOUND, "文件不存在".to_string()))?;
        // 目录必须拒绝: File::open 对目录在 Unix 上成功, ReaderStream 读到 EISDIR
        // 中途断流, 客户端拿到的是"半截/损坏的下载"而非明确错误
        if !meta.is_file() {
            return Err((StatusCode::BAD_REQUEST, "不是文件".to_string()));
        }
        Ok((meta, file))
    })
    .await;
    let (meta, std_file) = match opened {
        Ok(Ok(v)) => v,
        Ok(Err((code, msg))) => {
            if log_admit(peer) {
                push_log_err(format!(
                    "下载失败 {name}：{msg} ← {}",
                    peer_display(&peer)
                ));
            }
            return err(code, msg);
        }
        Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "打开文件失败"),
    };
    let size = meta.len();
    let etag = file_etag(&meta);
    // If-Range: 客户端续传时会带首次响应的 ETag。同名文件被删除后重新上传时
    // ETag 改变 —— 此时必须忽略 Range 回 200 全量; 否则客户端把旧前缀拼到新
    // 文件的后半段上, 得到一份"HTTP 层完全合法"的损坏文件。
    let if_range_ok = headers
        .get(header::IF_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim().trim_matches('"') == etag)
        .unwrap_or(true);
    let range_header = if if_range_ok {
        headers
            .get(header::RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("bytes="))
    } else {
        None
    };
    // Range 支持(单区间): 浏览器断下重试会带 Range: bytes=N- , 不支持的话 10GB 传到
    // 8GB 断掉只能从零重来; 服务端回 206 + Content-Range, Accept-Ranges 声明能力
    let mut start: u64 = 0;
    let mut end_excl: u64 = size;
    let is_partial = if let Some(rv) = range_header {
        // 单区间解析: Ok(true)=有效区间(206) / Ok(false)=畸形, 忽略走整体 200 / Err=超出文件(416)
        let parsed: Result<bool, ()> = (|| {
            let (a, b) = rv.split_once('-').ok_or(())?;
            let s = a.trim();
            let e = b.trim();
            if s.is_empty() {
                // 后缀区间 bytes=-N(取末尾 N 字节): 浏览器/播放器读取 MP4 moov 等
                // 场景会用到; 不支持时会退化成 200 全量, 浪费带宽且拖慢起播。
                let Ok(suffix) = e.parse::<u64>() else {
                    return Ok(false);
                };
                if suffix == 0 {
                    // bytes=-0 按 RFC 9110 与「语法无效的 Range 忽略走整体 200」
                    // 同口径处理, 不再回 416(终审第 3 遍 P3)
                    return Ok(false);
                }
                if size == 0 {
                    return Err(());
                }
                start = size.saturating_sub(suffix);
                end_excl = size;
                return Ok(true);
            }
            // 语法无效的 Range(畸形首段)按 RFC 9110 应忽略并回整体 200, 而非 416
            // (416 只用于"语法有效但不可满足")
            let Ok(s) = s.parse::<u64>() else {
                return Ok(false);
            };
            if e.is_empty() {
                // N-
                if s >= size {
                    return Err(());
                }
                start = s;
                return Ok(true);
            }
            // N-M; 多区间("0-99,200-300" 的尾段含逗号)与畸形尾段语法无效 → 忽略走整体 200
            let Ok(e) = e.parse::<u64>() else {
                return Ok(false);
            };
            if s > e {
                return Ok(false);
            }
            if s >= size {
                return Err(());
            }
            start = s;
            // saturating_add 防 e=u64::MAX 时溢出(debug panic / release 回绕出畸形 206)
            end_excl = e.saturating_add(1).min(size);
            Ok(true)
        })();
        match parsed {
            Ok(v) => v,
            Err(()) => {
                return (
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [(header::CONTENT_RANGE, format!("bytes */{size}"))],
                    "范围超出文件大小",
                )
                    .into_response()
            }
        }
    } else {
        false
    };
    let reservation = reservation.map(|Extension(range)| range);
    if reservation.as_ref().is_some_and(|range| {
        !is_partial || start == 0 || range.wanted != end_excl - start || range.etag != etag
    }) {
        return err(StatusCode::UNAUTHORIZED, "分享链接的续传范围已失效");
    }
    let mut tokio_file = tokio::fs::File::from_std(std_file);
    if is_partial {
        if let Err(e) = tokio_file.seek(std::io::SeekFrom::Start(start)).await {
            if log_admit(peer) {
                push_log_err(format!(
                    "下载失败 {name}：定位失败（{e}）← {}",
                    peer_display(&peer)
                ));
            }
            return err(StatusCode::INTERNAL_SERVER_ERROR, "读取失败");
        }
    }
    // N-M 区间必须用 take 截断到 end_excl: ReaderStream 读到文件 EOF 为止,
    // 不截断会多发 M 之后的字节, 与 CONTENT_LENGTH 声明不符 → 破坏 HTTP 分帧
    // 全量也必须 take(size): 打开后文件仍可能被上传继续写大, 不截断会让响应体
    // 超过已声明的 Content-Length, 破坏 HTTP 分帧
    let bounded =
        tokio::io::AsyncReadExt::take(tokio_file, if is_partial { end_excl - start } else { size });
    let reader = tokio::io::BufReader::with_capacity(CHUNK_HINT, bounded);
    // 下载空闲/慢读看门狗: 上传侧有 120s 空闲闸, 下载侧旧实现完全没有 —— 慢读或
    // 干脆不读的客户端会让 hyper 停止轮询响应体, 许可与单来源槽位被永久占住。
    // 每块数据产出时累加进度; 独立任务每 5s 检查, 45s 无进展(或总时长超 2h)就
    // abort 流(AbortHandle 会唤醒并结束响应体), 随流 drop 归还 permit/槽位。
    use tokio::io::AsyncReadExt;
    let progress = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let alive_notify = std::sync::Arc::new(tokio::sync::Notify::new());
    let (abort_tx, abort_rx) = futures_util::future::AbortHandle::new_pair();
    // 复用读缓冲(2026-12-04 审查 P3-3): 旧实现每 64KB 帧在 unfold poll 内堆分配
    // 一次, 1GB 文件 ≈1.6 万次分配。缓冲挂在 unfold 状态里跨 poll 复用,
    // 每帧仅一次 copy_from_slice, 不引入新依赖。
    let base = futures_util::stream::unfold(
        (
            reader,
            DownloadBodyLease {
                _alive: DownloadAlive {
                    alive: alive.clone(),
                    notify: alive_notify.clone(),
                },
                range: reservation.clone(),
            },
            false,
            vec![0u8; 64 * 1024],
        ),
        {
            let progress = progress.clone();
            move |(mut r, guard, done, mut buf)| {
                let progress = progress.clone();
                async move {
                    if done {
                        return None;
                    }
                    match tokio::time::timeout(std::time::Duration::from_secs(45), r.read(&mut buf))
                        .await
                    {
                        Ok(Ok(0)) => None,
                        Ok(Ok(n)) => {
                            if guard.range.as_ref().is_some_and(|r| !r.charge(n as u64)) {
                                return None;
                            }
                            progress.fetch_add(n as u64, Ordering::Relaxed);
                            Some((
                                Ok(axum::body::Bytes::copy_from_slice(&buf[..n])),
                                (r, guard, false, buf),
                            ))
                        }
                        result => {
                            if let Some(range) = &guard.range {
                                range.settle();
                            }
                            let e = match result {
                                Ok(Err(e)) => e,
                                _ => std::io::Error::new(
                                    std::io::ErrorKind::TimedOut,
                                    "download idle timeout",
                                ),
                            };
                            Some((Err(e), (r, guard, true, buf)))
                        }
                    }
                }
            }
        },
    );
    {
        let progress = progress.clone();
        let alive = alive.clone();
        let alive_notify = alive_notify.clone();
        // 许可所有权放在看门狗而不是响应流里: 客户端不读响应时 hyper 可能不再 poll body,
        // 流不会被 drop, 许可会永久泄漏。看门狗超时无条件 abort；即便流从未被 poll,
        // 这里 break 也会 drop permit/slot，恢复下载容量。
        tokio::spawn(async move {
            let _permit = download_permit;
            let _slot = download_slot;
            let started = std::time::Instant::now();
            let mut last_bytes = 0u64;
            let mut last_at = std::time::Instant::now();
            loop {
                // 先查存活再等通知: notify_waiters 不保存许可, 若流在 watchdog
                // 注册 waiter 之前就结束, 通知会丢失; 旧实现要等 5s tick 才归还
                // 下载许可(缩略图批量请求会因此 429)。
                if alive.load(Ordering::Relaxed) {
                    break;
                }
                tokio::select! {
                    _ = alive_notify.notified() => break,
                    _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => {}
                }
                if alive.load(Ordering::Relaxed) {
                    break;
                }
                let cur = progress.load(Ordering::Relaxed);
                if cur != last_bytes {
                    last_bytes = cur;
                    last_at = std::time::Instant::now();
                // 45s 无进度才中止。总时长上限放宽到 24h: 旧实现 2h 会把
                // 持续推进的大文件(1.4MB/s 的 10GB、2MB/s 的 30GB)在传输中断掉。
                } else if last_at.elapsed() >= std::time::Duration::from_secs(45)
                    || started.elapsed() >= std::time::Duration::from_secs(24 * 3600)
                {
                    if let Some(range) = &reservation {
                        range.settle();
                    }
                    abort_tx.abort();
                    break;
                }
            }
        });
    }
    let stream = futures_util::future::Abortable::new(base, abort_rx);
    if log_admit(peer) {
        push_log(format!(
            "下载 {name}（{}）← {}{}",
            humans(if is_partial { end_excl - start } else { size }),
            peer_display(&peer),
            if is_partial {
                format!(" · 续传自 {start}")
            } else {
                String::new()
            }
        ));
    }
    let mime = mime_for_path(&path);
    // filename* 只能是文件名(不能带子目录), 且必须做完整百分号编码:
    // 旧实现用自定义 set 漏了 `/`、`'`, 浏览器会把 RFC 5987 值判为非法并忽略,
    // 分享链接直接下载时保存的文件名可能变成 URL 末段或乱码。
    let base_name = name.rsplit('/').next().unwrap_or(&name);
    let enc = percent_encoding::utf8_percent_encode(base_name, percent_encoding::NON_ALPHANUMERIC);
    // ASCII 兜底文件名: 旧 WebView/旧下载管理器不解析 filename* 时至少得到
    // 可读、无路径分隔符的名字; 中文等非 ASCII 逐字替换为下划线。
    let ascii_name: String = base_name
        .chars()
        .take(120)
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-._ ()[]{}".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let ascii_name = if ascii_name.trim().is_empty() {
        "file"
    } else {
        ascii_name.as_str()
    };
    let mut rh = HeaderMap::new();
    rh.insert(header::CONTENT_TYPE, mime.parse().unwrap());
    // 下载/预览响应一律禁嗅探: 即使扩展名与真实类型不一致(符号链接)也不会被
    // 浏览器升级成 HTML 执行。
    rh.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    rh.insert(header::ACCEPT_RANGES, "bytes".parse().unwrap());
    rh.insert(
        header::ETAG,
        HeaderValue::from_str(&format!("\"{etag}\"")).unwrap(),
    );
    if is_partial {
        rh.insert(
            header::CONTENT_RANGE,
            format!(
                "bytes {start}-{end}/{size}",
                end = end_excl.saturating_sub(1)
            )
            .parse()
            .unwrap(),
        );
        rh.insert(header::CONTENT_LENGTH, HeaderValue::from(end_excl - start));
    } else if size > 0 {
        // 显式给出长度: 浏览器原生下载可显示进度, 前端也可预知大小
        rh.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    }
    // inline=1 供浏览器预览(图片/PDF/文本/音视频)。必须用 canonical 真实名判定:
    // 请求名可能是 `photo.png -> real.html` 的符号链接, 只看请求名会把 text/html
    // 以 inline 放出去, 在服务同源执行脚本(2026-12-03 深查 P1)。
    let inline =
        q.get("inline").map(|v| v == "1").unwrap_or(false) && is_inline_safe(&resolved_name);
    let disp = if inline { "inline" } else { "attachment" };
    rh.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!(
            "{disp}; filename=\"{ascii_name}\"; filename*=UTF-8''{enc}"
        ))
        .unwrap(),
    );
    rh.insert(header::CACHE_CONTROL, "no-cache".parse().unwrap());
    // 媒体 URL 带短时媒体会话令牌: 禁止通过 Referer 把完整 URL 带到外链
    rh.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    let status = if is_partial {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    (status, rh, Body::from_stream(stream)).into_response()
}

/// 上传 —— 单请求整文件直传(1.1.2 回滚后的形态), 无断点/账本; 同名自动改名 (1)(2)… 绝不覆盖
/// (1.1.5/1.1.6 改名策略恢复, 见函数内 dedup_rel_name)。
/// X-Upload-Id 可选；已保留回执的标识不能再次发布。
/// 相对路径支持"选择文件夹"入口(独立保留的 UI 功能), 路径防线沿用 safe_rel_path + canonical 预检。
pub(crate) async fn upload(
    state: State<PathBuf>,
    Extension(run): Extension<ShareRun>,
    peer: axum::extract::ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    upload_inner(
        state,
        run,
        peer,
        headers,
        body,
        #[cfg(test)]
        || {},
    )
    .await
}

async fn upload_inner(
    State(share): State<PathBuf>,
    run: ShareRun,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Body,
    #[cfg(test)] after_commit: impl FnOnce() + Send + 'static,
) -> Response {
    use tokio::io::AsyncWriteExt;
    let peer = normalize_peer(addr.ip());
    // 并发闸: 超限立即 429, 不排队(排队会放大内存/连接占用)
    let Ok(_upload_permit) = upload_permits().try_acquire() else {
        return err(StatusCode::TOO_MANY_REQUESTS, "上传并发过多，请稍后重试");
    };
    // 单来源最多占 4 条(总闸 16): 一台设备不能凭慢速上传饿死整个局域网
    let Some(_peer_slot) = peer_slot_try_acquire(peer, 4, PeerSlotKind::Upload) else {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "该设备上传并发过多，请稍后再试",
        );
    };
    let raw = headers
        .get("X-Filename")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    // 上传者昵称(可选头, URL 编码): 供其他端的时间线文件卡片显示头像
    let uploader = headers
        .get("X-Nickname")
        .and_then(|v| v.to_str().ok())
        .map(|s| percent_decode_str(s).decode_utf8_lossy().to_string())
        .unwrap_or_default()
        .trim()
        .chars()
        .filter(|c| *c != '\0')
        .take(NICK_MAX_CHARS)
        .collect::<String>();
    // 发送方稳定 id(可选): 与文本消息同一套归属判断, 文件卡片不再按昵称翻边
    let sender_id = headers
        .get("X-Sender-Id")
        .and_then(|v| v.to_str().ok())
        .map(|v| {
            v.chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .take(64)
                .collect::<String>()
        })
        .filter(|v| !v.is_empty());
    // 客户端上传幂等键(可缺省): 只用于"响应丢失后的重试查完成", 不参与落盘命名。
    let upload_id = headers
        .get("X-Upload-Id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(64)
        .collect::<String>();
    let upload_id = (!upload_id.is_empty()).then_some(upload_id);
    // 请求头未经过 axum 解码, 在此解一次; safe_rel_path 不再解码(避免双重解码)
    let Some(name) = percent_decode_str(raw)
        .decode_utf8()
        .ok()
        .and_then(|s| safe_rel_path(&s, true))
    else {
        return err(StatusCode::BAD_REQUEST, "缺少或非法的文件名");
    };
    // Windows MAX_PATH(260) 预检: 深目录整目录上传时 create_dir_all/open 会报
    // ERROR_FILENAME_EXCED_RANGE, 不预检会在写盘阶段才失败且文案笼统; 提前 400 + 明确文案。
    // 按 UTF-16 code unit 计(MAX_PATH 的真实计量, 中文 1 字=1 单元, 否则 3 倍过度保守);
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        // Publication checks for collisions with legacy markers as well.
        let full = share.join(&name);
        let base = name.rsplit('/').next().unwrap_or(name.as_str());
        let marker_path = full
            .parent()
            .map(|p| p.join(format!(".{base}.ccup")))
            .unwrap_or_else(|| full.clone());
        let units: usize = marker_path.as_os_str().encode_wide().count();
        if units > 259 {
            push_log_warn(format!(
                "上传拒绝 {name}：路径过长（{units}/260 字符），请缩短目录层级或文件名"
            ));
            return err(
                StatusCode::BAD_REQUEST,
                "路径过长（Windows 单路径上限 260 字符），请缩短目录层级或文件名",
            );
        }
    }
    // 完整性判据必须来自一个可信的声明大小: X-File-Size(前端) 或 Content-Length。
    // 两者都没有时不能按“未知大小”接收 —— 干净结束的截断请求体会被当作完整文件回 200。
    let header_size = match headers.get("X-File-Size").and_then(|v| v.to_str().ok()) {
        Some(s) => match s.trim().parse::<u64>() {
            Ok(v) => Some(v),
            Err(_) => return err(StatusCode::BAD_REQUEST, "X-File-Size 格式不正确"),
        },
        None => None,
    };
    let content_length = match headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
    {
        Some(s) => s.trim().parse::<u64>().ok(),
        None => None,
    };
    let size = match (header_size, content_length) {
        (Some(a), Some(b)) if a != b => {
            return err(
                StatusCode::BAD_REQUEST,
                "X-File-Size 与 Content-Length 不一致",
            );
        }
        (Some(a), _) => a,
        (None, Some(b)) => b,
        (None, None) => {
            return err(
                StatusCode::LENGTH_REQUIRED,
                "缺少文件大小（需要 X-File-Size 或 Content-Length）",
            )
        }
    };
    let upload_id = if let Some(id) = upload_id {
        if !active_upload_ids()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone())
        {
            return err(
                StatusCode::CONFLICT,
                "该上传标识仍在处理中，请查询 /api/upload_status",
            );
        }
        let lease = UploadIdLease(id);
        if upload_results()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&lease.0)
        {
            return err(
                StatusCode::CONFLICT,
                "此上传标识已有回执，请查询 /api/upload_status；无法核实时在接收端检查文件，请勿自动重传",
            );
        }
        Some(lease)
    } else {
        None
    };
    if size > 0 {
        if let Some(free) = available_space_async(share.clone()).await {
            // 额外保留 256MB 安全余量: 不让一次上传把系统盘写到几近枯竭
            let need = size.saturating_add(UPLOAD_FREE_RESERVE_BYTES);
            if need > free {
                push_log_warn(format!(
                    "上传拒绝 {name}：磁盘空间不足（需要 {}，含 {} 安全余量，可用 {}）← {}",
                    humans(size),
                    humans(UPLOAD_FREE_RESERVE_BYTES),
                    humans(free),
                    peer_display(&peer)
                ));
                return err(
                    StatusCode::BAD_REQUEST,
                    format!("磁盘空间不足，需要 {}，可用 {}", humans(need), humans(free)),
                );
            }
        }
    }
    // 文件名长度预检必须在 create_dir_all 之前: 旧实现先建目录、后报 400,
    // 长文件名请求会在共享目录里留下列表不展示、应用内也删不掉的空目录。
    let base_for_len = name.rsplit('/').next().unwrap_or(name.as_str());
    if base_for_len.len() + 6 > 249 {
        push_log_warn(format!(
            "上传拒绝 {name}：文件名过长（超出系统上限），请缩短文件名"
        ));
        return err(
            StatusCode::BAD_REQUEST,
            "文件名过长（含上传标记超出系统上限），请缩短文件名",
        );
    }
    // 停服窗口内不再建任何目录/占位文件(建了也没人清理)
    if stopping().load(Ordering::SeqCst) {
        return err(StatusCode::SERVICE_UNAVAILABLE, "服务正在停止，请稍后重试");
    }
    let path = share.join(&name); // safe_rel_path 逐段已校验, 不会越界
                                  // 越界预检必须在建目录之前: create_dir_all 会跟随符号链接, 先建后查会把目录建到界外。
                                  // 对"最近存在的祖先"做 canonical 校验(其下若链向界外, 在此拦截, 且未创建任何东西)
    if let Some(parent) = path.parent() {
        let mut probe = parent.to_path_buf();
        // 必须走 tokio::fs: 同步 exists() 在 NFS/SMB/休眠外接盘上会卡住整个
        // tokio worker(16 个并发上传即可耗尽线程池), 这是可从 LAN 触发的 DoS。
        while tokio::fs::metadata(&probe).await.is_err() {
            match probe.parent() {
                Some(p) => probe = p.to_path_buf(),
                None => break,
            }
        }
        let (Ok(base), Ok(probe_canon)) = (
            tokio::fs::canonicalize(&share).await,
            tokio::fs::canonicalize(&probe).await,
        ) else {
            return err(StatusCode::INTERNAL_SERVER_ERROR, "路径校验失败");
        };
        if !probe_canon.starts_with(&base) {
            return err(StatusCode::BAD_REQUEST, "路径越界");
        }
        if let Err(e) = tokio::fs::create_dir_all(parent).await {
            if log_admit(peer) {
                push_log_err(format!(
                    "上传 {name}：创建目录失败（{e}）← {}",
                    peer_display(&peer)
                ));
            }
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("创建目录失败: {e}"),
            );
        }
        // 事后复验(TOCTOU 窗口): 发现越界回滚 —— 非递归删除, 此刻必为空目录
        match (
            tokio::fs::canonicalize(parent).await,
            tokio::fs::canonicalize(&share).await,
        ) {
            (Ok(parent_canon), Ok(base)) if parent_canon.starts_with(&base) => {}
            (Ok(_), Ok(_)) => {
                let _ = tokio::fs::remove_dir(parent).await;
                return err(StatusCode::BAD_REQUEST, "路径越界");
            }
            _ => return err(StatusCode::INTERNAL_SERVER_ERROR, "路径校验失败"),
        }
    }
    // 停服进行中: 不再受理新上传(旧监听在优雅关闭窗口内仍可能收到请求)
    if stopping().load(Ordering::SeqCst) {
        if let Some(p) = path.parent() {
            prune_empty_dir_async(p.to_path_buf()).await;
        }
        return err(StatusCode::SERVICE_UNAVAILABLE, "服务正在停止，请稍后重试");
    }
    let temp = import_temp_name(path.parent().expect("validated relative filename"));
    let receipt_root = if upload_id.is_some() {
        let share = share.clone();
        tokio::task::spawn_blocking(move || UploadObject::share_root(&share))
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let (mut stage, mut file) =
        match tokio::task::spawn_blocking(move || UploadStage::create(temp)).await {
            Ok(Ok((stage, file))) => (stage, tokio::fs::File::from_std(file)),
            Ok(Err(e)) => {
                // UploadStage 未建成功(无 Drop 兜底): 补清刚建的父目录(遍3中低5)
                if let Some(p) = path.parent() {
                    prune_empty_dir_async(p.to_path_buf()).await;
                }
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("创建临时文件失败: {e}"),
                );
            }
            Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "创建临时文件失败"),
        };
    if log_admit(peer) {
        push_log(format!(
            "上传开始 {name}（声明大小 {}）← {}",
            humans(size),
            peer_display(&peer)
        ));
    }
    let started = std::time::Instant::now();
    let mut kick = ws_kick().subscribe(); // 停服信号: 立刻中止在途上传并清理
    let mut stream = body.into_data_stream();
    let mut written: u64 = 0;
    let mut last_check: u64 = 0;
    let mut rate_at = started;
    let mut rate_bytes: u64 = 0;
    'upload_body: loop {
        // 停服: 先于读循环判断, 保证 stop() 能在数秒内回收全部在途上传,
        // 否则 start() 的启动清理会在旧 handler 仍在写盘时删掉"在途文件"
        if stopping().load(Ordering::SeqCst) {
            drop(file);
            push_log_warn(format!(
                "上传中止 {name}：服务停止，已清理半截文件 ← {}",
                    peer_display(&peer)
                ));
            return err(StatusCode::SERVICE_UNAVAILABLE, "服务正在停止，上传已中止");
        }
        // 总时长上限: 空闲超时挡不住"每 119s 滴一个字节"的慢速滴流
        if started.elapsed().as_secs() > UPLOAD_MAX_DURATION_SECS {
            drop(file);
            push_log_warn(format!(
                "上传中止 {name}：超过总时长上限（{}s），已清理半截文件 ← {}",
                UPLOAD_MAX_DURATION_SECS,
                peer_display(&peer)
            ));
            return err(StatusCode::REQUEST_TIMEOUT, "上传超时，请重试");
        }
        // 空闲超时(审查回归): 半开连接(信号黑洞/锁屏切换无 RST)会让读循环永久悬挂 ——
        // 120s 无任何字节即中止并清理, 同时限定半截文件可见/可下载的窗口。
        // 与停服信号 select: 客户端不再发数据时也能被 stop() 立即打断
        let chunk = tokio::select! {
            _ = kick.recv() => {
                // ws_kick 同时用于"开/关访问令牌时踢掉旧 WS"。只有真正停服
                // (STOPPING)才中止上传; 切换 PIN 不应把大文件传输当停服回滚。
                if !stopping().load(Ordering::SeqCst) {
                    continue 'upload_body;
                }
                drop(file);
                push_log_warn(format!(
                    "上传中止 {name}：服务停止，已清理半截文件 ← {}",
                    peer_display(&peer)
                ));
                return err(StatusCode::SERVICE_UNAVAILABLE, "服务正在停止，上传已中止");
            }
            r = tokio::time::timeout(
                std::time::Duration::from_secs(UPLOAD_IDLE_TIMEOUT_SECS),
                stream.next(),
            ) => match r {
                Ok(c) => c,
                Err(_) => {
                    drop(file);
                    push_log_warn(format!(
                        "上传中止 {name}：空闲超时（{}s 无数据），已清理半截文件 ← {}",
                        UPLOAD_IDLE_TIMEOUT_SECS,
                        peer_display(&peer)
                    ));
                    return err(StatusCode::GATEWAY_TIMEOUT, "上传超时，请重试");
                }
            },
        };
        let Some(c) = chunk else {
            break; // body 正常结束
        };
        let Ok(c) = c else {
            drop(file);
            if log_admit(peer) {
                push_log_err(format!(
                    "上传中断 {name}：连接断开，已清理半截文件 {}",
                    peer_display(&peer)
                ));
            }
            return err(StatusCode::INTERNAL_SERVER_ERROR, "上传中断");
        };
        // 周期查盘(审查回归): size=0 与谎报 size 的请求体绕过了启动预检,
        // 每 64MB 复查一次, 低于安全余量即中止 —— 防灌满共享盘
        if written - last_check >= UPLOAD_FREE_CHECK_BYTES {
            if let Some(free) = available_space_async(share.clone()).await {
                if free < UPLOAD_FREE_RESERVE_BYTES {
                    drop(file);
                    push_log_warn(format!(
                        "上传中止 {name}：磁盘剩余不足，已写入 {}，已清理半截文件 ← {}",
                        humans(written),
                        peer_display(&peer)
                    ));
                    return err(StatusCode::INSUFFICIENT_STORAGE, "磁盘空间不足，上传已中止");
                }
            }
            last_check = written;
        }
        // 声明大小是硬上限: 客户端多送字节时必须立即中止，不能先把超出部分写盘、
        // 最后再以"声明/实际不符"拒绝 —— 否则谎报小 size 可绕过启动预检灌盘。
        // 不再短路 size==0(审查 B2-3): chunked + X-File-Size:0 曾绕过全部校验,
        // 任意字节落盘且最终回 200; 0 字节合法文件没有 chunk, 不受此判断影响。
        if written.saturating_add(c.len() as u64) > size {
            drop(file);
            push_log_warn(format!(
                "上传中止 {name}：实际内容超过声明大小 {size} 字节，已清理半截文件 {}",
                peer_display(&peer)
            ));
            return err(StatusCode::PAYLOAD_TOO_LARGE, "上传内容超过声明大小");
        }
        if let Err(e) = file.write_all(&c).await {
            drop(file);
            if log_admit(peer) {
                push_log_err(format!(
                    "上传失败 {name}：写入失败（{e}），已清理半截文件 {}",
                    peer_display(&peer)
                ));
            }
            return err(StatusCode::INTERNAL_SERVER_ERROR, format!("写入失败: {e}"));
        }
        written += c.len() as u64;
        // 低速闸: 空闲超时挡不住"每 119s 滴一个字节"的连接, 16 个槽位可被占满数小时。
        // 连续 60s 增量不足 128KB(约 2.1KB/s)即视为占槽不传, 中止并清理。
        // 16KB/60s 的旧阈值(273B/s)仍可让 4 条连接低成本锁死上传槽位。
        if rate_at.elapsed().as_secs() >= 60 {
            if written.saturating_sub(rate_bytes) < 128 * 1024 {
                drop(file);
                push_log_warn(format!(
                    "上传中止 {name}：传输速率过低（60s 内不足 128KB），已清理半截文件 {}",
                    peer_display(&peer)
                ));
                return err(
                    StatusCode::REQUEST_TIMEOUT,
                    "上传速率过低，请检查网络后重试",
                );
            }
            rate_at = std::time::Instant::now();
            rate_bytes = written;
        }
    }
    let generation = stop_generation();
    if stopping().load(Ordering::SeqCst) {
        return err(StatusCode::SERVICE_UNAVAILABLE, "服务正在停止，上传已中止");
    }
    // 刷盘失败不能回 200: 原实现吞掉错误, 断电/坏盘时调用方会以为文件已安全落盘
    if let Err(e) = file.flush().await {
        return err(StatusCode::INTERNAL_SERVER_ERROR, format!("写入失败: {e}"));
    }
    if let Err(e) = file.sync_all().await {
        drop(file);
        if log_admit(peer) {
            push_log_err(format!(
                "上传失败 {name}：写入磁盘失败（{e}），已清理半截文件 {}",
                peer_display(&peer)
            ));
        }
        return err(StatusCode::INTERNAL_SERVER_ERROR, format!("落盘失败: {e}"));
    }
    if written != size {
        push_log_warn(format!(
            "上传中止 {name}：声明 {size} 字节，实际收到 {written} 字节 {}",
            peer_display(&peer)
        ));
        return err(
            StatusCode::BAD_REQUEST,
            format!("上传不完整: 声明 {size} 字节, 实际收到 {written} 字节"),
        );
    }
    let dest_name = name.clone();
    let scope = file_scope(&share).await;
    let dir_key = share
        .join(&dest_name)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| share.clone());
    // Match the delete path's canonical parent, but don't wait for its lock on
    // a blocking thread; a dropped request must not leave a queued publisher.
    let canon_dir = match tokio::task::spawn_blocking(move || {
        std::fs::canonicalize(&dir_key).unwrap_or(dir_key)
    })
    .await
    {
        Ok(dir) => dir,
        Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "转正失败"),
    };
    let dir_guard = file_dir_lock(&canon_dir).lock().await;
    if generation != stop_generation() || stopping().load(Ordering::SeqCst) {
        return err(StatusCode::SERVICE_UNAVAILABLE, "上传发布已中止");
    }
    // A running blocking job survives dropping its JoinHandle. Invalidate it on both
    // request drop and Stop, including when a subsequent Start has cleared `stopping`.
    struct CancelPublication(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl Drop for CancelPublication {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let publication_guard = CancelPublication(Default::default());
    let cancelled = publication_guard.0.clone();
    let file = file.into_std().await;
    let accepted_run = run.0.clone();
    let final_name = match tokio::task::spawn_blocking(move || {
        let _dir_guard = dir_guard;
        let check = || {
            if cancelled.load(Ordering::SeqCst) || generation != stop_generation() {
                Err(std::io::Error::from(std::io::ErrorKind::Interrupted))
            } else {
                Ok(())
            }
        };
        check()?;
        let candidate = dedup_rel_name(&share, &dest_name);
        let dest = share.join(&candidate);
        let base = dest
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(std::io::ErrorKind::InvalidInput)?;
        if base.len() + 6 > 249 {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            if dest
                .with_file_name(format!(".{base}.ccup"))
                .as_os_str()
                .encode_wide()
                .count()
                > 259
            {
                return Err(std::io::ErrorKind::InvalidInput.into());
            }
        }
        // Keep the staging handle through identity capture, but close it before publishing.
        #[cfg(any(unix, windows))]
        let publication = receipt_root.and_then(|root| {
            let meta = file.metadata().ok()?;
            #[cfg(unix)]
            let object = UploadObject::from_metadata(&meta)?;
            #[cfg(windows)]
            let object = UploadObject::from_handle(&file, &meta)?;
            Some(UploadPublication {
                root,
                file: object,
                modified: meta.modified().ok()?,
            })
        });
        #[cfg(not(any(unix, windows)))]
        let publication = {
            let _ = receipt_root;
            None
        };
        drop(file);
        check()?;
        stage.publish(&dest)?;
        if let Some(uid) = upload_id {
            // Windows can finalize the write timestamp when the writer closes. Only
            // read it from the published path if that path still names the writer's object.
            #[cfg(windows)]
            let publication = publication.and_then(|mut evidence| {
                let (meta, object) = UploadObject::read_path(&dest)?;
                if !meta.is_file() || meta.len() != written || object != evidence.file {
                    return None;
                }
                evidence.modified = meta.modified().ok()?;
                Some(evidence)
            });
            // The blocking job may outlive the request. Record before releasing the ID.
            record_upload_result(&uid.0, &candidate, written, publication, Some(accepted_run));
        }
        let elapsed_ms = started.elapsed().as_millis();
        #[cfg(test)]
        after_commit();
        // Once published, finish notifying even if the request was dropped or
        // Stop raced with publication. Keep the directory lock through timeline
        // bookkeeping so a concurrent delete cannot leave behind a stale card.
        record_file_event(&scope, candidate.clone(), written, uploader, sender_id);
        let _ = event_bus().send(r#"{"type":"files:changed","action":"uploaded"}"#.into());
        if log_admit(peer) {
            push_log_ok(format!(
                "上传完成 {candidate}（{}，用时 {}ms{}）← {}",
                humans(written),
                elapsed_ms,
                if candidate != dest_name {
                    format!("，改名自 {dest_name}")
                } else {
                    String::new()
                },
                peer_display(&peer)
            ));
        }
        Ok::<_, std::io::Error>(candidate)
    })
    .await
    {
        Ok(Ok(n)) => n,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::Interrupted => {
            return err(StatusCode::SERVICE_UNAVAILABLE, "上传发布已中止")
        }
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return err(StatusCode::CONFLICT, "同名文件或上传标记已存在")
        }
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::InvalidInput => {
            return err(StatusCode::BAD_REQUEST, "文件名或路径过长")
        }
        Ok(Err(e)) => return err(StatusCode::INTERNAL_SERVER_ERROR, format!("转正失败: {e}")),
        Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "转正失败"),
    };
    // final: 改名后的实际落盘名(相对路径), 前端据此提示"已存为 xxx"
    Json(serde_json::json!({
        "ok": true,
        "name": name,
        "final": final_name,
        "size": written,
        "shareRun": run.0
    }))
    .into_response()
}

#[cfg(test)]
#[tokio::test]
async fn committed_upload_notifies_after_request_is_dropped() {
    let _state = state_lock();
    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let mut nonce = [0; 8];
    getrandom::getrandom(&mut nonce).unwrap();
    let id = format!("cancel-commit-{:016x}", u64::from_ne_bytes(nonce));
    let share = Fixture(PathBuf::from(format!(".{id}")));
    std::fs::create_dir(&share.0).unwrap();
    let scope = file_scope(&share.0).await;
    let canonical = std::fs::canonicalize(&share.0).unwrap();
    let peer = axum::extract::ConnectInfo("192.0.2.19:12345".parse().unwrap());
    let mut headers = HeaderMap::new();
    headers.insert("X-Filename", "report.txt".parse().unwrap());
    headers.insert("X-File-Size", "4".parse().unwrap());
    headers.insert("X-Upload-Id", id.parse().unwrap());
    headers.insert("X-Nickname", "sender".parse().unwrap());

    let cards = || {
        file_events()
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.scope == scope)
            .map(|entry| entry.event.clone())
            .collect::<Vec<_>>()
    };
    let mut events = event_bus().subscribe();
    let run = ShareRun("fixture-run".into());
    let short = upload(
        State(share.0.clone()),
        Extension(run.clone()),
        peer,
        headers.clone(),
        Body::empty(),
    )
    .await;
    assert_eq!(short.status(), StatusCode::BAD_REQUEST);
    assert!(!share.0.join("report.txt").exists());
    assert!(!upload_results().lock().unwrap().contains_key(&id));
    assert!(cards().is_empty());

    let (committed, wait_commit) = tokio::sync::oneshot::channel();
    let (resume, wait_resume) = std::sync::mpsc::channel();
    let request = tokio::spawn(upload_inner(
        State(share.0.clone()),
        run,
        peer,
        headers,
        Body::from("data"),
        move || {
            committed.send(()).unwrap();
            let _ = wait_resume.recv_timeout(std::time::Duration::from_secs(5));
        },
    ));
    let limit = std::time::Duration::from_secs(5);
    tokio::time::timeout(limit, wait_commit)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(std::fs::read(share.0.join("report.txt")).unwrap(), b"data");
    assert_eq!(upload_results().lock().unwrap()[&id].name, "report.txt");
    assert!(cards().is_empty());
    request.abort();
    assert!(matches!(request.await, Err(e) if e.is_cancelled()));
    resume.send(()).unwrap();

    // The blocking publisher still owns the directory lock; acquiring it
    // proves post-commit work finished without the request future resuming.
    let _finished = tokio::time::timeout(limit, file_dir_lock(&canonical).lock())
        .await
        .unwrap();
    let cards = cards();
    assert_eq!(cards.len(), 1);
    assert_eq!(
        (&*cards[0].name, &*cards[0].uploader, cards[0].size),
        ("report.txt", "sender", 4)
    );
    assert_eq!(events.try_recv().unwrap(), r#"{"type":"chat:new"}"#);
    assert_eq!(
        events.try_recv().unwrap(),
        r#"{"type":"files:changed","action":"uploaded"}"#
    );
    assert!(matches!(
        events.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    upload_results().lock().unwrap().remove(&id);
    file_events()
        .lock()
        .unwrap()
        .retain(|entry| entry.scope != scope);
    uploaders()
        .lock()
        .unwrap()
        .remove(&format!("{scope}report.txt"));
}

/// 断点查询: 返回该文件已有断点字节数(0 = 无断点/不属于本次上传会话, 从头传)。
/// 纯只读: 不创建任何目录(否则任意查询串即可在共享目录里刷出空目录树)。
#[derive(serde::Deserialize, serde::Serialize, Clone)]
pub(crate) struct LedgerCell {
    len: u64,
    #[serde(default)]
    hash: String,
}

/// 只接受形如 `offset => {len, hash}` 的格子; 长度为 0 或 hash 缺失视为形状非法。
/// **空对象 `{}` 是合法账本**(会话已建、尚无格登记): 拒空会把它回落成 part 长度 ——
/// 并行会话 part 预分配为全量, 回落即谎报 received=size → 前端复活路径假完成丢文件。
pub(crate) fn valid_ledger(raw: Option<serde_json::Value>) -> Option<HashMap<String, LedgerCell>> {
    let raw = raw?.as_object()?.clone();
    let mut out = HashMap::new();
    for (k, v) in raw {
        let Ok(off) = k.parse::<u64>() else {
            return None;
        };
        let cell: LedgerCell = serde_json::from_value(v).ok()?;
        if cell.len == 0 || cell.hash.is_empty() {
            return None;
        }
        out.insert(off.to_string(), cell);
    }
    Some(out)
}

/// meta 第三行三态:
/// - Missing  = 旧版两行 meta(真 legacy 顺序会话, part 未预分配, 长度=真实已收, 可兜底);
/// - Invalid  = 有行但形状非法(v1.1.5/6 数字账本 `{"0":n}` 或损坏) —— 内容不可信:
///   进度绝不回落 part_len(预分配=全量 → 假完成), 也不得走 legacy 截断分支(会把
///   并行会话 part 截断并伪造 [0,offset) 覆盖 → 零洞脏文件), offset==0 重建、offset>0 409;
/// - Valid     = 并行账本(含空 `{}`)。
pub(crate) enum LedgerState {
    Missing,
    Invalid,
    Valid(HashMap<String, LedgerCell>),
}

pub(crate) fn ledger_state(line3: Option<&str>) -> LedgerState {
    match line3 {
        None => LedgerState::Missing,
        Some(l) => match serde_json::from_str::<serde_json::Value>(l) {
            Err(_) => LedgerState::Invalid,
            Ok(v) => match valid_ledger(Some(v)) {
                Some(m) => LedgerState::Valid(m),
                None => LedgerState::Invalid,
            },
        },
    }
}

// Query's form decoder replaces invalid UTF-8. Validate the bytes first so a
// progress or cancel request cannot acquire a different session's filename.
pub(crate) fn upload_path_query(uri: &axum::http::Uri) -> Option<HashMap<String, String>> {
    percent_decode_str(uri.query()?).decode_utf8().ok()?;
    axum::extract::Query::try_from_uri(uri).ok().map(|q| q.0)
}

pub(crate) async fn upload_progress(
    State(share): State<PathBuf>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
    uri: axum::http::Uri,
) -> Response {
    let Ok(_permit) = upload_meta_permits().try_acquire() else {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "断点查询过于频繁，请稍后再试",
        );
    };
    let Some(_peer_slot) = peer_slot_try_acquire(normalize_peer(addr.ip()), 2, PeerSlotKind::Meta)
    else {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "该设备查询过于频繁，请稍后再试",
        );
    };
    let Some(params) = upload_path_query(&uri) else {
        return err(StatusCode::BAD_REQUEST, "缺少或非法的文件名");
    };
    let raw = params.get("name").map(String::as_str).unwrap_or("");
    let Some(name) = safe_rel_path(raw, true) else {
        return err(StatusCode::BAD_REQUEST, "缺少或非法的文件名");
    };
    // part 路径按会话指纹派生(带 id 时, 与 upload 一致); 无 id 的查询回落旧命名
    // (仅升级接力时可能命中升级前的旧断点)
    let id_param = params.get("id").cloned().unwrap_or_default();
    let (part, part_meta) = if id_param.is_empty() {
        let p = share.join(format!("{name}{UPLOAD_PART_SUFFIX}"));
        (p.clone(), part_meta_path(&p))
    } else {
        session_part_path(&share, &name, &id_param)
    };
    let part_len = tokio::fs::metadata(&part).await.map(|m| m.len()).ok();
    // meta 三行: 会话 id / 最终落盘名 / 分片账本(并行会话)
    // 只读前 4KB —— 与 paths.rs session_meta_id 的 B2-18 纪律对齐: 共享目录被放入
    // 超大 .ccpart.meta 时不得整份读入内存(2026-12-22 深检 P2-24)。
    let meta = async {
        use tokio::io::AsyncReadExt;
        // take(self) 按值消费, file 无需 mut(深检 P2-24)
        let file = tokio::fs::File::open(&part_meta).await.ok()?;
        let mut buf = Vec::with_capacity(4096);
        file.take(4096).read_to_end(&mut buf).await.ok()?;
        String::from_utf8(buf).ok()
    }
    .await
    .unwrap_or_default();
    let mut meta_lines = meta.lines();
    let meta_id = meta_lines.next().unwrap_or("").trim().to_string();
    let meta_final = meta_lines
        .next()
        .map(|l| safe_rel_path(l.trim(), false).unwrap_or_default())
        .unwrap_or_default();
    let line3 = meta_lines.next();
    let state = ledger_state(line3);
    let mut ledger = match &state {
        LedgerState::Valid(cells) => Some(cells.clone()),
        _ => None,
    };
    // 并行分片会话: part 是预分配的稀疏文件, 长度恒等于全量 —— 完成度只能看账本。
    // 三态分流(关键): Valid 看账本; Missing(真 legacy, part 未预分配)才可用长度兜底;
    // Invalid(形状非法)一律 0 —— 否则预分配长度被当成全量 → 前端复活路径假完成丢文件
    let mut received = match &state {
        LedgerState::Valid(cells) => cells.values().map(|c| c.len).sum::<u64>(),
        LedgerState::Missing => part_len.unwrap_or(0),
        LedgerState::Invalid => 0,
    };
    // 带会话 id 查询时校验断点归属: 断点属于别的上传 → 返回 0(从头传), 防同名拼接脏文件。
    // **账本同样必须按归属下发**: 同名新内容是不同会话, 若把上一会话的账本发给它,
    // 客户端会把这些格子当"已覆盖"直接跳过 —— 大小相同时全部跳过 → 假报"完成",
    // 新内容根本没上传, 也不会触发同名改名(正是实测遇到的"改名不生效")
    if let Some(id) = params.get("id") {
        if meta_id != id.trim() {
            received = 0;
            ledger = None;
        } else if part_len.is_none() && !meta_final.is_empty() {
            // 断点不在但 meta 记录本会话 = 已转正: 按 meta 的**最终名**核对大小
            // (按原始名核对不上改名后的 xxx(1).zip, 会误判未完成触发整份重传)
            if let Some(s) = params.get("size").and_then(|v| v.parse::<u64>().ok()) {
                if s > 0 {
                    if let Ok(fm) = tokio::fs::metadata(share.join(&meta_final)).await {
                        if fm.is_file() && fm.len() == s {
                            received = s;
                        }
                    }
                }
            }
        }
    }
    // 断点与 meta 都不在但最终文件(原始名)已转正且大小吻合(可选 size 参数) → 报告完成:
    // 大分片下"响应在途冻结/丢失 → 客户端闲置超时中止重查"的场景,
    // 不至于把已转正的文件从头重传(与 upload handler 的"恰为目标大小即确认"同语义;
    // 兜底旧版单行 meta/无 meta 的会话 —— 并行会话账本存在时不可走此径, 空账本会被误判完成)。
    // **只对本会话或不带 id 的旧版查询生效**: 同名新会话(id 不匹配)绝不能套用
    // 上一会话的完成事实, 否则同样会假报"完成"跳过上传、不触发改名
    let id_ok = params.get("id").is_none_or(|id| meta_id == id.trim());
    // 只有真 legacy(第三行缺失)才允许"断点不在但同名成品大小吻合"的兜底:
    // Invalid(账本形状非法)走此径会拿他人同尺寸文件冒充完成
    if id_ok && matches!(state, LedgerState::Missing) && part_len.is_none() && received == 0 {
        if let Some(s) = params.get("size").and_then(|v| v.parse::<u64>().ok()) {
            if s > 0 {
                if let Ok(fm) = tokio::fs::metadata(share.join(&name)).await {
                    if fm.is_file() && fm.len() == s {
                        received = s;
                    }
                }
            }
        }
    }
    Json(serde_json::json!({
        "received": received,
        "chunks": ledger,
    }))
    .into_response()
}

/// 上传幂等查询: 客户端超时/响应丢失后, 重试前先确认该 uploadId 是否已完成。
pub(crate) async fn upload_status(
    State(share): State<PathBuf>,
    Extension(run): Extension<ShareRun>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let Ok(_permit) = upload_meta_permits().try_acquire() else {
        return err(StatusCode::TOO_MANY_REQUESTS, "查询过于频繁，请稍后再试");
    };
    let Some(_peer_slot) = peer_slot_try_acquire(normalize_peer(addr.ip()), 2, PeerSlotKind::Meta)
    else {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "该设备查询过于频繁，请稍后再试",
        );
    };
    let id = params.get("id").map(String::as_str).unwrap_or("").trim();
    if id.is_empty() {
        return err(StatusCode::BAD_REQUEST, "缺少上传标识");
    }
    let active = active_upload_ids()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(id);
    let hit = upload_results()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(id)
        .cloned();
    // Older clients interpret done:false as a definite miss. Omit done when
    // publication is indeterminate so they cannot discard a pending outcome.
    let unconfirmed = || serde_json::json!({ "ok": true, "unconfirmed": true });
    let outcome = match hit {
        Some(r) => tokio::task::spawn_blocking(move || r.still_published(&share).then_some(r))
            .await
            .ok()
            .flatten()
            .map_or_else(
                unconfirmed,
                |r| {
                    serde_json::json!({
                        "ok": true, "done": true, "publicationVerified": true,
                        "name": r.name, "size": r.size, "shareRun": r.share_run
                    })
                },
            ),
        None if active => unconfirmed(),
        None if headers.contains_key(SHARE_RUN_HEADER) => {
            serde_json::json!({ "ok": true, "done": false, "shareRun": run.0 })
        }
        None => serde_json::json!({ "ok": true, "done": false }),
    };
    ([(header::CACHE_CONTROL, "no-store")], Json(outcome)).into_response()
}

/// 用户取消上传时立即清理断点, 已写入数据不再等 7 天 TTL 白占磁盘。
/// 只允许删除与 id 匹配的会话产物, 防止猜 id 删他人断点。
pub(crate) async fn upload_cancel(
    State(share): State<PathBuf>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
    uri: axum::http::Uri,
) -> Response {
    let Ok(_permit) = upload_meta_permits().try_acquire() else {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "取消请求过于频繁，请稍后再试",
        );
    };
    let Some(_peer_slot) = peer_slot_try_acquire(normalize_peer(addr.ip()), 2, PeerSlotKind::Meta)
    else {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "该设备请求过于频繁，请稍后再试",
        );
    };
    let Some(params) = upload_path_query(&uri) else {
        return err(StatusCode::BAD_REQUEST, "缺少或非法的文件名");
    };
    let raw = params.get("name").map(String::as_str).unwrap_or("");
    let Some(name) = safe_rel_path(raw, true) else {
        return err(StatusCode::BAD_REQUEST, "缺少或非法的文件名");
    };
    let Some(id) = params.get("id").filter(|s| !s.trim().is_empty()) else {
        return err(StatusCode::BAD_REQUEST, "缺少会话标识");
    };
    let id = id.trim();
    let (part, meta) = session_part_path(&share, &name, id);
    let name_for_log = name.clone();
    // 整文件直传已无服务端断点: 本接口只负责清理 v1.1.5-1.1.7 旧版遗留的 .ccpart。
    // 旧实现在此查 active_uploads 并写 cancel_requests() 等"在途取消", 但两侧 key
    // (import_temp_name 的 .ccimport-*.ccpart vs session_part_path 的 <name>.<hash>.ccpart)
    // 永不相等, 且集合只写不读 —— 该分支从未生效, 已删除(审查 S4)。
    let id = id.to_owned();
    let removed = tokio::task::spawn_blocking(move || {
        if part
            .parent()
            .and_then(|p| p.canonicalize().ok())
            .zip(share.canonicalize().ok())
            .is_none_or(|(dir, root)| !dir.starts_with(root))
            || session_meta_id(&meta).as_deref() != Some(id.as_str())
        {
            return false;
        }
        let mut removed = false;
        if std::fs::symlink_metadata(&part).is_ok_and(|m| m.is_file()) {
            removed |= std::fs::remove_file(&part).is_ok();
        }
        if std::fs::metadata(&meta).is_ok() {
            removed |= std::fs::remove_file(&meta).is_ok();
        }
        removed
    })
    .await
    .unwrap_or(false);
    if removed {
        push_log(format!("取消上传并清理断点 {name_for_log}"));
    }
    Json(serde_json::json!({ "ok": true, "removed": removed })).into_response()
}

/// 大小格式化 [同步: App.vue fmtSize] —— B 不带小数, 其余一位小数, 单位表两端一致
pub(crate) fn humans(n: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{v:.0} {}", units[i])
    } else {
        format!("{v:.1} {}", units[i])
    }
}

pub(crate) async fn delete_file(
    State(share): State<PathBuf>,
    Extension(run): Extension<ShareRun>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
    AxPath(raw): AxPath<String>,
    headers: HeaderMap,
) -> Response {
    let condition = headers.get(SHARE_RUN_HEADER).and_then(|v| v.to_str().ok());
    if !condition.is_some_and(|v| run.matches(v)) {
        let message = if condition.is_none_or(|value| value.is_empty()) {
            "此客户端未提供共享会话：请刷新网页或升级客户端；API 请先读取 GET /api/files，再用 X-CC-Share-Run 调用 /api/delete-bound"
        } else {
            "共享会话已切换，请刷新文件列表后重新确认删除"
        };
        return err(StatusCode::PRECONDITION_FAILED, message);
    }
    let not_found = || {
        (
            StatusCode::NOT_FOUND,
            [(header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({ "error": "文件不存在", "shareRun": run.0 })),
        )
            .into_response()
    };
    let peer = normalize_peer(addr.ip());
    let Some(name) = safe_rel_path(raw.trim_start_matches('/'), false) else {
        return err(StatusCode::BAD_REQUEST, "非法的文件名");
    };
    // 用 canonical 真实名做保护检查: Windows 的 8.3 短名等别名 canonicalize 后
    // 仍会落回真实路径, 按请求名算 key/marker 会漏检, 导致删掉在途文件/完整性标记。
    let Some((path, resolved_name)) = ({
        let share2 = share.clone();
        let name2 = name.clone();
        tokio::task::spawn_blocking(move || resolve_existing(&share2, &name2))
            .await
            .ok()
            .flatten()
    }) else {
        return not_found();
    };
    // Serialize the check and deletion with staging and publication.
    // 分片: 与"同目录"的发布互斥, 不同目录的删除不再全局排队。
    let del_dir_raw = share
        .join(&resolved_name)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| share.clone());
    // 与上传发布锁同口径(canonical 父目录): 共享根含符号链接组件时,
    // 非 canonical 键会让发布与删除命中不同分片, 互斥失效(终审 P2)
    let fallback = del_dir_raw.clone();
    let del_dir = tokio::task::spawn_blocking(move || {
        std::fs::canonicalize(&del_dir_raw).unwrap_or(del_dir_raw)
    })
    .await
    .unwrap_or(fallback);
    let scope = file_scope(&share).await;
    let op_guard = file_dir_lock(&del_dir).lock().await;
    if is_stage_name(
        &resolved_name
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase(),
    ) {
        return err(StatusCode::CONFLICT, "上传临时文件不可删除");
    }
    // 在途上传保护: active_uploads 的登记键是 .ccimport-*.ccpart 临时路径, 按最终名查
    // 永不命中(死防线, 2026-12-02 深查 P3)。实际保护靠上面持有的 file_op_lock: 上传落盘
    // 的 rename 与本删除串行 —— 删除先于 rename 时文件尚不存在(resolve 已 404),
    // rename 先于删除时上传已完成, 删除是合法的。
    // 标记检查涉及共享目录上的文件读取(可能是 NFS/休眠盘): 放进阻塞线程,
    // 否则一次 DELETE 就能卡住一个 tokio worker, 连带冻结 WS 心跳与所有 API。
    let (system_ccup, uploading) = {
        let share2 = share.clone();
        let name2 = resolved_name.clone();
        tokio::task::spawn_blocking(move || {
            let base = name2.rsplit('/').next().unwrap_or("").to_string();
            let is_ccup = base.to_ascii_lowercase().ends_with(".ccup");
            let system_ccup = is_ccup && is_system_ccup(&share2.join(&name2));
            let uploading = share2
                .join(&name2)
                .parent()
                .and_then(|parent| read_ccup_prefix(&parent.join(format!(".{base}.ccup")), 256))
                .is_some_and(|s| is_upload_token(ccup_marker_token(&s).0));
            (system_ccup, uploading)
        })
        .await
        .unwrap_or((true, true))
    };
    // 系统上传标记不是用户数据: 删掉它会解除在途上传的保护, 半截成品随后会被
    // 当成完整文件列出/下载。用户自建的 .ccup(内容不是系统令牌)仍允许删除。
    if system_ccup {
        return err(StatusCode::CONFLICT, "上传完整性标记不可删除");
    }
    // 只有"系统上传令牌"才代表正在写入。上传成功但标记删除失败会留下 "ok",
    // 用户自建的同名 .ccup 也不属于上传中 —— 二者都不应把文件永久锁成 409。
    if uploading {
        return err(
            StatusCode::CONFLICT,
            "该文件正在上传中，请等上传完成后再删除",
        );
    }
    // 符号链接只删链接本身: safe_join_existing 返回的是 canonical 目标路径,
    // 直接 remove 会删掉共享目录里的另一个真实文件。
    let raw_path = share.join(&name);
    let is_link = tokio::fs::symlink_metadata(&raw_path)
        .await
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);
    let victim = if is_link { &raw_path } else { &path };
    let res = match tokio::fs::remove_file(victim).await {
        Ok(()) => {
            // 已发出的分享票据立即作废: 文件没了, 链接不能继续悬空授权
            share_tickets()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|_, t| t.name != name && t.name != resolved_name);
            recent_tickets()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|_, r| r.name != name && r.name != resolved_name);
            if log_admit(peer) {
                push_log(format!(
                    "删除 {name}{} ← {}",
                    if resolved_name != name {
                        format!("（实际 {resolved_name}）")
                    } else {
                        String::new()
                    },
                    peer
                ));
            }
            for cache in [uploaders(), uploader_senders()] {
                let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
                map.remove(&format!("{scope}{name}"));
                map.remove(&format!("{scope}{resolved_name}"));
            }
            // 文件删除后其时间线卡片一并消失: 清掉持久化的文件事件并通知各端重拉
            {
                let mut ev = file_events().lock().unwrap_or_else(|e| e.into_inner());
                let before = ev.len();
                ev.retain(|e| {
                    e.scope != scope || (e.event.name != name && e.event.name != resolved_name)
                });
                if ev.len() != before {
                    drop(ev);
                    schedule_file_events_save();
                    broadcast_event("chat:new");
                }
            }
            broadcast_event("files:changed");
            let resp = Json(serde_json::json!({ "ok": true, "shareRun": run.0 })).into_response();
            // 删除后自底向上剪空目录(锁外, 与上传 create_dir_all 竞争窗口最小)(B2-7)
            if let Some(parent) = victim.parent().map(|p| p.to_path_buf()) {
                drop(op_guard);
                let _ = tokio::task::spawn_blocking(move || prune_empty_parents(&parent)).await;
                return resp;
            }
            resp
        }
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                // resolve(锁前)与删除之间文件被并发删除: 按资源不存在回报 404,
                // 500 会让前端把竞态误判成服务端故障(遍2 P3-7)
                not_found()
            } else {
                if log_admit(peer) {
                    push_log_err(format!("删除失败 {name}: {e} ← {}", peer_display(&peer)));
                }
                err(StatusCode::INTERNAL_SERVER_ERROR, format!("删除失败: {e}"))
            }
        }
    };
    drop(op_guard);
    res
}
