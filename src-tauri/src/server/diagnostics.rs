//! 诊断包/日志导出/悬浮球本地导入: 不依赖公网, 不新增压缩库
//! 从 server.rs 拆出(P0 结构手术); 经 `use super::*` 回接 server 作用域,
//! crate 内路径 `crate::server::<item>` 由 server.rs 的 `pub use` 重导出保持不变。

use super::*;
use std::sync::{atomic::AtomicU32, Arc};
use std::time::Instant;

// ---- 诊断包 / 日志导出 / 悬浮球本地导入: 不依赖公网, 不新增压缩库 ---- //

/// 固定 DOS 时间戳(2026-11-25): stored ZIP 不关心压缩, 只保证解压工具显示合理日期。
pub(crate) fn zip_dos_date() -> u16 {
    (46 << 9) | (11 << 5) | 25
}

pub(crate) fn zip_store(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    fn u16b(v: &mut Vec<u8>, x: u16) {
        v.extend_from_slice(&x.to_le_bytes());
    }
    fn u32b(v: &mut Vec<u8>, x: u32) {
        v.extend_from_slice(&x.to_le_bytes());
    }
    let mut out = Vec::new();
    let mut central = Vec::new();
    let date = zip_dos_date();
    for (name, data) in entries {
        // 当前输入有界(日志环 2000 条 / pref ≤512KB); 若将来扩大诊断内容, 超限静默截断会
        // 产出损坏 ZIP, 这里用断言把它变成显式失败(审查 P3)
        debug_assert!(data.len() <= u32::MAX as usize, "zip entry exceeds 4GB");
        debug_assert!(
            name.len() <= u16::MAX as usize,
            "zip entry name exceeds 64KB"
        );
        let name_b = name.as_bytes();
        let crc = crc32fast::hash(data);
        let size = data.len().min(u32::MAX as usize) as u32;
        let offset = out.len() as u32;
        // local file header
        u32b(&mut out, 0x04034b50);
        u16b(&mut out, 20);
        u16b(&mut out, 0x0800); // UTF-8
        u16b(&mut out, 0); // stored
        u16b(&mut out, 0); // time
        u16b(&mut out, date);
        u32b(&mut out, crc);
        u32b(&mut out, size);
        u32b(&mut out, size);
        u16b(&mut out, name_b.len() as u16);
        u16b(&mut out, 0);
        out.extend_from_slice(name_b);
        out.extend_from_slice(data);
        // central directory record
        u32b(&mut central, 0x02014b50);
        u16b(&mut central, 20);
        u16b(&mut central, 20);
        u16b(&mut central, 0x0800);
        u16b(&mut central, 0);
        u16b(&mut central, 0);
        u16b(&mut central, date);
        u32b(&mut central, crc);
        u32b(&mut central, size);
        u32b(&mut central, size);
        u16b(&mut central, name_b.len() as u16);
        u16b(&mut central, 0);
        u16b(&mut central, 0);
        u16b(&mut central, 0);
        u16b(&mut central, 0);
        u32b(&mut central, 0);
        u32b(&mut central, offset);
        central.extend_from_slice(name_b);
    }
    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    u32b(&mut out, 0x06054b50);
    u16b(&mut out, 0);
    u16b(&mut out, 0);
    u16b(&mut out, entries.len() as u16);
    u16b(&mut out, entries.len() as u16);
    u32b(&mut out, central_size);
    u32b(&mut out, central_offset);
    u16b(&mut out, 0);
    out
}

pub(crate) fn mask_ip(ip: &str) -> String {
    if ip.contains(':') {
        let parts: Vec<&str> = ip.split("::").next().unwrap_or(ip).split(':').collect();
        return format!(
            "{}::",
            parts.into_iter().take(4).collect::<Vec<_>>().join(":")
        );
    }
    let mut parts: Vec<&str> = ip.split('.').collect();
    if parts.len() == 4 {
        parts[3] = "*";
        parts.join(".")
    } else {
        "unknown".into()
    }
}

pub(crate) fn mask_ip_token(token: &str) -> String {
    // URL: 保留协议/路径, 只替换 host 中的 IP
    for scheme in ["http://", "https://"] {
        if let Some(rest) = token.strip_prefix(scheme) {
            let (hostport, tail) = rest
                .split_once('/')
                .map(|(a, b)| (a, format!("/{b}")))
                .unwrap_or((rest, String::new()));
            let (host, port) = if let Some(stripped) = hostport.strip_prefix('[') {
                if let Some(end) = stripped.find(']') {
                    // hostport[end+2..] 形如 ":1688"(含端口冒号); 去掉前置冒号,
                    // 统一由下方 format!(":{port}") 拼接 —— 否则 IPv6 地址脱敏输出双冒号畸形
                    (&stripped[..end], hostport[end + 2..].trim_start_matches(':'))
                } else {
                    (hostport, "")
                }
            } else {
                hostport.split_once(':').unwrap_or((hostport, ""))
            };
            if let Ok(ip) = host
                .trim_matches('[')
                .trim_matches(']')
                .parse::<std::net::IpAddr>()
            {
                let port = if port.is_empty() {
                    String::new()
                } else {
                    format!(":{port}")
                };
                return format!("{scheme}{}{}{tail}", mask_ip(&ip.to_string()), port);
            }
        }
    }
    let core = token.trim_matches(|c: char| {
        matches!(
            c,
            ',' | '.' | ';' | '(' | ')' | '[' | ']' | '"' | '\'' | '→' | '←'
        )
    });
    if let Ok(ip) = core.parse::<std::net::IpAddr>() {
        return token.replace(core, &mask_ip(&ip.to_string()));
    }
    if let Some((host, port)) = core.rsplit_once(':') {
        let h = host.trim_matches('[').trim_matches(']');
        if let Ok(ip) = h.parse::<std::net::IpAddr>() {
            return token.replace(core, &format!("{}:{}", mask_ip(&ip.to_string()), port));
        }
    }
    token.to_string()
}

