//! 路径安全/工具: 相对路径校验、canonicalize 越界防护、通用小工具
//! 从 server.rs 拆出(P0 结构手术); 经 `use super::*` 回接 server 作用域,
//! crate 内路径 `crate::server::<item>` 由 server.rs 的 `pub use` 重导出保持不变。

use super::*;

// ---------------------------------------------------------------- //
// 路径安全 / 工具
// ---------------------------------------------------------------- //

/// 相对路径校验: 输入应为**已解码**字符串(axum Path/Query 提取器自带一次解码;
/// X-Filename 请求头由 upload 处理解码一次后再传入)。逐段检查(拒绝空/./.. 与非法字符),
/// 允许子目录(整目录上传), 段数上限与文件列表递归深度一致。
/// 返回以 "/" 连接的相对路径; 保证 join 后不越出共享目录。
pub(crate) fn safe_rel_path(raw: &str, for_upload: bool) -> Option<String> {
    // 只在 Windows 把 `\` 视作分隔符。Unix 的 `\` 是合法文件名字符: 全局归一化会让
    // 列表里的 `a\b.txt` 与真实存在的 `a/b.txt` 指向同一路径(删除/下载串文件)。
    let norm = if cfg!(windows) {
        raw.replace('\\', "/")
    } else {
        raw.to_string()
    };
    let mut parts: Vec<String> = Vec::new();
    for seg in norm.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        // Windows 非法字符只在上传入口拒绝；读路径必须允许既有 Unix 合法文件，
        // 否则列表可见但下载/删除会全部 400。
        if for_upload && seg.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) {
            return None;
        }
        // 控制字符(CR/LF/TAB/NUL 等, Windows 文件名非法, 落 macOS/Linux 会创建出
        // 带换行的文件名, 跨端互传必出问题)与 RTL 覆写符(U+202A-E, "exe.jpg" 反转
        // 伪装扩展名的社工手法)一律上传拒绝 —— 既有含这些字符的文件仍可下载/删除
        if for_upload
            && seg
                .chars()
                .any(|c| c.is_control() || ('\u{202A}'..='\u{202E}').contains(&c))
        {
            return None;
        }
        // 以下三类"Windows 侧非法、别处合法"的形态仅上传入口拒绝 ——
        // 共享目录里的既有文件(报告 .pdf / v1.1..txt / aux.pdf, 在 macOS/Linux 完全合法)
        // 若读路径也拦, 会列表可见但下载/删除全 400, 既取不回也清不掉
        if for_upload {
            // 前导/尾随空格: 不在服务端静默改名, 否则客户端展示名与落盘名不一致
            if seg.trim() != seg {
                return None;
            }
            if seg.ends_with('.') {
                return None; // Windows 保留形态(结尾点)
            }
            // Windows 保留设备名: NUL/CON/COM1… 打开的是设备而非文件
            // (写入被静默丢弃或挂起, rename 转正必失败 → 上传"成功"后文件消失)。
            // stem 必须再 trim: Windows 解析时剥掉点前尾随空格, "con .txt" 实为 CON 设备;
            // 另 CONIN$/CONOUT$ 同属保留设备名
            let stem = seg
                .split('.')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_uppercase();
            if matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                    | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
                    // Windows 把上标数字 ¹²³ 也按设备号解析(COM¹ 等价 COM1)
                    | "COM¹" | "COM²" | "COM³"
                    | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
                    | "LPT¹" | "LPT²" | "LPT³"
            ) {
                return None;
            }
        }
        // Windows 读路径别名: Win32 会去掉段尾的点/空格, `:` 表示 ADS/盘符。
        // 真实共享文件不可能长这样; 放行只会让 DELETE/下载用别名绕过按名字
        // 建立的保护(active_uploads key、`.{名}.ccup` 完整性标记)。
        if cfg!(windows) && (seg.contains(':') || seg.ends_with('.') || seg.ends_with(' ')) {
            return None;
        }
        parts.push(seg.to_string());
    }
    if parts.is_empty() || parts.len() > UPLOAD_MAX_DEPTH {
        return None;
    }
    // 保留内部产物后缀: 仅上传入口拒绝(防止 ".victim.ccup/x" 创建同名目录)。
    // 读路径必须放行 —— 用户自己就有 `.x.ccup` 文件时, 若连删除都拒绝, 数据在
    // UI 里永久不可达; 下载/删除的真实安全由 marker 令牌与用户类型判断负责。
    if for_upload {
        for seg in &parts {
            let s = seg.to_ascii_lowercase();
            if s.ends_with(UPLOAD_PART_SUFFIX)
                || s.ends_with(UPLOAD_PART_META_SUFFIX)
                || s.ends_with(&format!("{}.tmp", UPLOAD_PART_META_SUFFIX))
                || s.ends_with(".ccup")
            {
                return None;
            }
        }
    }
    if let Some(last) = parts.last() {
        // 系统垃圾文件仅上传入口拒绝: 既有 .DS_Store 等仍可下载/删除(否则清不掉)
        if for_upload && is_junk_file(last) {
            return None;
        }
    }
    Some(parts.join("/"))
}

/// 断点旁路元数据文件(记录上传会话 id): <part>.meta
pub(crate) fn part_meta_path(part: &Path) -> PathBuf {
    let mut s = part.as_os_str().to_owned();
    s.push(UPLOAD_PART_META_SUFFIX);
    PathBuf::from(s)
}

