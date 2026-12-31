//! WebSocket 事件总线: 聊天/列表/状态变化即时推送, 前端轮询为兜底
//! 从 server.rs 拆出(P0 结构手术); 经 `use super::*` 回接 server 作用域,
//! crate 内路径 `crate::server::<item>` 由 server.rs 的 `pub use` 重导出保持不变。

use super::*;

// ---- WebSocket 事件总线: 聊天/列表/状态变化即时推送, 前端轮询降级为兜底 ---- //

pub(crate) fn event_bus() -> &'static broadcast::Sender<String> {
    static TX: OnceLock<broadcast::Sender<String>> = OnceLock::new();
    TX.get_or_init(|| broadcast::channel(64).0)
}

/// WS 连接数上限: 每个连接占一个任务与缓冲, 局域网工具不需要数百条
pub(crate) fn ws_permits() -> &'static tokio::sync::Semaphore {
    static S: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    S.get_or_init(|| tokio::sync::Semaphore::new(WS_PERMITS))
}

/// 上传并发上限: 每个在途上传持有成品 + marker 两个 fd, 无上限可被空闲连接耗尽
pub(crate) fn upload_permits() -> &'static tokio::sync::Semaphore {
    static S: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    S.get_or_init(|| tokio::sync::Semaphore::new(UPLOAD_PERMITS))
}

/// 后台水位巡检: 每 60s 检查各并发闸可用许可, <20% 时打日志告警。
/// 不阻塞任何请求路径 —— 仅作为可观测性输出。
pub(crate) fn start_permit_watermark_watch() {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    std::thread::spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
        if !is_running() {
            continue;
        }
        warn_permit_watermark("upload", upload_permits(), UPLOAD_PERMITS);
        warn_permit_watermark("download", download_permits(), DOWNLOAD_PERMITS);
        warn_permit_watermark("ws", ws_permits(), WS_PERMITS);
    });
}

/// 下载并发上限: 与上传/WS 对齐。每条下载固定持有约 CHUNK_HINT 的缓冲,
/// 不设闸门时局域网任意设备可并发数百条把内存与 fd 同时耗尽。
pub(crate) fn download_permits() -> &'static tokio::sync::Semaphore {
    static S: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    S.get_or_init(|| tokio::sync::Semaphore::new(DOWNLOAD_PERMITS))
}

/// 并发闸水位告警(P2-8 可观测性补充): 可用许可 <20% 时打日志,
/// 让"为什么上传/下载变慢了"类问题可以通过日志面板定位到资源瓶颈。
pub(crate) fn warn_permit_watermark(name: &str, sem: &tokio::sync::Semaphore, total: usize) {
    let avail = sem.available_permits();
    if avail * 5 < total {
        push_log_warn(format!(
            "并发闸 [{}] 水位偏高: {}/{} 可用",
            name, avail, total
        ));
    }
}

/// 目录列表并发闸: 遍历在 spawn_blocking 上跑, 无限制时空目录树可耗尽阻塞线程池。
pub(crate) fn files_permits() -> &'static std::sync::Arc<tokio::sync::Semaphore> {
    static S: OnceLock<std::sync::Arc<tokio::sync::Semaphore>> = OnceLock::new();
    S.get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(FILES_PERMITS)))
}

/// 上传断点查询/取消的并发闸: 两者都会做 metadata / 整文件读取 / 阻塞删除,
/// 且原实现没有许可, 高频请求可把 tokio 阻塞线程池打满。
pub(crate) fn upload_meta_permits() -> &'static tokio::sync::Semaphore {
    static S: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    S.get_or_init(|| tokio::sync::Semaphore::new(UPLOAD_META_PERMITS))
}