pub(crate) fn redact_diagnostic_message(msg: &str, share: &Path) -> String {
    // 聊天/文件事件正文可能含文件名、消息片段; 诊断包只保留"发生过"的事实。
    // "删除/票据/分享"此前缺失: "删除 x.pdf"、"生成分享票据 x" 会带文件名出包,
    // 与包内 README"不含文件名"的承诺矛盾(审查 B2-5)
    const SENSITIVE: [&str; 12] = [
        "聊天 ",
        "聊天消息",
        "上传",
        "下载",
        "悬浮球导入",
        "清理",
        "文件历史",
        "文件列表",
        "删除",
        "票据",
        "分享",
        // 目录切换日志含历史共享目录完整路径: 导出时的 share 前缀替换覆盖不到旧路径
        "共享目录已切换为",
    ];
    if SENSITIVE.iter().any(|k| msg.contains(k)) {
        return "<redacted: chat/file event>".into();
    }
    let share_s = share.to_string_lossy();
    let replaced = if share_s.is_empty() {
        msg.to_string()
    } else {
        msg.replace(&*share_s, "<share>")
    };
    // 请求行结构化脱敏(按"请求结构"而非关键词): 下载/删除路径段 → <file>,
    // nick= 查询值 → <nick>。用游标扫描避免"替换结果仍含前缀"造成死循环。
    let mut s = replaced;
    for pfx in ["/api/download/", "/api/delete/", "/api/delete-bound/"] {
        let mut out = String::with_capacity(s.len());
        let mut idx = 0;
        while let Some(rel) = s[idx..].find(pfx) {
            let start = idx + rel + pfx.len();
            out.push_str(&s[idx..start]);
            let rest = &s[start..];
            let end = rest.find([' ', '?']).unwrap_or(rest.len());
            out.push_str("<file>");
            idx = start + end;
        }
        out.push_str(&s[idx..]);
        s = out;
    }
    {
        let mut out = String::with_capacity(s.len());
        let mut idx = 0;
        while let Some(rel) = s[idx..].find("nick=") {
            let start = idx + rel + 5;
            out.push_str(&s[idx..start]);
            let rest = &s[start..];
            let end = rest.find(['&', ' ', '"', '}']).unwrap_or(rest.len());
            out.push_str("<nick>");
            idx = start + end;
        }
        out.push_str(&s[idx..]);
        s = out;
    }
    s.split_whitespace()
        .map(mask_ip_token)
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn diagnostics_logs(share: &Path) -> String {
    let entries = req_log()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .snapshot();
    let mut out = String::new();
    for e in entries {
        out.push_str(&format!(
            "{} [{}] [{}] {} - {}\n",
            e.ts,
            crate::logs::level_en(&e.level),
            e.module,
            e.loc,
            redact_diagnostic_message(&e.msg, share)
        ));
    }
    out
}

pub(crate) fn diagnostics_entries() -> Vec<(String, Vec<u8>)> {
    let (running, port, ip) = status();
    let share = share_dir();
    let share_name = share
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("share");
    let meta = serde_json::json!({
        "app": crate::config::APP_NAME,
        "version": APP_VERSION,
        "generatedAt": now_ts(),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "running": running,
        "port": port,
        "lanIpMasked": mask_ip(&ip),
        "lanActive": LAN_ACTIVE.load(Ordering::Relaxed),
        "pinEnabled": access_pin().lock().unwrap_or_else(|e| e.into_inner()).is_some(),
        "openLan": open_lan(),
        "shareDirName": share_name,
    });
    let config = serde_json::json!({
        "frontend": frontend_config(),
        "uiTheme": read_ui_pref("ui-theme"),
        "uiMode": read_ui_pref("ui-mode"),
        "diagnosticsEnabled": read_ui_pref("diag"),
    });
    let logs_text = diagnostics_logs(&share);
    let mut entries: Vec<(String, Vec<u8>)> = vec![
        ("meta.json".into(), serde_json::to_vec_pretty(&meta).unwrap_or_default()),
        ("config.json".into(), serde_json::to_vec_pretty(&config).unwrap_or_default()),
        ("logs.txt".into(), logs_text.into_bytes()),
        ("README.txt".into(), b"CC Flash diagnostics bundle\n\nThis archive contains version/platform metadata, a redacted configuration, recent service logs and pref-pet-dbg-* diagnostic files. Chat messages, file names and access tokens are not included.\n".to_vec()),
    ];
    if let Some(dir) = ui_pref_dir() {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for ent in rd.flatten() {
                let name = ent.file_name();
                let Some(name) = name.to_str() else { continue };
                if !name.starts_with("pref-pet-dbg-") {
                    continue;
                }
                if let Ok(data) = std::fs::read(ent.path()) {
                    if data.len() <= 512 * 1024 {
                        entries.push((format!("prefs/{name}"), data));
                    }
                }
            }
        }
    }
    let mut manifest = String::new();
    for (name, data) in &entries {
        manifest.push_str(&format!("{}  {}\n", name, data.len()));
    }
    entries.push(("manifest.txt".into(), manifest.into_bytes()));
    entries
}