/// 会话私有断点文件: <name>.<idhash>.ccpart —— **part 按会话隔离**。
/// 共享单一 part 文件时, 接管竞态会静默污染内容: A 传到一半连接僵死(字节滞留内核
/// 缓冲), 30s 无写入后 B 接管(truncate 重置 part); A 的连接复活把迟到字节继续写进
/// 同一个文件 —— A 的账本登记会被 id 校验拒绝, 但**字节已落进 B 的文件**: 若 B 恰好
/// 已登记完成同一区间, 迟到字节覆盖其上, 收齐转正即产出脏数据且无任何告警。
/// part 名带会话指纹后, 接管的新会话用全新文件, 旧会话的迟到字节写进的是无人消费
/// 的旧文件(由 clean_stale_parts 按 TTL 回收), 窗口彻底关闭。
/// idhash = FNV-1a 64 位十六进制: 派生自已消毒的 upload_id, 同会话稳定可续传,
/// 不同会话(不同名/不同内容/不同 mtime)不同名
pub(crate) fn session_hash(upload_id: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in upload_id.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

pub(crate) fn session_part_path(share: &Path, name: &str, upload_id: &str) -> (PathBuf, PathBuf) {
    let part = share.join(format!(
        "{name}.{}{UPLOAD_PART_SUFFIX}",
        session_hash(upload_id)
    ));
    (part.clone(), part_meta_path(&part))
}

/// 同名自动改名(上传不覆盖既有文件): `报告.pdf` 已存在 → 依次探测 `报告(1).pdf`、
/// `报告(2).pdf` … 取第一个空闲名; 目录无同名时原样返回。
/// 只改末段文件名, 子目录前缀不动; 无扩展名/点开头文件(.gitignore, 首段为空)整体视为
/// stem, 避免 ".gitignore" 被拆成空 stem + "gitignore" 扩展名。循环上限防病态目录。
/// 上传入口 create_new 撞名后调用(整文件直传路径); 单测覆盖变体规则
pub(crate) fn dedup_hints() -> &'static Mutex<HashMap<PathBuf, u32>> {
    static H: OnceLock<Mutex<HashMap<PathBuf, u32>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn dedup_rel_name(dir: &Path, rel: &str) -> String {
    if !dir.join(rel).exists() {
        return rel.to_string();
    }
    let (dirp, file) = match rel.rsplit_once('/') {
        Some((d, f)) => (format!("{d}/"), f),
        None => (String::new(), rel),
    };
    let (stem, ext) = match file.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, Some(e)),
        _ => (file, None),
    };
    // 上次命中的序号作为起点: 同一目录反复上传同名文件时, 旧实现每次都从 1
    // 开始做最多 1 万次 stat; 且调用发生在全局 file_op_lock 内, 慢盘会串行
    // 拖死所有上传/删除。
    let key = dir.join(rel);
    let hint = dedup_hints()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .copied()
        .unwrap_or(1)
        .max(1);
    // 上限 999 而非 1 万: 该循环发生在全局 file_op_lock 内, 慢盘上 1 万次 stat
    // 会把所有上传/删除串行拖住; 999 个同名变体对正常使用已足够。
    for i in hint..1000u32 {
        let cand = match ext {
            Some(e) => format!("{stem}({i}).{e}"),
            None => format!("{stem}({i})"),
        };
        let full = format!("{dirp}{cand}");
        if !dir.join(&full).exists() {
            let mut h = dedup_hints().lock().unwrap_or_else(|e| e.into_inner());
            if h.len() > 4096 {
                h.clear();
            }
            h.insert(key, i.saturating_add(1));
            return full;
        }
    }
    rel.to_string() // 千级变体全占(实际不可达): 回落后由 publish 的 AlreadyExists 兜底为 409, 绝不覆盖
}

/// 可安全 inline 预览的扩展名: 排除 html/svg/xml 等能在服务同源执行脚本的类型
pub(crate) fn is_inline_safe(name: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "jpg"
            | "jpeg"
            | "png"
            | "gif"
            | "webp"
            | "bmp"
            | "avif"
            | "pdf"
            | "txt"
            | "md"
            | "log"
            | "csv"
            | "mp3"
            | "mp4"
            | "webm"
            | "mov"
            | "m4a"
            | "ogg"
            | "wav"
    )
}