/// 单来源并发槽位(IPv6 按 /64 聚合)。全局闸之外再做一层公平性限制:
/// 否则一台设备就能占满 16 个上传/32 个下载许可, 把所有其他设备挡在 429 外。
#[derive(Clone, Copy)]
pub(crate) enum PeerSlotKind {
    Upload,
    Download,
    Ws,
    Files,
    /// 断点查询/上传状态/取消: 全局闸(8)之外再按来源限 2,
    /// 否则单设备并发占满全局闸时其他设备的查询全部 429。
    Meta,
    /// 聊天历史读取: 全局闸(32)之外再按来源限 2 —— 单设备并发慢速拉取
    /// (单次响应可达数 MB)会占满全局闸, 其他设备聊天全部 429(终审第 4 遍 P3)。
    ChatRead,
    /// 语音识别代理: 每连接 = 一个讯飞计费会话, 按来源限 2(桌面+1 移动)。
    Voice,
}
pub(crate) fn peer_slots(kind: PeerSlotKind) -> &'static Mutex<HashMap<std::net::IpAddr, usize>> {
    static UP: OnceLock<Mutex<HashMap<std::net::IpAddr, usize>>> = OnceLock::new();
    static DOWN: OnceLock<Mutex<HashMap<std::net::IpAddr, usize>>> = OnceLock::new();
    static WS: OnceLock<Mutex<HashMap<std::net::IpAddr, usize>>> = OnceLock::new();
    static FILES: OnceLock<Mutex<HashMap<std::net::IpAddr, usize>>> = OnceLock::new();
    static VOICE: OnceLock<Mutex<HashMap<std::net::IpAddr, usize>>> = OnceLock::new();
    static META: OnceLock<Mutex<HashMap<std::net::IpAddr, usize>>> = OnceLock::new();
    static CHAT_READ: OnceLock<Mutex<HashMap<std::net::IpAddr, usize>>> = OnceLock::new();
    match kind {
        PeerSlotKind::Upload => UP.get_or_init(|| Mutex::new(HashMap::new())),
        PeerSlotKind::Download => DOWN.get_or_init(|| Mutex::new(HashMap::new())),
        PeerSlotKind::Ws => WS.get_or_init(|| Mutex::new(HashMap::new())),
        PeerSlotKind::Files => FILES.get_or_init(|| Mutex::new(HashMap::new())),
        PeerSlotKind::Voice => VOICE.get_or_init(|| Mutex::new(HashMap::new())),
        PeerSlotKind::Meta => META.get_or_init(|| Mutex::new(HashMap::new())),
        PeerSlotKind::ChatRead => CHAT_READ.get_or_init(|| Mutex::new(HashMap::new())),
    }
}
pub(crate) fn peer_slot_try_acquire(
    peer: std::net::IpAddr,
    max: usize,
    kind: PeerSlotKind,
) -> Option<PeerSlot> {
    let key = rate_key(peer);
    let mut m = peer_slots(kind).lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > LOG_RATE_CAP {
        m.retain(|_, n| *n > 0);
    }
    let n = m.entry(key).or_insert(0);
    if *n >= max {
        return None;
    }
    *n += 1;
    Some(PeerSlot { key, kind })
}
/// 下载流的存活标记: 流被 drop(正常读完/客户端断开/看门狗 abort)时置位,
/// 让看门狗任务及时退出, 不必等到 45s 静默窗口。
pub(crate) struct DownloadAlive {
    pub(crate) alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(crate) notify: std::sync::Arc<tokio::sync::Notify>,
}
impl Drop for DownloadAlive {
    fn drop(&mut self) {
        self.alive.store(true, Ordering::Relaxed);
        self.notify.notify_waiters();
    }
}

pub(crate) struct PeerSlot {
    key: std::net::IpAddr,
    kind: PeerSlotKind,
}
impl Drop for PeerSlot {
    fn drop(&mut self) {
        let mut m = peer_slots(self.kind)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(n) = m.get_mut(&self.key) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                m.remove(&self.key);
            }
        }
    }
}

/// 广播事件给所有已连接的 WebSocket 客户端(失败静默: 无人在线属正常)
pub(crate) fn broadcast_event(kind: &str) {
    let _ = event_bus().send(format!("{{\"type\":\"{kind}\"}}"));
}