/// 导出/保存目标路径守卫: 黑名单按 canonical 路径匹配(符号链接绕过按名匹配),
/// 并补齐 shell 启动文件与常见凭据/配置文件 —— 该守卫是"webview 内 XSS 不能借 IPC
/// 做任意文件写"的唯一防线, 枚举必须覆盖所有登录即生效的文件(审查 F1)
pub(crate) fn export_path_blocked(path: &Path) -> bool {
    // 保存对话框给的是尚不存在的新文件, canonicalize 会失败 → 同时匹配原始路径与
    // canonical 路径(已存在的文件经符号链接指向启动文件时 raw 看不出, canonical 能拦)
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut candidates = vec![
        canonical.to_string_lossy().to_ascii_lowercase(),
        path.to_string_lossy().to_ascii_lowercase(),
        canonical
            .to_string_lossy()
            .to_ascii_lowercase()
            .replace('\\', "/"),
        path.to_string_lossy()
            .to_ascii_lowercase()
            .replace('\\', "/"),
    ];
    // 新文件本身 canonicalize 失败时, 父目录仍应展开: 父目录是符号链接/8.3 短名
    // 时, 黑名单不能只看原始字符串(2026-12-03 深查 P1)。
    if let (Some(parent), Some(file)) = (path.parent(), path.file_name()) {
        if let Ok(pc) = parent.canonicalize() {
            let joined = pc.join(file);
            candidates.push(joined.to_string_lossy().to_ascii_lowercase());
            candidates.push(
                joined
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .replace('\\', "/"),
            );
        }
    }
    [
        "/.ssh/",
        "\\.ssh\\",
        "/.gnupg/",
        "\\.gnupg\\",
        "/.config/autostart/",
        "\\.config\\autostart\\",
        "/library/launchagents/",
        "/library/launchdaemons/",
        "\\start menu\\programs\\startup\\",
        "/.bashrc",
        "/.zshrc",
        "/.zshenv",
        "/.zprofile",
        "/.zlogin",
        "/.profile",
        "/.bash_profile",
        "/.bash_login",
        "/.bash_logout",
        "/.gitconfig",
        "/.inputrc",
        "/.curlrc",
        "/.wgetrc",
        "/.netrc",
        "/.npmrc",
        "/.yarnrc",
        "/.cargo/config",
        "/.docker/config.json",
        "/library/keychains/",
        "/appdata/roaming/microsoft/windows/start menu/",
        "/appdata/roaming/microsoft/crypto/",
        // 2026-12-02 深查 P2-2: 编辑器/终端/shell 的"登录即执行"配置
        // 应用自身凭据与数据目录: 云密钥/访问码/共享目录偏好/聊天与剪贴板历史。
        // webview XSS 若能把它们导出, 局域网任意设备即可拿到密钥与历史(第二轮深检 P2)
        // 口径与 is_dangerous_share_dir 一致用无尾斜杠子串: debug 构建的配置目录是
        // com.ccflash.app.debug, 带尾斜杠会漏掉它(2026-12-15 深检 B1)
        "/.ccflash-",
        "/com.ccflash.app",
        "\\com.ccflash.app",
        "/.vimrc",
        "/.gvimrc",
        "/.exrc",
        "/.emacs",
        "/.emacs.d/",
        "/.config/emacs/",
        "/.config/fish/",
        "/.config/systemd/user/",
        "/.config/nvim/",
        "/.tmux.conf",
        "/.bash_aliases",
        "/.xprofile",
        "/.xinitrc",
        "\\documents\\windowspowershell\\",
        "\\documents\\powershell\\",
        "/documents/windowspowershell/",
        "/documents/powershell/",
        "/etc/profile.d/",
        // 2026-12-03 深查: 凭据/登录即执行/浏览器 profile
        "/.config/git/",
        "/.cargo/credentials",
        "/.gradle/",
        "/.android/",
        "/.claude/",
        "/.codex/",
        "/.config/gh/",
        "/.pypirc",
        "/.git-credentials",
        "/.local/share/applications/",
        "/.vim/plugin/",
        "/.oh-my-zsh/custom/",
        "/library/application support/iterm2/scripts/autolaunch/",
        "/library/application support/google/chrome/",
        "/library/application support/firefox/",
        "/library/application support/safari/",
        "/library/safari/",
        "/library/containers/com.apple.safari/",
        "/library/cookies/",
    ]
    .iter()
    .any(|x| {
        candidates
            .iter()
            .any(|s| s.contains(x) || s.ends_with(&x[1..]))
    })
}