/// 会话断点是否真的属于内部产物: 除文件名带 16hex 指纹外, 还要求同名 .meta
/// 的首行会话 id 经 FNV 后与文件名指纹一致。用户自己恰好命名的
/// `xxx.0123456789abcdef.ccpart` 没有匹配 meta, 不会被隐藏/清理。
pub(crate) fn session_part_meta_matches(file: &Path, low: &str) -> bool {
    let record = low
        .strip_suffix(".ccpart.meta.tmp")
        .or_else(|| low.strip_suffix(UPLOAD_PART_META_SUFFIX));
    // part_meta_path appends the full metadata suffix to the part path.
    let Some(hash) = record
        .map(|pre| pre.strip_suffix(UPLOAD_PART_SUFFIX).unwrap_or(pre))
        .or_else(|| low.strip_suffix(UPLOAD_PART_SUFFIX))
        .and_then(|pre| pre.rsplit_once('.'))
        .filter(|(base, _)| !base.is_empty())
        .map(|(_, hash)| hash)
        .filter(|h| {
            h.len() == 16
                && h.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
    else {
        return false;
    };
    let meta = if record.is_some() {
        file.to_path_buf()
    } else {
        part_meta_path(file)
    };
    // 只读前 4KB: meta 首行即够; 本地/外部盘塞巨 .meta 曾可被列表轮询整份读入(B2-18)
    session_meta_id(&meta).is_some_and(|id| session_hash(&id) == hash)
}

pub(crate) fn session_meta_id(meta: &Path) -> Option<String> {
    if !std::fs::symlink_metadata(meta).ok()?.is_file() {
        return None;
    }
    let content = {
        use std::io::Read;
        let mut buf = String::new();
        let n = std::fs::File::open(meta)
            .ok()?
            .take(4096)
            .read_to_string(&mut buf)
            .ok()?;
        if n == 4096 && !buf.contains('\n') {
            return None;
        }
        buf
    };
    let id = content.lines().next().unwrap_or("").trim();
    (!id.is_empty()).then(|| id.to_owned())
}

/// 共享目录遍历时跳过断点产物(中间文件与其 meta 及原子写临时名; 大小写不敏感——exFAT/U盘 拷来的变体同样跳)
pub(crate) fn is_stage_name(lower: &str) -> bool {
    let Some((pid, seq)) = lower
        .strip_prefix(".ccimport-")
        .and_then(|s| s.strip_suffix(".ccpart"))
        .and_then(|s| s.split_once('-'))
    else {
        return false;
    };
    [pid, seq]
        .iter()
        .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

pub(crate) fn is_part_artifact(path: &Path, fname: &str) -> bool {
    let f = fname.to_ascii_lowercase();
    session_part_meta_matches(path, &f)
        || is_stage_name(&f)
        // 完整性标记(见 upload 的 .{名}.ccup): 硬中断残留的半截成品凭它识别,
        // 不进列表、不参与下载; 恢复时另行检查标记归属
        || (f.starts_with('.') && f.ends_with(".ccup"))
}

/// 系统垃圾文件: 不进列表、上传拒绝。.DS_Store 记录了目录内曾出现过的文件名(隐私),
/// Thumbs.db/desktop.ini 是 Windows 缩略图缓存, ._ * 是 exFAT 的 AppleDouble 元数据
pub(crate) fn is_junk_file(fname: &str) -> bool {
    let f = fname.to_ascii_lowercase();
    f == ".ds_store" || f == "thumbs.db" || f == "desktop.ini" || f.starts_with("._")
}

/// 正在流式写入的会话计数。取消请求不能直接删除仍被 handler 打开的 part，
/// 否则 Unix 上会写入已删除 inode、Windows 上会因句柄占用删除失败。
pub(crate) fn active_uploads() -> &'static Mutex<HashMap<PathBuf, usize>> {
    static ACTIVE: OnceLock<Mutex<HashMap<PathBuf, usize>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn active_key(path: &Path) -> PathBuf {
    // 只有 Windows 默认大小写不敏感; Linux/区分大小写 APFS 的 Report.pdf 与
    // report.pdf 是两个文件, 统一小写会让无关文件互相锁死。
    #[cfg(windows)]
    if let Some(s) = path.to_str() {
        return PathBuf::from(s.to_lowercase());
    }
    path.to_owned()
}

/// 在途计数减一(上传成功/失败/中止均调用; 归零即移除 key)
pub(crate) fn drop_active(key: &Path) {
    let mut m = active_uploads().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = m.get_mut(key) {
        *c = c.saturating_sub(1);
        if *c == 0 {
            m.remove(key);
        }
    }
}

/// Serialize registration, publication and deletion, not the streaming copy.
/// 保留给"上传会话注册"与"停服期恢复清理"(它们触碰全局注册表, 需与一切互斥)。
pub(crate) fn file_op_lock() -> &'static tokio::sync::Mutex<()> {
    static L: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    L.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// 按目标父目录分片的文件锁(2026-12-04 审查 P2-2): 发布/删除只与"同一目录"的
/// 操作互斥 —— 不同子目录的大文件转正不再全局排队。同一文件的 probe→publish
/// 与 delete→publish 顺序不变(同目录必入同一分片); 跨目录无共享状态,
/// 不覆盖语义仍由 hardlink/rename_exclusive 的原子性兜底。
pub(crate) const FILE_DIR_SHARDS: usize = 16;
pub(crate) fn file_dir_lock(dir: &std::path::Path) -> &'static tokio::sync::Mutex<()> {
    use std::hash::Hasher;
    static SHARDS: OnceLock<[tokio::sync::Mutex<()>; FILE_DIR_SHARDS]> = OnceLock::new();
    let shards = SHARDS.get_or_init(|| std::array::from_fn(|_| tokio::sync::Mutex::new(())));
    // DefaultHasher::new() 固定 key: 同一目录每次调用必须命中同一分片
    let mut h = std::collections::hash_map::DefaultHasher::new();
    h.write(dir.to_string_lossy().as_bytes());
    let idx = (h.finish() as usize) % FILE_DIR_SHARDS;
    &shards[idx]
}

/// 上传会话令牌(16 位十六进制): 写入完整性标记首行, 用于区分"本会话的标记/成品"
/// 与"同名新上传或用户自己的 .ccup 文件" —— abort 只清理仍属于本会话的产物。
pub(crate) const UPLOAD_TOKEN_PREFIX: &str = "ccflash-v1:";

pub(crate) fn fill_random(bytes: &mut [u8]) {
    if getrandom::getrandom(bytes).is_ok() {
        return;
    }
    // CSPRNG 不可用时不让 panic=abort 杀掉整个服务: 用时间/进程/原子序号
    // 经 splitmix64 扩散出可用的临时随机数, 仍保证 PIN/票据不可预测性远高于固定值。
    static FALLBACK_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut x = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
        ^ (std::process::id() as u64)
        ^ FALLBACK_SEQ.fetch_add(1, Ordering::Relaxed);
    for chunk in bytes.chunks_mut(8) {
        x = x.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = x;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^= z >> 31;
        for (i, b) in chunk.iter_mut().enumerate() {
            *b = (z >> (i * 8)) as u8;
        }
    }
}

/// 标记首行是否为系统生成的会话令牌(前缀 + 16 位小写十六进制)
pub(crate) fn is_upload_token(s: &str) -> bool {
    s.strip_prefix(UPLOAD_TOKEN_PREFIX)
        .map(|t| {
            t.len() == 16
                && t.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
        .unwrap_or(false)
}

/// Only accept a complete legacy record, never a recognizable prefix of user data.
pub(crate) fn read_ccup_prefix(path: &Path, max: usize) -> Option<String> {
    use std::io::Read;
    let md = std::fs::symlink_metadata(path).ok()?;
    if !md.is_file() || md.len() > max as u64 {
        return None;
    }
    let f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(max as u64 + 1).read_to_end(&mut buf).ok()?;
    if buf.len() > max {
        return None;
    }
    let s = String::from_utf8(buf).ok()?;
    let mut lines = s.lines();
    let first = lines.next()?;
    let (token, legacy) = ccup_marker_token(&s);
    if first != token || !(legacy || is_upload_token(token)) {
        return None;
    }
    if let Some(size) = lines.next() {
        if size.parse::<u64>().is_err() || !size.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    if lines.next().is_some() {
        return None;
    }
    Some(s)
}

/// 首行是否为系统标记(含 v1.2.1 及更早的裸 16 位 hex 形态)。
pub(crate) fn ccup_marker_token(s: &str) -> (&str, bool) {
    let t = s.lines().next().unwrap_or("").trim();
    let legacy = t.len() == 16
        && t.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
    (t, legacy)
}

pub(crate) fn is_system_ccup(path: &Path) -> bool {
    read_ccup_prefix(path, 128).is_some()
}

/// 成品是否仍处于"上传中": 对应 .{名}.ccup 标记是系统标记且不是完成的 "ok"。
/// "ok" 是成功落盘但标记删除失败的状态, 成品必须可列出/可下载。
pub(crate) fn marker_is_incomplete(file: &Path) -> bool {
    let Some(dir) = file.parent() else {
        return false;
    };
    let Some(base) = file.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let marker = dir.join(format!(".{base}.ccup"));
    is_system_ccup(&marker)
}

pub(crate) struct UploadStage {
    pub(crate) path: PathBuf,
    key: PathBuf,
    moved: bool,
}

impl UploadStage {
    pub(crate) fn create(path: PathBuf) -> std::io::Result<(Self, std::fs::File)> {
        let _op = file_op_lock().blocking_lock();
        let file = std::fs::File::create_new(&path)?;
        let key = active_key(&path);
        *active_uploads()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(key.clone())
            .or_default() += 1;
        Ok((
            Self {
                path,
                key,
                moved: false,
            },
            file,
        ))
    }

    pub(crate) fn publish(&mut self, dest: &Path) -> std::io::Result<()> {
        self.publish_with(dest, |from, to| std::fs::hard_link(from, to))
    }

    pub(crate) fn publish_with(
        &mut self,
        dest: &Path,
        link: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        require_free_marker(dest)?;
        match link(&self.path, dest) {
            Ok(()) => {
                self.moved = std::fs::remove_file(&self.path).is_ok();
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
            Err(_) => {
                // FAT and some network shares cannot link. Never copy to a visible
                // destination or fall back to a replacing rename.
                rename_exclusive(&self.path, dest)?;
                self.moved = true;
                Ok(())
            }
        }
    }
}

impl Drop for UploadStage {
    fn drop(&mut self) {
        if self.moved {
            drop_active(&self.key);
            return;
        }
        let path = self.path.clone();
        let key = self.key.clone();
        let clean = move || {
            match std::fs::remove_file(&path) {
                Ok(()) => {
                    if let Some(parent) = path.parent() {
                        prune_empty_parents(parent);
                    }
                }
                Err(e) => push_log_warn(format!("临时文件清理失败 {}（{e}）", path.display())),
            }
            drop_active(&key);
        };
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn_blocking(clean);
        } else {
            clean();
        }
    }
}

/// 删除/中止后自底向上剪掉空目录(至共享根, 最多 8 层): 列表不展示空目录,
/// 不剪会永久残留且应用内无法清理(B2-7)。只删空目录, 有内容即停, 不碰用户数据。
pub(crate) fn prune_empty_parents(start: &std::path::Path) {
    // canonical 化后再做边界比较: share 含符号链接组件时, 删除侧传入的 canonical
    // victim 父目录 starts_with(非 canonical share) 恒 false, 剪枝整体失效(终审 P3)
    let share_raw = share_dir();
    let share = std::fs::canonicalize(&share_raw).unwrap_or(share_raw);
    let mut cur = start.to_path_buf();
    for _ in 0..8 {
        if cur == share || !cur.starts_with(&share) {
            break;
        }
        if std::fs::remove_dir(&cur).is_err() {
            break;
        }
        match cur.parent() {
            Some(p) => cur = p.to_path_buf(),
            None => break,
        }
    }
}

/// 上传早退时剪掉本次新建的空目录(只删空目录, 不碰用户数据)
pub(crate) async fn prune_empty_dir_async(dir: std::path::PathBuf) {
    let _ = tokio::task::spawn_blocking(move || prune_empty_parents(&dir)).await;
}

/// 一次性分享票据：授权“某个相对路径的单次下载”，永不授予上传/删除/API 能力。
/// 承载式(bearer)语义: 凭 ticket 字符串本身 + 文件名绑定 + TTL 生效, 不校验来源 IP ——
/// 创建方是桌面壳(127.0.0.1)、接收方必然是局域网另一台设备, 校验 owner 会让分享永远失败。
pub(crate) struct ShareTicket {
    pub(crate) name: String,
    /// 签发来源(仅用于每来源配额; 票据本身仍是 bearer, 不校验来源 IP)
    issuer: std::net::IpAddr,
    /// 签发时的票据表代际: clear_share_tickets 时自增; put_ticket 回插时比对,
    /// 代际不同即说明期间已轮换/关闭令牌或切换目录, 票据已作废不得复活(审查 S5)
    generation: u64,
    /// 用单调时钟: 系统时间回拨不会把 10 分钟有效期的分享链接无限延长
    expires_at: std::time::Instant,
    /// 签发时的文件指纹: 文件被删除/同名重传后票据立即失效, 不能下载替换后的内容
    size: u64,
    etag: String,
}

pub(crate) fn ticket_file_matches(share: &Path, name: &str, size: u64, etag: &str) -> bool {
    safe_join_existing(share, name)
        .and_then(|p| p.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len() == size && file_etag(&m) == etag)
        .unwrap_or(false)
}

/// 票据文件指纹校验的 blocking 版本: middleware/下载链路不得直接做磁盘 IO
pub(crate) async fn ticket_file_matches_async(
    share: &Path,
    name: &str,
    size: u64,
    etag: &str,
) -> bool {
    let share = share.to_path_buf();
    let name = name.to_string();
    let etag = etag.to_string();
    tokio::task::spawn_blocking(move || ticket_file_matches(&share, &name, size, &etag))
        .await
        .unwrap_or(false)
}

pub(crate) fn share_tickets() -> &'static Mutex<HashMap<String, ShareTicket>> {
    static TICKETS: OnceLock<Mutex<HashMap<String, ShareTicket>>> = OnceLock::new();
    TICKETS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 缩略图/预览用的短时媒体会话: 不绑定具体文件, 但绑定来源 IP + 10 分钟 TTL,
/// 可重复用于 HEAD/GET/Range。避免给每个 <img> 都开一次性票据导致开票限流,
/// 同时长期 PIN 不进媒体 URL; 泄漏到另一台设备也因 IP 不匹配而不可用。
pub(crate) struct MediaSession {
    pub(crate) peer: std::net::IpAddr,
    pub(crate) expires_at: std::time::Instant,
}
pub(crate) const MEDIA_SESSION_TTL_SECS: u64 = 10 * 60;
pub(crate) fn media_sessions() -> &'static Mutex<HashMap<String, MediaSession>> {
    static M: OnceLock<Mutex<HashMap<String, MediaSession>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}
pub(crate) fn media_session_allows(token: &str, peer: std::net::IpAddr) -> bool {
    if token.is_empty() {
        return false;
    }
    let now = std::time::Instant::now();
    let mut m = media_sessions().lock().unwrap_or_else(|e| e.into_inner());
    m.retain(|_, s| s.expires_at > now);
    m.get(token).map(|s| s.peer == peer).unwrap_or(false)
}

pub(crate) const SHARE_TICKET_TTL_SECS: u64 = 10 * 60;

pub(crate) fn random_token() -> String {
    // 12 位十六进制(48bit): 6 位(24bit)在 10 分钟 TTL 内可被局域网/多 IPv6 源猜测,
    // 且 2048 张票据时生日碰撞约 12%。48bit 下暴力猜中与碰撞都不现实; 票据仍是
    // 承载式、绑定单文件、下载即焚。
    let mut bytes = [0u8; 6];
    fill_random(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn prune_tickets_locked(tickets: &mut HashMap<String, ShareTicket>) {
    let now = std::time::Instant::now();
    tickets.retain(|_, ticket| ticket.expires_at > now);
}

#[derive(serde::Deserialize)]
pub(crate) struct ShareTicketRequest {
    name: String,
}

pub(crate) async fn share_ticket(
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
    Json(req): Json<ShareTicketRequest>,
) -> Response {
    let peer = normalize_peer(addr.ip());
    if !ticket_issue_allow(peer) {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "分享链接生成过于频繁，请稍后再试",
        );
    }
    let Some(name) = safe_rel_path(&req.name, false) else {
        return err(StatusCode::BAD_REQUEST, "非法的文件名");
    };
    let share = share_dir();
    let Some((size, etag)) = file_fingerprint_async(&share, &name).await else {
        return err(StatusCode::NOT_FOUND, "文件不存在");
    };
    let ticket = {
        let mut tickets = share_tickets().lock().unwrap_or_else(|e| e.into_inner());
        prune_tickets_locked(&mut tickets);
        // 每来源配额: 单台设备不能凭持续开票占满全局表(合法用户被 503)。
        // 共享同一出口 IP 的多台设备共享 256 张, 正常使用(每页 10 张/10 分钟)足够。
        let same_issuer = tickets.values().filter(|t| t.issuer == peer).count();
        if same_issuer >= 256 {
            return err(
                StatusCode::TOO_MANY_REQUESTS,
                "该设备分享链接生成过多，请稍后再试",
            );
        }
        // 全局满额时优先回收最早过期的票, 而不是让合法分享直接 503;
        // 已发出的票仍有 10 分钟窗口, 攻击者也无法永久占满。
        if tickets.len() >= 2048 {
            if let Some(k) = tickets
                .iter()
                .min_by_key(|(_, t)| t.expires_at)
                .map(|(k, _)| k.clone())
            {
                tickets.remove(&k);
            }
        }
        // 即使碰撞概率极低也不覆盖已有票据(否则旧分享链接会静默失效)
        let generated = loop {
            let t = random_token();
            if !tickets.contains_key(&t) {
                break t;
            }
        };
        tickets.insert(
            generated.clone(),
            ShareTicket {
                name: name.clone(),
                issuer: peer,
                generation: ticket_generation().load(Ordering::SeqCst),
                expires_at: std::time::Instant::now()
                    + std::time::Duration::from_secs(SHARE_TICKET_TTL_SECS),
                size,
                etag,
            },
        );
        generated
    };
    push_log(format!("生成分享链接 {name} ← {peer}"));
    Json(serde_json::json!({ "ticket": ticket, "ttl": SHARE_TICKET_TTL_SECS })).into_response()
}

/// 创建一个 10 分钟、绑定来源 IP 的媒体会话令牌。前端每个页面只取一次,
/// 缩略图/图片/视频/PDF 预览共用, 不再逐文件开一次性票据。
pub(crate) async fn media_session(
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
) -> Response {
    let peer = normalize_peer(addr.ip());
    if !media_issue_allow(peer) {
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "媒体会话创建过于频繁，请稍后再试",
        );
    }
    let token = {
        let mut m = media_sessions().lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        m.retain(|_, s| s.expires_at > now);
        // 每来源最多 16 个会话: 单台设备不能刷满全局表让其他人预览 503。
        if m.values().filter(|s| s.peer == peer).count() >= 16 {
            return err(
                StatusCode::TOO_MANY_REQUESTS,
                "该设备媒体会话过多，请稍后再试",
            );
        }
        // 全局满额回收最早过期的会话(预览可按需重新取令牌), 不硬拒绝合法用户
        if m.len() >= 2048 {
            if let Some(k) = m
                .iter()
                .min_by_key(|(_, s)| s.expires_at)
                .map(|(k, _)| k.clone())
            {
                m.remove(&k);
            }
        }
        let token = loop {
            let t = random_token();
            if !m.contains_key(&t) {
                break t;
            }
        };
        m.insert(
            token.clone(),
            MediaSession {
                peer,
                expires_at: now + std::time::Duration::from_secs(MEDIA_SESSION_TTL_SECS),
            },
        );
        token
    };
    Json(serde_json::json!({ "token": token, "ttl": MEDIA_SESSION_TTL_SECS })).into_response()
}

/// 校验票据但不移除(peek): 有效返回票据 id。
/// raw_path 是线上原始(百分号编码)形态: 逐段解码后再走安全校验 ——
/// 票据创建时存的是解码后的文件名, 不解码则中文名票据永远匹配不上;
/// 先解码后校验也保证 %2E%2E 等穿越形态仍被 safe_rel_path 拦下。
pub(crate) async fn valid_ticket(query: &str, raw_path: &str) -> Option<String> {
    let ticket = query_ticket_value(query)?;
    let name = ticket_path_name(raw_path)?;
    // 先在锁内取票据身份, 文件指纹校验放在锁外(可能触发磁盘 IO)
    let (size, etag) = {
        let mut tickets = share_tickets().lock().unwrap_or_else(|e| e.into_inner());
        prune_tickets_locked(&mut tickets); // 过期票在此被移除
        let t = tickets.get(&ticket)?;
        if t.name != name {
            return None;
        }
        (t.size, t.etag.clone())
    };
    if ticket_file_matches_async(&share_dir(), &name, size, &etag).await {
        Some(ticket)
    } else {
        None
    }
}

/// 原子取出票据: 校验与移除在同一把锁内完成。
/// 旧实现"peek 校验 → handler await → 事后移除"存在 TOCTOU, 并发请求都能通过校验并各下载一次。
pub(crate) async fn take_ticket(query: &str, raw_path: &str) -> Option<(String, ShareTicket)> {
    let ticket = query_ticket_value(query)?;
    let name = ticket_path_name(raw_path)?;
    let (size, etag) = {
        let mut tickets = share_tickets().lock().unwrap_or_else(|e| e.into_inner());
        prune_tickets_locked(&mut tickets);
        let t = tickets.get(&ticket)?;
        if t.name != name {
            return None;
        }
        (t.size, t.etag.clone())
    };
    // 文件已被删除或同名重传(内容变了) → 票据失效, 不再授权下载
    if !ticket_file_matches_async(&share_dir(), &name, size, &etag).await {
        return None;
    }
    share_tickets()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&ticket)
        .map(|t| (ticket, t))
}

/// 下载失败时把已取出的票据放回(4xx/5xx/连接中断不烧票), 保持"成功下载才消费"的语义。
pub(crate) fn put_ticket(id: String, ticket: ShareTicket) {
    // generation 检查必须在 share_tickets 锁内: 旧实现先在锁外读代际, clear 可在
    // 检查与 insert 之间自增并清表, 旧票又被插回(2026-12-03 深查 P2)。
    let mut tickets = share_tickets().lock().unwrap_or_else(|e| e.into_inner());
    if ticket.generation != ticket_generation().load(Ordering::SeqCst) {
        return;
    }
    prune_tickets_locked(&mut tickets);
    if tickets.len() < 2048 {
        tickets.insert(id, ticket);
    }
}

/// 从查询串提取并解码 ticket 参数(供已消费票据的 Range 复用校验)。
pub(crate) fn query_ticket_value(query: &str) -> Option<String> {
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix("ticket="))
        .and_then(|v| percent_decode_str(v).decode_utf8().ok())
        .map(|s| s.into_owned())
}

/// 把 `/api/download` 之后的原始路径解码成安全相对路径。
pub(crate) fn ticket_path_name(raw_path: &str) -> Option<String> {
    let decoded = percent_decode_str(raw_path).decode_utf8().ok()?;
    safe_rel_path(decoded.trim_start_matches('/'), false)
}

/// 一次性票据被首个 GET 消费后, 同一客户端对同一文件在 TTL 内的 Range
/// 续传/分段预览仍可用(Safari 媒体元素/PDF 查看器会发多段 Range)。
/// 无 Range 的第二次整包下载依然 401, 保持"完整下载一次"的语义。
pub(crate) struct RecentTicket {
    pub(crate) name: String,
    size: u64,
    etag: String,
    peer: std::net::IpAddr,
    used_at: std::time::Instant,
    /// 不能超过原始一次性票据的过期时间；否则“下载一次”可被续到签发后 20 分钟。
    expires_at: std::time::Instant,
    /// 已消费票据允许复用的剩余字节预算: 防止用 4MB 分段反复拼出整文件
    reuse_left: u64,
    /// 签发代际: clear 后不得再放行/插回旧票。
    generation: u64,
}

pub(crate) const RECENT_TICKET_TTL_SECS: u64 = 10 * 60;

pub(crate) fn recent_tickets() -> &'static Mutex<HashMap<String, RecentTicket>> {
    static RECENT: OnceLock<Mutex<HashMap<String, RecentTicket>>> = OnceLock::new();
    RECENT.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn remember_ticket(id: &str, t: &ShareTicket, peer: std::net::IpAddr) {
    let now = std::time::Instant::now();
    let mut m = recent_tickets().lock().unwrap_or_else(|e| e.into_inner());
    if t.generation != ticket_generation().load(Ordering::SeqCst) {
        return;
    }
    m.retain(|_, r| {
        now < r.expires_at && now.duration_since(r.used_at).as_secs() < RECENT_TICKET_TTL_SECS
    });
    if m.len() >= 2048 {
        // 满额回收"最早过期"的记录(与 share_ticket 同策略): HashMap 任意序驱逐
        // 会让某个仍在续传的会话提前失效, 而真正快过期的记录反而留下。
        if let Some(k) = m
            .iter()
            .min_by_key(|(_, r)| r.expires_at)
            .map(|(k, _)| k.clone())
        {
            m.remove(&k);
        }
    }
    m.insert(
        id.to_string(),
        RecentTicket {
            name: t.name.clone(),
            size: t.size,
            etag: t.etag.clone(),
            peer,
            used_at: now,
            expires_at: t.expires_at,
            // 允许"中断后续传"：预算按文件完整大小计，但禁止从 0 重放整包。
            // 浏览器断点续传(Range: bytes=N-)在 PIN 开启时也能继续下载，
            // 不再因 4MB 预算直接 401。
            reuse_left: t.size,
            generation: t.generation,
        },
    );
}

/// 已消费票据的 Range 复用校验: 同票据 + 同来源 IP + 同文件 + 文件内容未变,
/// 且请求区间不超过票据剩余复用预算(防分段拼回整包)。
pub(crate) struct RangeReservation {
    id: String,
    generation: u64,
    used_at: std::time::Instant,
    pub(crate) etag: String,
    pub(crate) wanted: u64,
    unsent: Mutex<Option<u64>>,
}

#[cfg(test)]
#[test]
fn ticket_range_refunds_only_unemitted_bytes() {
    let id = "test-range-refund";
    let now = std::time::Instant::now();
    let generation = ticket_generation().load(Ordering::SeqCst);
    let ticket = ShareTicket {
        name: "test.txt".into(),
        issuer: std::net::IpAddr::V4(Ipv4Addr::LOCALHOST),
        generation,
        expires_at: now + Duration::from_secs(60),
        size: 10,
        etag: "test".into(),
    };
    remember_ticket(id, &ticket, ticket.issuer);
    let reserve = |wanted| {
        let mut tickets = recent_tickets().lock().unwrap();
        let entry = tickets.get_mut(id).unwrap();
        entry.reuse_left -= wanted;
        RangeReservation {
            id: id.into(),
            generation,
            used_at: entry.used_at,
            etag: entry.etag.clone(),
            wanted,
            unsent: Mutex::new(Some(wanted)),
        }
    };
    let balance = || recent_tickets().lock().unwrap()[id].reuse_left;
    drop(reserve(6)); // Handler rejected before streaming.
    assert_eq!(balance(), 10);
    let interrupted = reserve(6);
    assert!(interrupted.charge(2));
    interrupted.settle();
    assert!(!interrupted.charge(1)); // A closed stream must not emit refunded bytes.
    drop(interrupted);
    assert_eq!(balance(), 8);
    let complete = reserve(5);
    assert!(complete.charge(5));
    drop(complete);
    assert_eq!(balance(), 3);
    let invalidated = reserve(2);
    recent_tickets().lock().unwrap().remove(id);
    drop(invalidated);
    assert!(!recent_tickets().lock().unwrap().contains_key(id));
}

impl RangeReservation {
    // Bytes yielded to HTTP are charged even if the socket drops before delivery.
    pub(crate) fn charge(&self, n: u64) -> bool {
        let mut state = self.unsent.lock().unwrap_or_else(|e| e.into_inner());
        let Some(left) = state.as_mut() else {
            return false;
        };
        let Some(next) = left.checked_sub(n) else {
            return false;
        };
        *left = next;
        true
    }

    pub(crate) fn settle(&self) {
        let unsent = self.unsent.lock().unwrap_or_else(|e| e.into_inner()).take();
        let Some(left) = unsent.filter(|n| *n > 0) else {
            return;
        };
        let mut m = recent_tickets().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = m.get_mut(&self.id).filter(|r| self.matches(r)) {
            r.reuse_left = r.reuse_left.saturating_add(left).min(r.size);
        }
    }

    fn matches(&self, r: &RecentTicket) -> bool {
        let now = std::time::Instant::now();
        self.generation == r.generation
            && self.generation == ticket_generation().load(Ordering::SeqCst)
            && self.used_at == r.used_at
            && now < r.expires_at
            && now.duration_since(r.used_at).as_secs() < RECENT_TICKET_TTL_SECS
    }
}

impl Drop for RangeReservation {
    fn drop(&mut self) {
        self.settle();
    }
}

pub(crate) async fn reserve_recent_range(
    id: &str,
    name: &str,
    peer: std::net::IpAddr,
    range: Option<&str>,
) -> Option<std::sync::Arc<RangeReservation>> {
    let now = std::time::Instant::now();
    // 锁守卫不能跨 await: 先取出指纹再释放锁, 否则中间件 future 不是 Send
    let (size, reservation) = {
        let mut m = recent_tickets().lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, r| {
            now < r.expires_at && now.duration_since(r.used_at).as_secs() < RECENT_TICKET_TTL_SECS
        });
        let r = m.get(id)?;
        if r.generation != ticket_generation().load(Ordering::SeqCst) {
            return None;
        }
        if r.peer != peer || r.name != name || now >= r.expires_at {
            return None;
        }
        let wanted = range_ticket_len(range, r.size)?;
        if wanted > r.reuse_left {
            return None;
        }
        (
            r.size,
            RangeReservation {
                id: id.to_owned(),
                generation: r.generation,
                used_at: r.used_at,
                etag: r.etag.clone(),
                wanted,
                unsent: Mutex::new(None),
            },
        )
    };
    if !ticket_file_matches_async(&share_dir(), name, size, &reservation.etag).await {
        return None;
    }
    // 指纹校验后重新取锁扣减, 并发复用也不能超预算
    let mut m = recent_tickets().lock().unwrap_or_else(|e| e.into_inner());
    let r = m.get_mut(id)?;
    if !reservation.matches(r) || reservation.wanted > r.reuse_left {
        return None;
    }
    r.reuse_left -= reservation.wanted;
    *reservation.unsent.lock().unwrap_or_else(|e| e.into_inner()) = Some(reservation.wanted);
    Some(std::sync::Arc::new(reservation))
}

/// 已消费票据的 Range 复用预算: 允许从非 0 位置续传/分段读取(Safari 媒体、
/// 浏览器断点续传)。从 0 开始的重放和覆盖整包的后缀仍拒绝，把"一次性"
/// 收紧为"一次完整读取(可因网络中断分多段)"，而不是 4MB 硬顶。
pub(crate) fn range_ticket_len(range: Option<&str>, size: u64) -> Option<u64> {
    let raw = range.and_then(|v| v.strip_prefix("bytes="))?;
    let (a, b) = raw.trim().split_once('-')?;
    if a.trim().is_empty() {
        // 后缀区间 bytes=-N: 拒绝覆盖整包
        let Ok(n) = b.trim().parse::<u64>() else {
            return None;
        };
        return (n > 0 && n < size).then_some(n);
    }
    let s = a.trim().parse::<u64>().ok()?;
    // 从 0 开始的复用等价重放整包, 拒绝(续传请求的起点必然 > 0)
    if s == 0 || s >= size {
        return None;
    }
    let e = b.trim();
    if e.is_empty() {
        // bytes=N-: 开放式续传到文件末尾
        return Some(size - s);
    }
    let e = e.parse::<u64>().ok()?;
    if e < s {
        return None;
    }
    // 与主下载路径一致: 超界 end 按文件末尾 clamp(PDF.js 常发 bytes=0-65535 这类
    // 超界范围), 旧实现直接 401 让票据续传在预览器里失败(审查 P3)
    Some(e.min(size - 1) - s + 1)
}

/// 当前所有票据(轮换/关闭访问码时统一作废, 兑现日志里"旧分享链接随之失效"的承诺)
/// 票据表代际: 每次 clear_share_tickets 自增, 用于拒绝"失败回插"复活已作废票据
pub(crate) fn ticket_generation() -> &'static std::sync::atomic::AtomicU64 {
    static G: OnceLock<std::sync::atomic::AtomicU64> = OnceLock::new();
    G.get_or_init(|| std::sync::atomic::AtomicU64::new(0))
}