/// 本地时间 YYYY-MM-DD HH:MM:SS(精确到秒; 耗时类信息在消息体里自带毫秒)。
pub(crate) fn now_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

pub struct ServerHandle {
    pub port: u16,
    pub(crate) shutdown: oneshot::Sender<()>,
    pub(crate) task: tauri::async_runtime::JoinHandle<()>,
}

pub(crate) fn running_slot() -> &'static Mutex<Option<ServerHandle>> {
    static RUNNING: OnceLock<Mutex<Option<ServerHandle>>> = OnceLock::new();
    RUNNING.get_or_init(|| Mutex::new(None))
}

/// 本次服务实际监听在局域网地址(而非仅 127.0.0.1)。与偏好 open_lan() 不同:
/// 用户拨动开关后要重启服务才生效, 二维码/分享/广播必须看"实际"而不是"意图"。
pub(crate) static LAN_ACTIVE: AtomicBool = AtomicBool::new(false);

/// 共享目录选择持久化文件(家目录隐藏文件, 内容为一行路径)
pub(crate) fn share_pref_file() -> PathBuf {
    // Android: $HOME 无效, 偏好文件放 app 专属目录(setup 已注入), 否则手动选择的
    // 共享目录写入静默失败、重启回落默认
    #[cfg(any(target_os = "android", target_os = "ios"))]
    if let Some(d) = platform_default_dir() {
        return Path::new(d).join(SHARE_PREF_FILE);
    }
    #[cfg(target_os = "windows")]
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:".into());
    #[cfg(not(target_os = "windows"))]
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    Path::new(&home).join(SHARE_PREF_FILE)
}

// 测试构建里唯一调用方(share_slot 的 #[cfg(not(test))] 分支)被移除, 该函数在
// 测试目标下成为 dead_code; 真实构建在用, 不能删 —— 仅在测试目标下静默该告警。
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn default_share_dir() -> PathBuf {
    // 用户曾手动选择过目录 → 恢复该选择(目录仍存在时); 优先级最高(含移动端)
    if let Ok(saved) = std::fs::read_to_string(share_pref_file()) {
        let saved = saved.trim();
        if !saved.is_empty() && Path::new(saved).is_dir() {
            // 旧偏好可能含 .. / 符号链接: 回载时规范化, 后续文件操作与高风险判断一致
            return std::fs::canonicalize(saved).unwrap_or_else(|_| PathBuf::from(saved));
        }
    }
    // Android 应用进程 $HOME 无效(落到 "/" 或相对路径 → EACCES, 服务启动即失败):
    // 由 lib.rs setup 注入 app 专属目录(父); 共享目录为其下 CC Flash 子目录,
    // 偏好文件平级置放(不进共享目录内部, 否则会被 HTTP 列表当普通文件展示)
    #[cfg(any(target_os = "android", target_os = "ios"))]
    if let Some(d) = platform_default_dir() {
        return Path::new(d).join(SHARE_DIR_NAME);
    }
    #[cfg(target_os = "windows")]
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:".into());
    #[cfg(not(target_os = "windows"))]
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    let new = Path::new(&home).join(SHARE_DIR_NAME);
    // 品牌更名迁移: 旧目录存在且新目录不存在时整体改名, 保证用户文件不"消失"
    let old = Path::new(&home).join(SHARE_DIR_NAME_LEGACY);
    if !new.exists() && old.is_dir() {
        match std::fs::rename(&old, &new) {
            Ok(()) => push_log(format!(
                "已将共享目录 {} 迁移为 {}",
                old.display(),
                new.display()
            )),
            Err(e) => {
                // 迁移失败绝不能静默用新空目录: 用户升级后会看到"共享文件全没了"。
                // 直接继续使用旧目录, 文件仍在列表里, 下次启动再尝试迁移。
                push_log_warn(format!(
                    "共享目录迁移失败({e})，继续使用旧目录 {}；请关闭占用该目录的程序后重启",
                    old.display()
                ));
                return old;
            }
        }
    }
    new
}