pub(crate) fn write_export_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "保存目录不存在",
        ));
    }
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("export");
    let tmp = parent.join(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut f = std::fs::File::create(&tmp)?;
    use std::io::Write;
    // tmp 已建后的失败路径必须清理残留(遍3缓办)
    if let Err(e) = f.write_all(bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = f.sync_all() {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    drop(f);
    if let Err(e) = std::fs::rename(&tmp, path) {
        // 与 write_text_atomic/write_secret_atomic 同一套 Windows 回滚:
        // 旧文件先改名 .bak, 新文件失败时恢复; 绝不能"删旧再 rename",
        // 第二次失败会把用户原有导出/日志文件删掉。
        if cfg!(windows) && path.exists() {
            let bak = parent.join(format!(
                ".{name}.bak-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            if std::fs::rename(path, &bak).is_err() {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            return match std::fs::rename(&tmp, path) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&bak);
                    Ok(())
                }
                Err(e2) => {
                    let _ = std::fs::rename(&bak, path);
                    let _ = std::fs::remove_file(&tmp);
                    Err(e2)
                }
            };
        }
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

pub(crate) fn export_diagnostics_to(path: &str) -> serde_json::Value {
    if path.trim().is_empty() {
        return serde_json::json!({ "ok": false, "error": "请选择保存位置" });
    }
    let p = Path::new(path);
    if export_path_blocked(p) {
        return serde_json::json!({ "ok": false, "error": "不允许写入系统启动/密钥目录" });
    }
    let entries = diagnostics_entries();
    let bytes = zip_store(&entries);
    match write_export_atomic(p, &bytes) {
        Ok(_) => serde_json::json!({ "ok": true, "path": path, "bytes": bytes.len() }),
        Err(e) => serde_json::json!({ "ok": false, "error": format!("写入失败: {e}") }),
    }
}

pub(crate) fn save_text_to(path: &str, content: &str) -> serde_json::Value {
    if path.trim().is_empty() {
        return serde_json::json!({ "ok": false, "error": "请选择保存位置" });
    }
    if content.len() > 16 * 1024 * 1024 {
        return serde_json::json!({ "ok": false, "error": "内容超过 16 MB" });
    }
    let p = Path::new(path);
    if export_path_blocked(p) {
        return serde_json::json!({ "ok": false, "error": "不允许写入系统启动/密钥目录" });
    }
    match write_export_atomic(p, content.as_bytes()) {
        Ok(_) => serde_json::json!({ "ok": true, "path": path, "bytes": content.len() }),
        Err(e) => serde_json::json!({ "ok": false, "error": format!("写入失败: {e}") }),
    }
}

struct CaptureExport {
    path: String,
    destination: PathBuf,
    stage: PathBuf,
    file: Option<std::fs::File>,
    expected: u64,
    written: u64,
    last_write: Instant,
}

impl Drop for CaptureExport {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.stage.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.stage);
        }
    }
}

const CAPTURE_EXPORT_LIMIT: usize = 8;
const CAPTURE_EXPORT_IDLE: Duration = Duration::from_secs(30 * 60);
type CaptureSlot = Arc<Mutex<Option<CaptureExport>>>;

struct CaptureReservation {
    destination_key: Option<String>,
    slot: CaptureSlot,
}

#[derive(Default)]
struct CaptureExports {
    entries: Mutex<HashMap<u32, CaptureReservation>>,
    seq: AtomicU32,
}

impl CaptureExports {
    fn entries(&self) -> std::sync::MutexGuard<'_, HashMap<u32, CaptureReservation>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn reap_idle(&self, now: Instant) {
        let snapshot: Vec<_> = self
            .entries()
            .iter()
            .map(|(&id, entry)| (id, Arc::clone(&entry.slot)))
            .collect();
        for (id, slot) in snapshot {
            // A busy slot is doing I/O, not idle. Don't wait for it.
            let mut state = match slot.try_lock() {
                Ok(state) => state,
                Err(std::sync::TryLockError::Poisoned(err)) => err.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => continue,
            };
            if state.as_ref().is_some_and(|export| {
                now.saturating_duration_since(export.last_write) >= CAPTURE_EXPORT_IDLE
            }) {
                self.finish(id, &mut state);
            }
        }
    }

    fn reserve(&self, slot: &CaptureSlot) -> Result<u32, String> {
        let mut entries = self.entries();
        if entries.len() >= CAPTURE_EXPORT_LIMIT {
            return Err("保存任务过多，请稍后重试".into());
        }
        loop {
            let id = self.seq.fetch_add(1, Ordering::Relaxed);
            if let std::collections::hash_map::Entry::Vacant(entry) = entries.entry(id) {
                entry.insert(CaptureReservation {
                    destination_key: None,
                    slot: Arc::clone(slot),
                });
                return Ok(id);
            }
        }
    }

    fn claim_destination(&self, id: u32, destination: &Path) -> Result<(), String> {
        // The parent is canonical; fold case conservatively for case-insensitive volumes.
        let key = destination.to_string_lossy().to_lowercase();
        let mut entries = self.entries();
        if entries
            .values()
            .any(|entry| entry.destination_key.as_ref() == Some(&key))
        {
            return Err("此位置已有保存任务，请稍后重试".into());
        }
        entries
            .get_mut(&id)
            .expect("reserved export")
            .destination_key = Some(key);
        Ok(())
    }

    fn finish(&self, id: u32, state: &mut Option<CaptureExport>) {
        // Keep the reservation until close/unlink completes. The slot is still
        // locked, so callers holding an old reference will see a terminal state.
        drop(state.take());
        self.entries().remove(&id);
    }
}