pub(crate) fn clear_share_tickets() {
    ticket_generation().fetch_add(1, Ordering::SeqCst);
    share_tickets()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    recent_tickets()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    media_sessions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// 无效票据猜码限流(按来源 IP): 24bit 空间虽小, 但不限流时局域网可全速穷举。
/// 返回 true = 允许本次尝试; 连续失败达到阈值后暂停受理。
pub(crate) fn ticket_fails() -> &'static Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>>
{
    static FAILS: OnceLock<Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>>> =
        OnceLock::new();
    FAILS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn ticket_admit(peer: std::net::IpAddr) -> bool {
    let now = std::time::Instant::now();
    let mut m = ticket_fails().lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > 2048 {
        m.retain(|_, (_, t)| now.duration_since(*t).as_secs() < TICKET_FAIL_WINDOW_SECS);
    }
    let e = m.entry(rate_key(peer)).or_insert((0, now));
    if now.duration_since(e.1).as_secs() >= TICKET_FAIL_WINDOW_SECS {
        *e = (0, now); // 窗口过期: 重新计数
    }
    if e.0 >= TICKET_FAIL_FREE {
        return false;
    }
    e.0 = e.0.saturating_add(1);
    e.1 = now;
    true
}

/// 开票限流: 每 IP 每分钟最多 60 张。前端只在打开面板/翻页/排序时按 5s 节流预取,
/// 上传期间暂停, 正常用户远低于阈值;
/// 防止单个 LAN 客户端(或本机页面)灌满 2048 张票据表, 让合法分享返回 503。
pub(crate) const TICKET_ISSUE_PER_MIN: u32 = 60;

pub(crate) fn ticket_issue_rate(
) -> &'static Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>> {
    static RATE: OnceLock<Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>>> =
        OnceLock::new();
    RATE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 媒体会话独立限流桶: 曾与分享票据共用 60/min, 悬停预取会把缩略图挤成 429(X2-6)
pub(crate) fn media_issue_rate(
) -> &'static Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>> {
    static M: OnceLock<Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>>> =
        OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn media_issue_allow(peer: std::net::IpAddr) -> bool {
    let now = std::time::Instant::now();
    let mut m = media_issue_rate().lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > LOG_RATE_CAP {
        m.retain(|_, (_, t)| now.duration_since(*t).as_secs() < 60);
    }
    let e = m.entry(rate_key(peer)).or_insert((0, now));
    if now.duration_since(e.1).as_secs() >= 60 {
        *e = (0, now);
    }
    if e.0 >= TICKET_ISSUE_PER_MIN {
        return false;
    }
    e.0 = e.0.saturating_add(1);
    true
}

pub(crate) fn ticket_issue_allow(peer: std::net::IpAddr) -> bool {
    let now = std::time::Instant::now();
    let mut m = ticket_issue_rate()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if m.len() > LOG_RATE_CAP {
        m.retain(|_, (_, t)| now.duration_since(*t).as_secs() < 60);
    }
    let e = m.entry(rate_key(peer)).or_insert((0, now));
    // 固定窗口(见 discovery_probe_allow 注释): 额度按窗口起点恢复, 不再被每次成功推后
    if now.duration_since(e.1).as_secs() >= 60 {
        *e = (0, now);
    }
    if e.0 >= TICKET_ISSUE_PER_MIN {
        return false;
    }
    e.0 = e.0.saturating_add(1);
    true
}

/// 聊天发送限流: 每 IP 60 条/分钟。防止局域网洪泛反复触发「锁内序列化整段历史
/// 并同步写盘」而阻塞 tokio worker。
pub(crate) const CHAT_PER_MIN: u32 = 60;

/// 聊天读取/写入并发闸: 历史最多 200 万字符，一次 GET 会构造数 MB JSON；
/// 不限制时局域网并发拉到 GB 级，panic=abort 下直接终止进程。
/// 闸值用 config.rs 的 CHAT_*_PERMITS 专用常量, 不再跨域借用
/// BODY_GATE_GLOBAL/UPLOAD_META_PERMITS(遍1缓办收口)。
pub(crate) fn chat_read_permits() -> &'static tokio::sync::Semaphore {
    static S: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    S.get_or_init(|| tokio::sync::Semaphore::new(CHAT_READ_PERMITS))
}
pub(crate) fn chat_write_permits() -> &'static tokio::sync::Semaphore {
    static S: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    S.get_or_init(|| tokio::sync::Semaphore::new(CHAT_WRITE_PERMITS))
}