/// 移动端专属: setup 阶段注入的 app 专属目录(Android/iOS 的 $HOME 不可用)。
/// 桌面端无此机制, default_share_dir 走 $HOME 分支。
#[cfg(any(target_os = "android", target_os = "ios"))]
pub(crate) static PLATFORM_DEFAULT_DIR: OnceLock<PathBuf> = OnceLock::new();
#[cfg(any(target_os = "android", target_os = "ios"))]
pub fn set_platform_default_dir(dir: PathBuf) {
    let _ = PLATFORM_DEFAULT_DIR.set(dir);
}
#[cfg(any(target_os = "android", target_os = "ios"))]
pub(crate) fn platform_default_dir() -> Option<&'static Path> {
    PLATFORM_DEFAULT_DIR.get().map(PathBuf::as_path)
}

pub(crate) fn share_slot() -> &'static Mutex<PathBuf> {
    static SHARE: OnceLock<Mutex<PathBuf>> = OnceLock::new();
    SHARE.get_or_init(|| {
        Mutex::new({
            // 测试进程绝不能读写用户真实共享目录(N2-1): 统一注入进程级临时目录,
            // e2e 的 __e2e_* 文件、启动清理都落在 temp, 不碰 ~/CC-Flash
            #[cfg(test)]
            {
                let d =
                    std::env::temp_dir().join(format!("ccflash-test-share-{}", std::process::id()));
                let _ = std::fs::create_dir_all(&d);
                d
            }
            #[cfg(not(test))]
            {
                default_share_dir()
            }
        })
    })
}

pub fn share_dir() -> PathBuf {
    share_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// 更换共享目录(与 PyQt 版一致: 运行中锁定, 停止后下次启动生效); 同步持久化选择
pub(crate) fn set_share_dir(p: PathBuf) -> std::io::Result<()> {
    let mut live = share_slot().lock().unwrap_or_else(|e| e.into_inner());
    persist_then_set(&mut *live, p, |path| {
        // 回载读取 UTF-8 并 trim；不能把重启后会指向别处的路径报告为成功。
        let text = path.to_str().filter(|s| s.trim() == *s).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "目录路径无法无损保存")
        })?;
        write_secret_atomic(&share_pref_file(), text.as_bytes())
    })?;
    drop(live);
    // 换目录后旧票据按同名可能解析到新目录的文件, 必须全部作废
    clear_share_tickets();
    Ok(())
}

pub(crate) fn persist_then_set<T>(
    live: &mut T,
    next: T,
    persist: impl FnOnce(&T) -> std::io::Result<()>,
) -> std::io::Result<()> {
    persist(&next)?;
    *live = next;
    Ok(())
}


/// 服务启停持久化审计(12-30 大厂标准差距落地): 复用 share 域 AuditRing 持久化
/// 基础设施, 独立 jsonl 文件——服务生命周期可追溯(排查问题有据可查)。
pub(crate) fn service_audit() -> &'static std::sync::Mutex<crate::share::audit::AuditRing> {
    static AUDIT: std::sync::OnceLock<std::sync::Mutex<crate::share::audit::AuditRing>> =
        std::sync::OnceLock::new();
    AUDIT.get_or_init(|| {
        let path = if cfg!(test) {
            std::env::temp_dir().join(format!("ccflash-server-audit-{}.jsonl", std::process::id()))
        } else {
            crate::server::port_pref_file().with_file_name("server-audit-v1.jsonl")
        };
        std::sync::Mutex::new(crate::share::audit::AuditRing::persistent(path))
    })
}

pub(crate) fn audit_service_event(action: &str, detail: String) {
    service_audit()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .record("server", action, "ok", detail);
}

pub fn is_running() -> bool {
    running_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some()
}