fn begin_capture_export(
    exports: &CaptureExports,
    raw_path: &str,
    expected: u64,
) -> Result<u32, String> {
    let path = Path::new(raw_path);
    let name = path.file_name().ok_or("请选择保存位置")?;
    exports.reap_idle(Instant::now());
    let slot = Arc::new(Mutex::new(None));
    let mut state = slot.lock().unwrap_or_else(|e| e.into_inner());
    let id = exports.reserve(&slot)?;
    let result = (|| {
        if export_path_blocked(path) {
            return Err("不允许写入系统启动/密钥目录".into());
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let io_error = |e| format!("无法创建保存暂存文件: {e}");
        std::fs::create_dir_all(parent).map_err(io_error)?;
        let parent = parent.canonicalize().map_err(io_error)?;
        let destination = parent.join(name);
        if export_path_blocked(&destination) {
            return Err("不允许写入系统启动/密钥目录".into());
        }
        exports.claim_destination(id, &destination)?;
        for _ in 0..128 {
            // Same-directory staging allows atomic replacement. A crash can
            // leave a hidden stage that startup cannot safely reclaim.
            let stage = import_temp_name(&parent);
            if stage
                .file_name()
                .is_some_and(|stage_name| name.eq_ignore_ascii_case(stage_name))
            {
                continue;
            }
            let file = match std::fs::File::create_new(&stage) {
                Ok(file) => file,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(io_error(e)),
            };
            *state = Some(CaptureExport {
                path: raw_path.to_owned(),
                destination,
                stage,
                file: Some(file),
                expected,
                written: 0,
                last_write: Instant::now(),
            });
            return Ok(id);
        }
        Err("无法分配保存暂存文件".into())
    })();
    if result.is_err() {
        exports.finish(id, &mut state);
    }
    result
}

pub(crate) fn capture_export_step(
    path: &str,
    chunk_base64: &str,
    mode: &str,
    export_id: Option<u32>,
    expected_bytes: Option<u64>,
) -> Result<serde_json::Value, String> {
    static EXPORTS: OnceLock<CaptureExports> = OnceLock::new();
    capture_export_step_in(
        EXPORTS.get_or_init(Default::default),
        path,
        chunk_base64,
        mode,
        export_id,
        expected_bytes,
    )
}

fn capture_export_step_in(
    exports: &CaptureExports,
    path: &str,
    chunk_base64: &str,
    mode: &str,
    export_id: Option<u32>,
    expected_bytes: Option<u64>,
) -> Result<serde_json::Value, String> {
    use serde_json::json;

    const MAX_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;
    if mode == "begin" {
        let expected = expected_bytes
            .filter(|n| (1..=MAX_TOTAL_BYTES).contains(n))
            .ok_or("文件为空或超过 4 GiB 上限")?;
        let id = begin_capture_export(exports, path, expected)?;
        return Ok(json!({ "ok": true, "exportId": id }));
    }

    let id = export_id.ok_or("缺少保存任务编号")?;
    let ended = || {
        if mode == "abort" {
            Ok(json!({ "ok": true }))
        } else {
            Err("保存任务已结束，请重试".into())
        }
    };
    let slot = exports
        .entries()
        .get(&id)
        .map(|entry| Arc::clone(&entry.slot));
    let Some(slot) = slot else {
        return ended();
    };
    // Not FIFO; abort cannot interrupt a blocking write or a commit in progress.
    let mut state = slot.lock().unwrap_or_else(|e| e.into_inner());
    let Some(export) = state.as_mut() else {
        return ended();
    };
    if export.path != path {
        return Err("保存位置与任务不符".into());
    }
    let result = apply_capture_step(export, chunk_base64, mode);
    if mode != "append" || result.is_err() {
        exports.finish(id, &mut state);
    }
    result
}

fn apply_capture_step(
    export: &mut CaptureExport,
    chunk_base64: &str,
    mode: &str,
) -> Result<serde_json::Value, String> {
    use base64::Engine as _;
    use serde_json::json;

    const MAX_CHUNK_BYTES: usize = 4 * 1024 * 1024;
    if mode == "abort" {
        return Ok(json!({ "ok": true }));
    }
    if export_path_blocked(Path::new(&export.path)) || export_path_blocked(&export.destination) {
        return Err("不允许写入系统启动/密钥目录".into());
    }

    match mode {
        "append" => {
            if chunk_base64.len() > MAX_CHUNK_BYTES.div_ceil(3) * 4 {
                return Err("分块过大".into());
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(chunk_base64)
                .map_err(|e| format!("分块解码失败: {e}"))?;
            if bytes.is_empty() || bytes.len() > MAX_CHUNK_BYTES {
                return Err("分块大小无效".into());
            }
            let len = bytes.len() as u64;
            if export.written + len > export.expected {
                return Err("写入超过预期文件大小".into());
            }
            export
                .file
                .as_mut()
                .expect("open export")
                .write_all(&bytes)
                .map_err(|e| format!("写入失败: {e}"))?;
            export.written += len;
            export.last_write = Instant::now();
            Ok(json!({ "ok": true, "bytes": len }))
        }
        "commit" => {
            if export.written != export.expected {
                return Err("文件尚未写完，请重试".into());
            }
            let file = export.file.take().expect("open export");
            file.sync_all()
                .map_err(|e| format!("暂存文件同步失败: {e}"))?;
            drop(file);
            // Same-directory replacement in one operation, including on Windows.
            // Never remove or move the old destination out of the way first.
            std::fs::rename(&export.stage, &export.destination)
                .map_err(|e| format!("无法替换目标文件: {e}"))?;
            export.stage.clear();
            #[cfg(unix)]
            if let Some(parent) = export.destination.parent() {
                // Replacement already happened; a directory sync failure cannot undo it.
                let _ = std::fs::File::open(parent).and_then(|dir| dir.sync_all());
            }
            Ok(json!({ "ok": true, "path": export.path, "bytes": export.written }))
        }
        _ => Err("无效的保存操作".into()),
    }
}

#[cfg(test)]
mod capture_tests {
    use super::*;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(case: &str) -> Self {
            let dir = std::env::current_exe()
                .unwrap()
                .with_file_name(format!("capture-test-{case}-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn capture_export_other_destination_progresses_while_slot_is_busy() {
        let fixture = Fixture::new("parallel");
        let exports = CaptureExports::default();
        let first = fixture.0.join("first.png");
        let first = first.to_str().unwrap();
        let id = begin_capture_export(&exports, first, 3).unwrap();
        let slot = Arc::clone(&exports.entries()[&id].slot);
        let busy = slot.lock().unwrap();

        std::thread::scope(|scope| {
            let (done, progress) = std::sync::mpsc::channel();
            let second = fixture.0.join("second.png");
            let exports = &exports;
            scope.spawn(move || {
                let path = second.to_str().unwrap();
                let id = begin_capture_export(exports, path, 3).unwrap();
                capture_export_step_in(exports, path, "YWJj", "append", Some(id), None).unwrap();
                capture_export_step_in(exports, path, "", "commit", Some(id), None).unwrap();
                done.send(std::fs::read(second).unwrap()).unwrap();
            });
            let result = progress.recv_timeout(Duration::from_secs(5));
            drop(busy);
            assert_eq!(result.unwrap(), b"abc");
        });
        capture_export_step_in(&exports, first, "", "abort", Some(id), None).unwrap();
        assert_eq!(std::fs::read_dir(&fixture.0).unwrap().count(), 1);
    }

    #[test]
    fn capture_export_reserves_destination_until_transaction_finishes() {
        let fixture = Fixture::new("destination");
        let exports = CaptureExports::default();
        let dest = fixture.0.join("capture.png");
        let alias = fixture.0.join(".").join("capture.png");
        let dest = dest.to_str().unwrap();
        let alias = alias.to_str().unwrap();
        let id = begin_capture_export(&exports, dest, 3).unwrap();
        capture_export_step_in(&exports, dest, "YWJj", "append", Some(id), None).unwrap();
        assert!(begin_capture_export(&exports, alias, 3).is_err());
        assert_eq!(std::fs::read_dir(&fixture.0).unwrap().count(), 1);
        capture_export_step_in(&exports, dest, "", "commit", Some(id), None).unwrap();

        let id = begin_capture_export(&exports, alias, 3).unwrap();
        capture_export_step_in(&exports, alias, "ZGVm", "append", Some(id), None).unwrap();
        assert_eq!(std::fs::read(dest).unwrap(), b"abc");
        capture_export_step_in(&exports, alias, "", "commit", Some(id), None).unwrap();
        assert_eq!(std::fs::read(dest).unwrap(), b"def");
        assert!(exports.entries().is_empty());
    }

    #[test]
    fn capture_export_capacity_recovers_after_idle_cleanup_but_keeps_busy_slots() {
        let fixture = Fixture::new("capacity");
        let exports = CaptureExports::default();
        let begin = |index: usize| {
            let path = fixture.0.join(format!("capture-{index}.png"));
            begin_capture_export(&exports, path.to_str().unwrap(), 3)
        };
        let first = begin(0).unwrap();
        let second = begin(1).unwrap();
        for i in 2..CAPTURE_EXPORT_LIMIT {
            begin(i).unwrap();
        }
        assert!(begin(CAPTURE_EXPORT_LIMIT).is_err());
        assert_eq!(
            std::fs::read_dir(&fixture.0).unwrap().count(),
            CAPTURE_EXPORT_LIMIT
        );

        let slot = Arc::clone(&exports.entries()[&first].slot);
        let busy = slot.lock().unwrap();
        exports.reap_idle(Instant::now() + CAPTURE_EXPORT_IDLE);
        assert_eq!(exports.entries().len(), 1);
        assert_eq!(std::fs::read_dir(&fixture.0).unwrap().count(), 1);
        assert!(!exports.entries().contains_key(&second));
        begin(CAPTURE_EXPORT_LIMIT).unwrap();
        drop(busy);
    }

    #[test]
    fn capture_export_failed_begin_releases_capacity() {
        let fixture = Fixture::new("begin-failure");
        let exports = CaptureExports::default();
        let parent = fixture.0.join("not-a-directory");
        std::fs::write(&parent, b"keep").unwrap();
        let dest = parent.join("capture.png");
        assert!(begin_capture_export(&exports, dest.to_str().unwrap(), 3).is_err());
        assert!(exports.entries().is_empty());
        assert_eq!(std::fs::read(parent).unwrap(), b"keep");
    }
}

/// 投屏捕获分块写入同目录暂存文件，只在 commit 成功时发布。
#[tauri::command]
pub async fn save_binary_file_cmd(
    path: String,
    chunk_base64: String,
    mode: String,
    export_id: Option<u32>,
    expected_bytes: Option<u64>,
) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || {
        capture_export_step(&path, &chunk_base64, &mode, export_id, expected_bytes)
            .unwrap_or_else(|e| serde_json::json!({ "ok": false, "error": e }))
    })
    .await
    .unwrap_or_else(|_| serde_json::json!({ "ok": false, "error": "写入线程失败" }))
}

#[tauri::command]
pub async fn export_diagnostics_cmd(path: String) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || export_diagnostics_to(&path))
        .await
        .unwrap_or_else(|_| serde_json::json!({ "ok": false, "error": "导出线程失败" }))
}