pub(crate) fn chat_rate() -> &'static Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>> {
    static RATE: OnceLock<Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>>> =
        OnceLock::new();
    RATE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn chat_admit(peer: std::net::IpAddr) -> bool {
    let now = std::time::Instant::now();
    let mut m = chat_rate().lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > LOG_RATE_CAP {
        m.retain(|_, (_, t)| now.duration_since(*t).as_secs() < 60);
    }
    let e = m.entry(rate_key(peer)).or_insert((0, now));
    // 固定窗口(见 discovery_probe_allow 注释): 60 条/分钟是持续速率, 不是
    // "发满 60 条后静默禁言 60s" —— 后者在群聊里会误伤正常用户
    if now.duration_since(e.1).as_secs() >= 60 {
        *e = (0, now);
    }
    if e.0 >= CHAT_PER_MIN {
        return false;
    }
    e.0 = e.0.saturating_add(1);
    true
}

/// OCR 云端识别限流: 每次调用消耗百度免费月额度, 与聊天"额度够用"不同 ——
/// 10 次/分钟/IP + map 容量上限, 防单设备把全端共享的月配额几分钟烧光(审查 P2)。
pub(crate) const OCR_PER_MIN: u32 = 10;
pub(crate) fn ocr_rate() -> &'static Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>> {
    static RATE: OnceLock<Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>>> =
        OnceLock::new();
    RATE.get_or_init(|| Mutex::new(HashMap::new()))
}
pub(crate) fn ocr_admit(peer: std::net::IpAddr) -> bool {
    let now = std::time::Instant::now();
    let mut m = ocr_rate().lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > LOG_RATE_CAP {
        m.retain(|_, (_, t)| now.duration_since(*t).as_secs() < 60);
    }
    let e = m.entry(rate_key(peer)).or_insert((0, now));
    if now.duration_since(e.1).as_secs() >= 60 {
        *e = (0, now);
    }
    if e.0 >= OCR_PER_MIN {
        return false;
    }
    e.0 = e.0.saturating_add(1);
    true
}