/// 调系统默认程序打开文件/目录/URL(macOS: open / Windows: start / Linux: xdg-open)
pub fn open_with_system(target: &str) -> Result<(), String> {
    // iOS 沙箱禁止 spawn 外部进程: 旧 cfg 会落到 xdg-open 分支必然失败。
    // 明确报错, 前端据此走"复制链接, 请在浏览器中打开"的兜底路径
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = target;
        return Err("移动壳请通过 opener 打开链接；本地文件请复制到共享目录后下载".into());
    }
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(target);
        c
    };
    // Windows: 绝不经过 cmd shell —— cmd 会把 & | ^ 等解释为命令分隔符/转义符,
    // 且 Rust 对参数的 \" 转义 cmd 并不认(引号包裹防不住), 聊天链接/文件名可注入命令。
    // URL 走 rundll32 的 FileProtocolHandler, 文件/目录走 explorer, 均为直接参数传递无 shell 解析。
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let is_url = target.starts_with("http://")
            || target.starts_with("https://")
            || target.starts_with("ms-settings:");
        if is_url {
            let mut c = std::process::Command::new("rundll32");
            c.arg("url.dll,FileProtocolHandler").arg(target);
            c
        } else {
            let mut c = std::process::Command::new("explorer");
            c.arg(target);
            c
        }
    };
    // (iOS 已在函数开头 return; 这里把它从 xdg-open 分支排除只是避免编译不可达代码)
    #[cfg(not(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "android",
        target_os = "ios"
    )))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(target);
        c
    };
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        // open/xdg-open 都是短命启动器: 立即后台 wait 回收, 否则每次打开文件
        // 都在托盘常驻进程下留一个僵尸子进程
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

/// 打开本地文件/目录(路径必须存在)
/// Windows canonicalize 返回 `\\?\` verbatim 形态, explorer 对它的兼容性差:
/// 只在交给系统程序/展示时剥掉, 内部安全校验仍用 canonical 路径。
pub(crate) fn strip_verbatim(path: &str) -> String {
    #[cfg(windows)]
    {
        if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = path.strip_prefix(r"\\?\") {
            return rest.to_string();
        }
    }
    path.to_string()
}

pub fn open_path(path: &str) -> Result<(), String> {
    if !Path::new(path).exists() {
        return Err(format!("路径不存在: {path}"));
    }
    open_with_system(&strip_verbatim(path))
}