#[tauri::command]
pub async fn save_text_file_cmd(path: String, content: String) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || save_text_to(&path, &content))
        .await
        .unwrap_or_else(|_| serde_json::json!({ "ok": false, "error": "导出线程失败" }))
}

pub(crate) fn unique_import_name(share: &Path, name: &str) -> PathBuf {
    let first = share.join(name);
    if !first.exists() {
        return first;
    }
    let p = Path::new(name);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("");
    for i in 1..10000 {
        let n = if ext.is_empty() {
            format!("{stem} ({i})")
        } else {
            format!("{stem} ({i}).{ext}")
        };
        let candidate = share.join(n);
        if !candidate.exists() {
            return candidate;
        }
    }
    share.join(format!("{stem}-{}", std::process::id()))
}

/// 悬浮球拖入的本地文件: 顺序复制进共享目录, 发进度事件; 不经过 HTTP 上传队列,
/// 但复用同一份 uploaders / 文件事件 / WebSocket 广播, 主窗列表与手机端会立即刷新。
pub(crate) fn import_temp_name(share: &Path) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    // Capture, local import and direct upload share this hidden namespace, not
    // resumable-session metadata. PID/sequence cannot prove ownership or liveness
    // after a crash, so startup leaves these stages alone.
    share.join(format!(".ccimport-{}-{n}.ccpart", std::process::id()))
}