/// 删除消息限流: 每次删除都会重写整段历史, 不限制时单来源可用 DELETE 洪水
/// 持续占用磁盘 IO(移动端还有闪存磨损)。60 次/分钟对正常用户足够。
pub(crate) const CHAT_DEL_PER_MIN: u32 = 60;
pub(crate) fn chat_del_rate() -> &'static Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>>
{
    static RATE: OnceLock<Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>>> =
        OnceLock::new();
    RATE.get_or_init(|| Mutex::new(HashMap::new()))
}
pub(crate) fn chat_del_admit(peer: std::net::IpAddr) -> bool {
    let now = std::time::Instant::now();
    let mut m = chat_del_rate().lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > LOG_RATE_CAP {
        m.retain(|_, (_, t)| now.duration_since(*t).as_secs() < 60);
    }
    let e = m.entry(rate_key(peer)).or_insert((0, now));
    if now.duration_since(e.1).as_secs() >= 60 {
        *e = (0, now);
    }
    if e.0 >= CHAT_DEL_PER_MIN {
        return false;
    }
    e.0 = e.0.saturating_add(1);
    true
}

/// 共享剪贴板写入限流: 内容可达 2 万字且每次附磁盘落盘, 不限制时可被高频 POST
/// 拖慢磁盘/占满 worker。桌面/手机自动同步约 40 次/分钟, 240 次/分钟留足余量。
pub(crate) const CLIP_PER_MIN: u32 = 240;
pub(crate) fn clip_rate() -> &'static Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>> {
    static RATE: OnceLock<Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>>> =
        OnceLock::new();
    RATE.get_or_init(|| Mutex::new(HashMap::new()))
}
pub(crate) fn clip_admit(peer: std::net::IpAddr) -> bool {
    let now = std::time::Instant::now();
    let mut m = clip_rate().lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > LOG_RATE_CAP {
        m.retain(|_, (_, t)| now.duration_since(*t).as_secs() < 60);
    }
    let e = m.entry(rate_key(peer)).or_insert((0, now));
    if now.duration_since(e.1).as_secs() >= 60 {
        *e = (0, now);
    }
    if e.0 >= CLIP_PER_MIN {
        return false;
    }
    e.0 = e.0.saturating_add(1);
    true
}