/// 本机局域网 IP(UDP connect 探测, 不发包; 失败回退 127.0.0.1)
pub fn lan_ip() -> String {
    // 旧实现只做一次 UDP connect 探测(源地址由默认路由决定): 开 VPN/TUN/双网卡的机器
    // 会拿到隧道地址(如 10.8.0.2), 二维码手机扫码必失败; IPv6-only 则静默回落 127.0.0.1。
    // 现改为枚举真实网卡: 隧道类接口(utun/tun/tap/wg/ppp/bridge/vEthernet)一律排除,
    // 优先 RFC1918 私网地址; 默认路由探测结果若落在真实网卡上则优先它(双网卡场景准头)
    let probe = UdpSocket::bind("0.0.0.0:0")
        .ok()
        .and_then(|s| {
            s.connect("10.255.255.255:1").ok()?;
            s.local_addr().ok()
        })
        .map(|a| a.ip().to_string());
    // 隧道/虚拟网卡: 前缀 + 包含式关键词双保险。Windows 的适配器名是友好名
    // ("VirtualBox Host-Only Network"/"WireGuard Tunnel"/"ZeroTier One"), 只按前缀会漏,
    // 一旦枚举顺序靠前就会把二维码指向手机不可达的虚拟地址。
    const TUNNEL_PREFIXES: &[&str] = &[
        "utun",
        "tun",
        "tap",
        "wg",
        "ppp",
        "ipsec",
        "awdl",
        "llw",
        "vethernet",
        "docker",
        "vmnet",
        "virbr",
        "tailscale",
        "zerotier",
        "zt",
        "wireguard",
        "vboxnet",
        "ham",
        "br-",
        "cni",
        "flannel",
        "kube",
        "orbstack",
        "colima",
        "lima",
        "multipass",
    ];
    const VIRTUAL_KEYWORDS: &[&str] = &[
        "virtualbox",
        "vmware",
        "hyper-v",
        "tailscale",
        "zerotier",
        "wireguard",
        "openvpn",
        "hamachi",
        "wsl",
        "docker",
        "veth",
        "virtual adapter",
    ];
    let is_tunnel = |name: &str| {
        let n = name.to_ascii_lowercase();
        TUNNEL_PREFIXES.iter().any(|p| n.starts_with(p))
            || VIRTUAL_KEYWORDS.iter().any(|k| n.contains(k))
    };
    // bridge*(macOS 互联网共享/热点)不硬过滤: 手机直连 Mac 热点时唯一可达地址就是它,
    // 但普通场景它只是冗余 —— 降为末位候选(真实网卡/探测都失效时才取)
    let is_bridge = |name: &str| name.to_ascii_lowercase().starts_with("bridge");
    let is_cgnat = |ip: &std::net::Ipv4Addr| {
        // 100.64.0.0/10: 运营商级 NAT / Tailscale 等, 不作为首选局域网地址
        let o = ip.octets();
        o[0] == 100 && (o[1] & 0xc0) == 0x40
    };
    let mut private: Vec<String> = Vec::new();
    let mut cgnat: Vec<String> = Vec::new();
    let mut other: Vec<String> = Vec::new();
    let mut linklocal: Vec<String> = Vec::new();
    let mut v6_ula: Vec<String> = Vec::new();
    let mut v6_global: Vec<String> = Vec::new();
    let mut bridge_last: Option<String> = None;
    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            if is_tunnel(&iface.name) {
                continue;
            }
            match iface.addr {
                if_addrs::IfAddr::V4(v4) => {
                    if v4.ip.is_loopback() {
                        continue;
                    }
                    let s = v4.ip.to_string();
                    if is_bridge(&iface.name) {
                        if bridge_last.is_none() {
                            bridge_last = Some(s);
                        }
                    } else if v4.ip.is_link_local() {
                        // 169.254/16: 只有在没有更好地址时才用(直连网线等)
                        if !linklocal.contains(&s) {
                            linklocal.push(s);
                        }
                    } else if v4.ip.is_private() {
                        if !private.contains(&s) {
                            private.push(s);
                        }
                    } else if is_cgnat(&v4.ip) {
                        if !cgnat.contains(&s) {
                            cgnat.push(s);
                        }
                    } else if !other.contains(&s) {
                        other.push(s);
                    }
                }
                if_addrs::IfAddr::V6(v6) => {
                    // 链路本地(fe80::/10)需要 %网卡 作用域, 跨设备 URL 不可达, 跳过;
                    // 优先 ULA(fc00::/7), 其次全局 IPv6。IPv6-only 网络至少能出可打开的二维码。
                    let ip = v6.ip;
                    if ip.is_loopback() || (ip.segments()[0] & 0xffc0) == 0xfe80 {
                        continue;
                    }
                    let s = ip.to_string();
                    if (ip.segments()[0] & 0xfe00) == 0xfc00 {
                        if !v6_ula.contains(&s) {
                            v6_ula.push(s);
                        }
                    } else if !v6_global.contains(&s) {
                        v6_global.push(s);
                    }
                }
            }
        }
    }
    // 默认路由探测结果落在真实网卡的私网地址上 → 直接用(双网卡时最准)
    if let Some(p) = &probe {
        if private.iter().any(|x| x == p) {
            return p.clone();
        }
    }
    if let Some(first) = private.first() {
        return first.clone();
    }
    if let Some(first) = cgnat.first() {
        return first.clone();
    }
    if let Some(first) = other.first() {
        return first.clone();
    }
    if let Some(b) = bridge_last {
        return b; // macOS 互联网共享场景: 手机直连热点时唯一可达地址
    }
    if let Some(first) = linklocal.first() {
        return first.clone();
    }
    if let Some(first) = v6_ula.first() {
        return first.clone();
    }
    if let Some(first) = v6_global.first() {
        return first.clone();
    }
    // 全部失败才回落探测值/回环(此时二维码应配合 UI 提示"未检测到局域网地址")
    probe.unwrap_or_else(|| "127.0.0.1".into())
}