pub(crate) async fn link_import_file(
    mut stage: UploadStage,
    share: &Path,
    name: &str,
) -> Result<String, String> {
    let (share, name) = (share.to_owned(), name.to_owned());
    tokio::task::spawn_blocking(move || {
        // 与上传/删除锁同口径(canonical 父目录): share 含符号链接组件时非 canonical 键
        // 会命中不同分片, 与 HTTP 上传/删除互斥失效(终审第 2 遍 P3)
        let canon_share = std::fs::canonicalize(&share).unwrap_or_else(|_| share.clone());
        let _op = file_dir_lock(&canon_share).blocking_lock();
        let dest = unique_import_name(&share, &name);
        let name = dest
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("非法的文件名")?;
        stage.publish(&dest).map_err(|e| format!("转正失败: {e}"))?;
        Ok(name.to_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 悬浮球导入来源守卫: 拒绝密钥/凭据/系统目录(按 canonical 路径, 防符号链接绕过)
pub(crate) fn pet_import_source_blocked(p: &Path) -> bool {
    let canonical = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = canonical
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace('\\', "/");
    [
        "/.ssh/",
        "\\.ssh\\",
        "/.gnupg/",
        "\\.gnupg\\",
        "/.aws/",
        "\\.aws\\",
        "/.kube/",
        "\\.kube\\",
        "/.docker/config.json",
        "/library/keychains/",
        "/appdata/roaming/microsoft/crypto/",
        "/appdata/local/microsoft/credentials",
        "/appdata/roaming/microsoft/credentials",
        "/.config/gh/",
        "/.config/gcloud/",
        "/.azure/",
        "/.netrc",
        // 2026-12-02 深查 P2-3: 密码库 / 凭据库 / 浏览器登录态
        "/.pgpass",
        "\\pgpass.conf",
        "/pgpass.conf",
        "/bitwarden/",
        "\\bitwarden\\",
        "/.password-store/",
        "/group containers/2bua8c4s2c.com.1password/",
        "/1password/",
        "/keepassxc/",
        "/.keepassx",
        "/mozilla/firefox/",   // logins.json / key4.db / cookies.sqlite 都在 profile 下
        // 2026-12-03 深查: 依赖/构建/云/编辑器/浏览器凭据
        "/.gradle/",
        "/.cargo/credentials",
        "/.android/",
        "/.git-credentials",
        "/.npmrc",
        "/.yarnrc",
        "/.config/git/",
        "/.claude/",
        "/.codex/",
        // 应用自身凭据/数据(同导出黑名单, 第二轮深检 P2); 无尾斜杠口径覆盖 .debug 目录
        "/.ccflash-",
        "/com.ccflash.app",
        "\\com.ccflash.app",
        "/.config/nvim/",
        "/library/application support/google/chrome/",
        "/library/application support/firefox/",
        "/library/application support/safari/",
        "/library/safari/",
        "/library/containers/com.apple.safari/",
        "/library/cookies/",
        "/library/application support/iterm2/scripts/autolaunch/",
    ]
    .iter()
    .any(|x| s.contains(x))
        // 按文件名: KeePass 数据库与 Chromium 系登录态(Chrome/Edge/Brave 的 Login Data / Cookies 在各 profile 目录下, 按目录拦会误伤整棵 user data)
        || {
            let name = canonical
                .file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            name.ends_with(".kdbx")
                || name.ends_with(".kdb")
                || name == "login data"
                || name == "login data for account"
                || name == "cookies"
                || name == "cookies-journal"
                || name == "logins.json"
                || name == "key4.db"
                || name == "logins-backup.json"
        }
}

/// 悬浮球拖入的本地文件: 先写隐藏 .ccpart, 完成后 fsync + 原子转正; 不经过 HTTP
/// 上传队列, 但复用同一份 uploaders / 文件事件 / WebSocket 广播。
#[tauri::command]
pub async fn pet_upload_paths_cmd(
    app: tauri::AppHandle,
    paths: Vec<String>,
    uploader: String,
) -> serde_json::Value {
    if !is_running() {
        return serde_json::json!({ "ok": false, "error": "服务未启动，请先在主窗口启动服务" });
    }
    // 与 HTTP 上传入口一致: 停服窗口内不再受理新导入。
    if stopping().load(Ordering::SeqCst) {
        return serde_json::json!({ "ok": false, "error": "服务正在停止，请稍后重试" });
    }
    if paths.is_empty() {
        return serde_json::json!({ "ok": false, "error": "没有可上传的文件" });
    }
    let share = share_dir();
    let scope = file_scope(&share).await;
    let uploader: String = uploader
        .chars()
        .filter(|c| *c != '\0')
        .take(NICK_MAX_CHARS)
        .collect();
    let mut sources: Vec<(PathBuf, u64)> = Vec::new();
    let mut total: u64 = 0;
    for raw in &paths {
        let p = PathBuf::from(raw);
        let meta = match tokio::fs::metadata(&p).await {
            Ok(m) => m,
            Err(_) => {
                return serde_json::json!({ "ok": false, "error": format!("读不到文件: {}", p.display()) })
            }
        };
        if !meta.is_file() {
            return serde_json::json!({ "ok": false, "error": "悬浮球仅支持拖入文件，文件夹请从主窗口上传" });
        }
        // IPC 参数由调用方完全控制, 拖放 API 不是安全边界: 密钥/凭据目录一律拒绝,
        // 否则 webview 内 XSS 可把私钥复制进共享目录再经 HTTP 下载外带(审查 F2)
        if pet_import_source_blocked(&p) {
            return serde_json::json!({ "ok": false, "error": format!("不允许导入敏感目录中的文件: {}", p.display()) });
        }
        total = total.saturating_add(meta.len());
        sources.push((p, meta.len()));
    }
    // 与 HTTP 上传入口一致走异步查盘: 同步 statvfs 在 NFS/SMB/休眠外接盘上会卡住 tokio worker
    if let Some(free) = available_space_async(share.clone()).await {
        if total.saturating_add(64 * 1024 * 1024) > free {
            return serde_json::json!({ "ok": false, "error": "磁盘可用空间不足" });
        }
    }
    let started = std::time::Instant::now();
    let mut done_total: u64 = 0;
    let mut files: Vec<serde_json::Value> = Vec::new();
    let mut errors: Vec<serde_json::Value> = Vec::new();
    'files: for (src, expected) in sources {
        // 与 HTTP 上传入口一致: 停服窗口内中止剩余导入(入口只查了一次)
        if stopping().load(Ordering::SeqCst) {
            errors
                .push(serde_json::json!({ "name": "?", "error": "服务正在停止，剩余文件未导入" }));
            break 'files;
        }
        let name_for_err = src
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("?")
            .to_string();
        let Some(raw_name) = src.file_name().and_then(|s| s.to_str()) else {
            errors
                .push(serde_json::json!({ "name": name_for_err, "error": "文件名不是有效 UTF-8" }));
            continue;
        };
        let Some(name) = safe_rel_path(raw_name, true) else {
            errors.push(serde_json::json!({ "name": raw_name, "error": format!("文件名不合法: {raw_name}") }));
            continue;
        };
        let temp = import_temp_name(&share);
        let mut input = match tokio::fs::File::open(&src).await {
            Ok(f) => f,
            Err(e) => {
                errors.push(
                    serde_json::json!({ "name": raw_name, "error": format!("打开失败: {e}") }),
                );
                continue;
            }
        };
        let (stage, mut output) = match tokio::task::spawn_blocking(move || {
            UploadStage::create(temp)
        })
        .await
        {
            Ok(Ok((stage, f))) => (stage, tokio::fs::File::from_std(f)),
            Ok(Err(e)) => {
                errors.push(serde_json::json!({ "name": raw_name, "error": format!("创建临时文件失败: {e}") }));
                continue;
            }
            Err(e) => {
                errors.push(serde_json::json!({ "name": raw_name, "error": e.to_string() }));
                continue;
            }
        };
        let mut buf = vec![0u8; 256 * 1024];
        let mut size: u64 = 0;
        let mut last_emit = std::time::Instant::now();
        loop {
            let n = match tokio::io::AsyncReadExt::read(&mut input, &mut buf).await {
                Ok(n) => n,
                Err(e) => {
                    errors.push(
                        serde_json::json!({ "name": raw_name, "error": format!("读取失败: {e}") }),
                    );
                    continue 'files;
                }
            };
            if n == 0 {
                break;
            }
            if let Err(e) = tokio::io::AsyncWriteExt::write_all(&mut output, &buf[..n]).await {
                errors.push(
                    serde_json::json!({ "name": raw_name, "error": format!("写入失败: {e}") }),
                );
                continue 'files;
            }
            size += n as u64;
            done_total += n as u64;
            if last_emit.elapsed() >= std::time::Duration::from_millis(120) {
                last_emit = std::time::Instant::now();
                // saturating_div 在除数为 0 时 panic(panic=abort 会拖垮整个应用):
                // 全部文件声明为 0 字节、其中某个在读取中增长时 total 仍为 0。
                let pct = done_total
                    .saturating_mul(100)
                    .saturating_div(total.max(1))
                    .min(99);
                let _ = app.emit(
                    "pet-upload-progress",
                    serde_json::json!({ "pct": pct, "name": name }),
                );
            }
        }
        if let Err(e) = tokio::io::AsyncWriteExt::flush(&mut output).await {
            errors.push(serde_json::json!({ "name": raw_name, "error": format!("落盘失败: {e}") }));
            continue 'files;
        }
        if let Err(e) = output.sync_all().await {
            errors.push(serde_json::json!({ "name": raw_name, "error": format!("同步失败: {e}") }));
            continue 'files;
        }
        if size != expected {
            errors.push(
                serde_json::json!({ "name": raw_name, "error": "源文件在上传过程中发生变化" }),
            );
            continue 'files;
        }
        drop(output);
        let final_name = match link_import_file(stage, &share, &name).await {
            Ok(n) => n,
            Err(e) => {
                errors.push(serde_json::json!({ "name": raw_name, "error": e }));
                continue 'files;
            }
        };
        record_file_event(&scope, final_name.clone(), size, uploader.clone(), None);
        // 批量中第 N 个失败时, 前面已成功的文件也要让主窗/手机端立即看到;
        // 带 action=uploaded 与 HTTP 上传一致, 前端据此点亮"新文件"绿点(审查 X2-12)
        let _ = event_bus().send("{\"type\":\"files:changed\",\"action\":\"uploaded\"}".into());
        push_log_ok(format!(
            "悬浮球导入 {final_name}（{}）← 本机拖入",
            humans(size)
        ));
        files.push(serde_json::json!({ "name": final_name, "size": size }));
    }
    broadcast_event("files:changed");
    if errors.is_empty() {
        let _ = app.emit(
            "pet-upload-progress",
            serde_json::json!({ "pct": 100, "name": "" }),
        );
        push_log_ok(format!(
            "悬浮球导入完成 {} 个文件，用时 {}ms",
            files.len(),
            started.elapsed().as_millis()
        ));
    } else {
        push_log_warn(format!(
            "悬浮球导入部分完成：成功 {} 个，失败 {} 个，用时 {}ms",
            files.len(),
            errors.len(),
            started.elapsed().as_millis()
        ));
    }
    serde_json::json!({
        "ok": errors.is_empty(),
        "files": files,
        "errors": errors,
    })
}