/// 写敏感文件(PIN / 聊天历史): Unix 下权限 0600, 避免同机其他用户读取。
pub(crate) fn write_secret(path: &Path, data: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(data)?;
        // 落盘后再交给 rename: 掉电时避免"文件名已替换、内容仍在页缓存"变空文件
        // (聊天历史/PIN/偏好都走这里, 一次延迟换来崩溃后可读)
        f.sync_all()
    }
    #[cfg(not(unix))]
    {
        use std::io::Write;
        // 与 unix 分支一致: 先写盘再 sync, 掉电时不产生半截 PIN/聊天历史
        // (write_secret_atomic 随后 rename, 页缓存未落就 rename 会让新文件名指向空内容)
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        f.write_all(data)?;
        f.sync_all()
    }
}

/// 轻量 MIME 映射: 替代 mime_guess 的完整类型表(体积收益明显)。
/// 覆盖前端静态资源、下载预览白名单与常见文档/压缩包; 未知类型回退 octet-stream,
/// 下载行为不受影响(浏览器仍按 Content-Disposition 保存)。
pub(crate) fn mime_for_path(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "xml" => "application/xml",
        "txt" | "md" | "log" | "csv" => "text/plain; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "pdf" => "application/pdf",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "zip" => "application/zip",
        "rar" => "application/vnd.rar",
        "7z" => "application/x-7z-compressed",
        "tar" => "application/x-tar",
        "gz" => "application/gzip",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "apk" => "application/vnd.android.package-archive",
        "dmg" => "application/x-apple-diskimage",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        _ => "application/octet-stream",
    }
}

pub(crate) fn safe_join_existing(share: &Path, name: &str) -> Option<PathBuf> {
    resolve_existing(share, name).map(|(path, _)| path)
}

pub(crate) fn resolve_existing(share: &Path, name: &str) -> Option<(PathBuf, String)> {
    let p = share.join(name);
    let canon = p.canonicalize().ok()?;
    let base = share.canonicalize().ok()?;
    let resolved = relative_api_name(&base, &canon)?;
    Some((canon, resolved))
}

/// 从 canonical 路径反推共享目录内的真实相对名(统一 `/`)。
/// Windows 的尾随点/空格、8.3 短名、ADS 等别名经 canonicalize 后会落回真实文件；
/// 删除/标记/在途计数必须用真实名，否则按别名算出的 key 与 marker 查不到目标。
pub(crate) fn relative_api_name(base: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(base).ok()?;
    let name = safe_rel_path(rel.to_str()?, false)?;
    (Path::new(&name) == rel).then_some(name)
}

/// async handler 禁止直接 canonicalize/metadata/查盘: 慢盘/NFS 会阻塞 tokio worker
/// 在阻塞线程里做 resolve_existing, 并保留 canonical 后的真实相对名:
/// 下载的 MIME/inline 判定必须用它, 否则 `photo.png -> real.html` 会以
/// text/html + inline 同源执行(存储型 XSS, 2026-12-03 深查)。
pub(crate) async fn resolve_existing_async(share: &Path, name: &str) -> Option<(PathBuf, String)> {
    let share = share.to_path_buf();
    let name = name.to_string();
    tokio::task::spawn_blocking(move || resolve_existing(&share, &name))
        .await
        .ok()
        .flatten()
}

/// 文件指纹(大小 + ETag), blocking 包装: 开票/下载校验不在 worker 上做磁盘 IO
pub(crate) async fn file_fingerprint_async(share: &Path, name: &str) -> Option<(u64, String)> {
    let share = share.to_path_buf();
    let name = name.to_string();
    tokio::task::spawn_blocking(move || {
        safe_join_existing(&share, &name)
            .and_then(|p| p.metadata().ok())
            .filter(|m| m.is_file())
            .map(|m| (m.len(), file_etag(&m)))
    })
    .await
    .ok()
    .flatten()
}

pub(crate) async fn available_space_async(path: PathBuf) -> Option<u64> {
    tokio::task::spawn_blocking(move || fs2::available_space(&path).ok())
        .await
        .ok()
        .flatten()
}

/// 强 ETag: 大小 + mtime(纳秒)。同名文件被删除后重新上传会得到不同 ETag,
/// 断点续传据此判断"是否还是同一份内容", 避免把旧前缀拼到新文件上。
pub(crate) fn file_etag(meta: &std::fs::Metadata) -> String {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    // FAT/exFAT/SMB 的 mtime 只有 1-2s 粒度: 同大小文件在粒度内被替换时,
    // 仅 size+mtime 的 ETag 不变。Unix 再混入 inode; 其他平台混入创建时间。
    #[cfg(unix)]
    let extra = {
        use std::os::unix::fs::MetadataExt;
        format!("{:x}", meta.ino())
    };
    #[cfg(not(unix))]
    let extra = meta
        .created()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| format!("{:x}", d.as_nanos()))
        .unwrap_or_else(|| "0".into());
    format!("{:x}-{:x}-{}", meta.len(), mtime, extra)
}

pub(crate) fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    let body = Json(serde_json::json!({ "error": msg.into() }));
    let mut resp = (status, [(header::CACHE_CONTROL, "no-store")], body).into_response();
    // 429 自动附 Retry-After: 客户端据此避免无脑重试加剧拥塞
    if status == StatusCode::TOO_MANY_REQUESTS {
        resp.headers_mut()
            .insert(header::RETRY_AFTER, "5".parse().unwrap());
    }
    resp
}
