//! 设备发现: 附近设备表 + 发现增强(分级发现/确认制回拨) + 手动地址簿
//! 从 server.rs 拆出(P0 结构手术); 经 `use super::*` 回接 server 作用域,
//! crate 内路径 `crate::server::<item>` 由 server.rs 的 `pub use` 重导出保持不变。

use super::*;

// ---------------------------------------------------------------- //
// 附近设备(最小实现): 已连接/最近活跃的局域网设备, 供网页端与桌面端展示
// 不引入 UDP/mDNS, 复用现有 HTTP/WS; 浏览器端仍以扫码/手动地址作为入口兜底
// ---------------------------------------------------------------- //

// 对方每 3s 宣告一次; 设备离线后仍显示 1 分钟(DEVICE_TTL_SECS=60s)才从列表移除,
// 覆盖短暂丢包/休眠。前端在线态另有 12s 宽限(PEER_ONLINE_GRACE_SECS),
// 避免在线判活与 3s 轮询之间出现状态抖动。
/// 设备条目 TTL: 在线判活由 PEER_ONLINE_GRACE_SECS(12s) 决定, 本值只决定
/// "离线后仍显示多久" —— 离线 1 分钟后从附近设备列表移除(2026-12-21 用户要求, 原 180s)。
pub(crate) const DEVICE_TTL_SECS: f64 = 60.0;

#[derive(Clone, Serialize, Debug)]
pub struct DeviceInfo {
    pub id: String,
    /// 对端发现协议版本(报文 v 字段; 旧版本缺省 0)。不下发前端, 仅供演进判断。
    #[serde(skip_serializing, default)]
    pub proto_v: u32,
    pub ip: String,
    pub port: u16,
    pub nickname: String,
    pub platform: String,
    /// announce caps 字段(旧版空缺省): "remote" 表示该设备支持远程控制(同一 HTTP 服务端口)。
    #[serde(default)]
    pub caps: Vec<String>,
    pub busy: bool,
    pub last_seen: f64,
    /// 发现报文里的会话令牌: bye 必须带回同一令牌才允许移除设备。
    /// 令牌随 announce 明文广播，能防住无嗅探能力的盲伪造，但不构成强认证；
    /// 不序列化给前端，避免无意义地下发。
    #[serde(skip_serializing, default)]
    pub token: String,
    /// 出站可达性(确认制): 登记后由本机向对方 `/api/devices` 发一次轻量 HTTP
    /// 探测。None=未测/不适用(IPv6 link-local), Some(true)=能连, Some(false)=听到宣告
    /// 但 TCP 连不上(对方防火墙/安全模式/单向组播过滤)。前端据此把设备标为
    /// "不可达"并禁用发送, 不再出现"列表里有、点发送失败"。
    #[serde(default)]
    pub reachable: Option<bool>,
    /// 可达性上次检测时间(进程单调秒), 不下发; 60s 内不重复探测同一地址。
    #[serde(skip_serializing, default)]
    pub reach_checked_at: f64,
}

#[derive(Deserialize)]
pub(crate) struct HelloIn {
    nickname: Option<String>,
}

/// 附近设备只来自 UDP 多播发现(带真实监听端口)。浏览器客户端没有自己的
/// 监听端口, 无法接收点对点投递 —— 之前把它们登记成 `ip:服务端端口`,
/// 用户点击"发送"必然连到不存在的服务, 现只保留本机昵称上报。
pub(crate) const DISCOVERY_PEERS_MAX: usize = 64;

// 真正的局域网多播发现: 桌面实例每 5s 向 239.255.42.99:53318 广播自身,
// 同时监听其他实例; 浏览器/手机无法主动多播, 仍复用 HTTP hello 上报。
pub(crate) const DISCOVERY_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 42, 99);
/// IPv6 link-local 多播组(自定义 group id, ff02::/16 内有效)
pub(crate) const DISCOVERY_GROUP_V6: std::net::Ipv6Addr =
    std::net::Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 0xccf1);
pub(crate) const DISCOVERY_PORT: u16 = 53318;
/// 发现端口顺延范围: 53318 被占用时依次尝试后续端口; 发送端向整个范围广播,
/// 因此不同实例即使因冲突落在不同端口也能互相发现。
pub(crate) const DISCOVERY_PORT_LAST: u16 = 53321;
pub(crate) const DISCOVERY_APP: &str = "ccflash";
pub(crate) static DISCOVERY_ACTIVE_PORT: AtomicU16 = AtomicU16::new(0);
pub(crate) fn discovery_active_port() -> u16 {
    match DISCOVERY_ACTIVE_PORT.load(Ordering::Relaxed) {
        0 => DISCOVERY_PORT,
        p => p,
    }
}

pub(crate) fn multicast_peers() -> &'static Mutex<HashMap<String, DeviceInfo>> {
    static PEERS: OnceLock<Mutex<HashMap<String, DeviceInfo>>> = OnceLock::new();
    PEERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 只有"id 相同且来源确实是本机"才算自己的回环包。两台机器如果复制了同一份
/// discovery-id(整机镜像/克隆配置), 仅凭 id 相同会互相忽略; 此时来源 IP 不是本机,
/// 必须按正常设备处理。
pub(crate) fn is_self_discovery_packet(id: Option<&str>, src_ip: std::net::IpAddr) -> bool {
    id == Some(discovery_id()) && is_local_source(src_ip)
}

/// 本次安装的发现身份令牌: announce 携带, bye/TOFU 迁移必须匹配。
/// 持久化到 app_config_dir/discovery-token: 跨 IP 迁移要求 token 一致后,
/// 进程重启/换 Wi-Fi 不能靠 90 秒静默绕过绑定(2026-12-03 深查 P1)。
/// 旧版本没有该文件时生成一次并落盘; 空令牌按旧版兼容(仅同 IP 轮换放行)。
pub(crate) fn discovery_token() -> &'static str {
    static TOKEN: OnceLock<String> = OnceLock::new();
    TOKEN.get_or_init(|| {
        let file = if cfg!(test) {
            None
        } else {
            ui_pref_dir().map(|d| d.join("discovery-token"))
        };
        if let Some(p) = &file {
            // 读失败区分类别: NotFound=首次运行正常重生成; 其他错误(网络 home 未挂载/
            // 权限抖动)保留旧文件并按内存值运行 —— token 是绑定信任锚, 无脑覆盖会击穿
            // 全部对端的 (id, ip, token) 绑定(2026-12-03 修复目标的回归面)
            match std::fs::read_to_string(p) {
                Ok(s) => {
                    let t = s.trim().to_string();
                    if t.len() == 16
                        && t.bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                    {
                        return t;
                    }
                }
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    eprintln!("[discovery] token 文件读取失败(保留内存值, 不覆盖): {e}");
                    let mut bytes = [0u8; 8];
                    fill_random(&mut bytes);
                    return bytes.iter().map(|b| format!("{b:02x}")).collect();
                }
                _ => {}
            }
        }
        let mut bytes = [0u8; 8];
        fill_random(&mut bytes);
        let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        if let Some(p) = &file {
            let _ = write_secret_atomic(p, token.as_bytes());
        }
        token
    })
}

pub(crate) fn discovery_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        // 持久化到 app_config_dir/discovery-id: 设备重启后 id 不变,
        // 其他端的收藏不会丢, 列表也不会出现"同一台设备两个条目"。
        // 测试不落盘, 避免污染真实用户配置。
        let file = if cfg!(test) {
            None
        } else {
            ui_pref_dir().map(|d| d.join("discovery-id"))
        };
        if let Some(p) = &file {
            match std::fs::read_to_string(p) {
                Ok(s) => {
                    let t = s.trim().to_string();
                    if t.len() == 16
                        && t.bytes()
                            .all(|x| x.is_ascii_hexdigit() && !x.is_ascii_uppercase())
                    {
                        return t;
                    }
                }
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    eprintln!("[discovery] id 文件读取失败(保留内存值, 不覆盖): {e}");
                    let mut b = [0u8; 8];
                    fill_random(&mut b);
                    return b.iter().map(|x| format!("{x:02x}")).collect();
                }
                _ => {}
            }
        }
        let mut b = [0u8; 8];
        fill_random(&mut b);
        let id: String = b.iter().map(|x| format!("{x:02x}")).collect();
        if let Some(p) = &file {
            // 原子写(内部自带 create_dir_all): 半截文件会让重启后读到非 16hex 而重新生成
            // id, 对端 TOFU 绑定/收藏对不上号, 设备列表出现"同一台设备两个条目"
            let _ = crate::server::commands::write_secret_atomic(p, id.as_bytes());
        }
        id
    })
}

/// 最近发现过的设备 IP(最多 32): 多播被企业/路由器过滤时, 启动和手动刷新
/// 会直接向这些地址发单播 probe, 不再依赖组播能否通过。
pub(crate) fn peer_cache_file() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    ui_pref_dir().map(|d| d.join("peer-cache.json"))
}

pub(crate) fn peer_cache() -> &'static Mutex<Vec<String>> {
    static CACHE: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let saved = peer_cache_file()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
            .unwrap_or_default();
        Mutex::new(
            saved
                .into_iter()
                .filter(|s| is_lan_peer_str(s.trim()))
                .take(32)
                .collect(),
        )
    })
}

pub(crate) fn cached_peer_ips() -> Vec<String> {
    peer_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub(crate) fn remember_peer_ip(ip: &str) {
    let ip = ip.trim();
    if ip.is_empty() {
        return;
    }
    let mut cache = peer_cache().lock().unwrap_or_else(|e| e.into_inner());
    if cache.iter().any(|x| x == ip) {
        return;
    }
    cache.push(ip.to_string());
    if cache.len() > 32 {
        cache.remove(0);
    }
    drop(cache);
    // 收包线程绝不做 fsync: 33 个伪造源轮换时旧实现每包建临时文件+sync_all,
    // 能把 UDP 线程和磁盘队列同时打满。改为后台合并写。
    schedule_peer_cache_save();
}

/// 设备昵称持久化(IP → 昵称/平台/端口): 重启后设备列表不消失, 等对端宣告后自动上线。
/// 与 peer-bindings(安全绑定)分开存储, 不含 token 等安全字段。
pub(crate) fn device_nickname_file() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    ui_pref_dir().map(|d| d.join("device-nicknames.json"))
}

/// 设备昵称缓存条目。落盘为 4 元组 [nickname, platform, port, seen_at];
/// 旧版是 3 元组 [nickname, platform, port], 反序列化两种形态都接受(升级不丢缓存)。
#[derive(Clone)]
pub(crate) struct NickEntry {
    nickname: String,
    platform: String,
    port: u16,
    /// 最近一次有效宣告的时间(本进程内存值, 心跳也会刷新); 供容量 LRU 淘汰用
    seen_at: f64,
}

impl serde::Serialize for NickEntry {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        (&self.nickname, &self.platform, self.port, self.seen_at).serialize(s)
    }
}

impl<'de> serde::Deserialize<'de> for NickEntry {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Raw {
            V3((String, String, u16)),
            V4((String, String, u16, f64)),
        }
        Ok(match Raw::deserialize(d)? {
            Raw::V3((nickname, platform, port)) => NickEntry {
                nickname,
                platform,
                port,
                seen_at: 0.0,
            },
            Raw::V4((nickname, platform, port, seen_at)) => NickEntry {
                nickname,
                platform,
                port,
                seen_at,
            },
        })
    }
}

/// key = IP, val = 昵称/平台/端口/最近登记时间
pub(crate) type DeviceNickMap = HashMap<String, NickEntry>;

pub(crate) fn device_nicknames() -> &'static Mutex<DeviceNickMap> {
    static M: OnceLock<Mutex<DeviceNickMap>> = OnceLock::new();
    M.get_or_init(|| {
        let saved = device_nickname_file()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<DeviceNickMap>(&s).ok())
            .unwrap_or_default();
        Mutex::new(saved)
    })
}

/// 记录/刷新一台设备的昵称缓存。每次有效宣告都调用(不仅首次):
/// seen_at 取"最近一次宣告", 容量淘汰按它做 LRU —— 活跃的真实设备永远排在
/// 伪造条目之后; 只有名称/平台/端口变化才触发落盘, 3s 心跳不会反复刷盘。
pub(crate) fn remember_device_nickname(ip: &str, nickname: &str, platform: &str, port: u16) {
    let now = now_f64();
    let mut changed = false;
    let mut m = device_nicknames().lock().unwrap_or_else(|e| e.into_inner());
    match m.get_mut(ip) {
        Some(e) => {
            if e.nickname != nickname || e.platform != platform || e.port != port {
                e.nickname = nickname.to_string();
                e.platform = platform.to_string();
                e.port = port;
                changed = true;
            }
            e.seen_at = now;
        }
        None => {
            m.insert(
                ip.to_string(),
                NickEntry {
                    nickname: nickname.to_string(),
                    platform: platform.to_string(),
                    port,
                    seen_at: now,
                },
            );
            changed = true;
        }
    }
    changed |= evict_oldest_nicknames(&mut m);
    drop(m);
    if changed {
        schedule_device_nickname_save();
    }
}

/// 容量淘汰(纯函数): 保持 ≤64 条, 每次移除 seen_at 最小的。返回是否发生淘汰。
/// 按"最久未宣告"而非字母序/插入序 —— 伪造宣告用大量源地址也挤不掉持续宣告的真实设备。
pub(crate) fn evict_oldest_nicknames(m: &mut DeviceNickMap) -> bool {
    let mut removed = false;
    while m.len() > 64 {
        let Some(oldest) = m
            .iter()
            .min_by(|a, b| a.1.seen_at.total_cmp(&b.1.seen_at))
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        m.remove(&oldest);
        removed = true;
    }
    removed
}

// ---- 三表持久化仲裁(2027-01-01 深检 P2): peer_bindings(TOFU 安全表)/peer_cache/
// device_nicknames 与 favorites/upload_results 同款 "快照+取号同临界区 + 专用保存锁 +
// seq 仲裁" —— 此前三表 PENDING 先清后写且 flush 直写无互斥, 退出/停服 flush 与合并
// 窗口调度写重叠时旧快照覆盖新快照(bindings 丢绑定 → 90s 抢注保护窗口静默重开) ----
macro_rules! seq_save_kit {
    ($saved:ident, $lock:ident) => {
        pub(crate) fn $saved() -> &'static std::sync::atomic::AtomicU64 {
            static SAVED: OnceLock<std::sync::atomic::AtomicU64> = OnceLock::new();
            SAVED.get_or_init(|| std::sync::atomic::AtomicU64::new(0))
        }
        pub(crate) fn $lock() -> &'static Mutex<()> {
            static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
            LOCK.get_or_init(|| Mutex::new(()))
        }
    };
}
pub(crate) fn persist_take_seq() -> u64 {
    static SEQ: OnceLock<std::sync::atomic::AtomicU64> = OnceLock::new();
    SEQ.get_or_init(|| std::sync::atomic::AtomicU64::new(0))
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        + 1
}
pub(crate) fn persist_write_locked(
    lock: &Mutex<()>,
    saved: &std::sync::atomic::AtomicU64,
    path: &std::path::Path,
    seq: u64,
    bytes: &[u8],
    warn: &str,
) {
    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
    if saved.load(std::sync::atomic::Ordering::SeqCst) >= seq {
        return; // 已有更新快照落盘, 旧快照直接丢弃
    }
    if let Err(e) = write_secret_atomic(path, bytes) {
        push_log_warn(format!("{warn}（{e}）"));
        return;
    }
    saved.store(seq, std::sync::atomic::Ordering::SeqCst);
}
seq_save_kit!(bindings_saved, bindings_write_lock);
seq_save_kit!(peer_cache_saved, peer_cache_write_lock);
seq_save_kit!(nickname_saved, nickname_write_lock);

pub(crate) fn schedule_device_nickname_save() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static PENDING: AtomicBool = AtomicBool::new(false);
    if PENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        PENDING.store(false, Ordering::SeqCst);
        let Some(path) = device_nickname_file() else {
            return;
        };
        // 锁内只序列化+取号(fsync 在锁外由仲裁写承担): 慢盘上持数据锁写盘会阻塞
        // UDP 收包线程的昵称登记
        let (seq, json) = {
            let m = device_nicknames().lock().unwrap_or_else(|e| e.into_inner());
            (persist_take_seq(), serde_json::to_vec(&*m).unwrap_or_default())
        };
        persist_write_locked(
            nickname_write_lock(),
            nickname_saved(),
            &path,
            seq,
            json.as_slice(),
            "设备昵称保存失败",
        );
    });
}

/// 重启时恢复上次在线设备(标记为离线): 用户打开 App 立即看到"上次有哪些设备",
/// 对端重新宣告后自动上线 —— 而不是从空白列表重新积累(离线占位按
/// DEVICE_TTL_SECS=60s 保留)。
/// 恢复占位的同名去重(纯函数): 按 (昵称,平台) 分组取 seen_at 最新的代表 IP。
/// 返回 (ip → 组键) 映射, 只有代表条目入表; 键不含端口 —— 重启换端口正是
/// 最常见的同名重复来源。纯函数便于单测(2026-12-23 深挖)。
fn dedup_restore_entries(
    m: &std::collections::HashMap<String, NickEntry>,
) -> std::collections::HashMap<(String, String), String> {
    let mut best: std::collections::HashMap<(String, String), (f64, String)> =
        std::collections::HashMap::new();
    for (ip, e) in m.iter() {
        let key = (normalize_nick_key(&e.nickname), e.platform.clone());
        match best.get(&key) {
            Some((best_at, _)) if *best_at >= e.seen_at => {}
            _ => {
                best.insert(key, (e.seen_at, ip.clone()));
            }
        }
    }
    best.into_iter()
        .map(|(key, (_, ip))| (key, ip))
        .collect()
}

/// 昵称归一键(深挖 2026-12-23): 同一台设备的昵称会因输入法/空格/大小写漂移出
/// 多种写法("Xiaomi 17 Pro Max-Q"/"Xiaomi17ProMax"/"Xiaomi 17Pro Max"), 归一后
/// 合并为一条; 真实宣告仍以实时条目出现, 不丢设备。
fn normalize_nick_key(nick: &str) -> String {
    nick.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase()
}

pub(crate) fn restore_cached_devices() {
    let m = device_nicknames().lock().unwrap_or_else(|e| e.into_inner());
    if m.is_empty() {
        return;
    }
    let now = now_f64();
    let mut peers = multicast_peers().lock().unwrap_or_else(|e| e.into_inner());
    // 同名同平台去重(2026-12-23 二次实锤: 注册表按 IP 累积, 同一台设备的
    // 历史 IP(DHCP/链路本地轮换/多接口/重启换端口)与同机测试实例会留下 N 条
    // 同名条目, 恢复占位逐 IP 展开即"启动冒出一串同名设备") —— 按 (昵称,平台)
    // 只保留 seen_at 最新的一条(键不含端口: 重启换端口正是最常见的重复来源;
    // 恢复占位只是"上次设备"提示, 被去重隐藏的设备一旦真实宣告仍以实时条目
    // 出现, 不丢设备)。纯函数提出以便单测。
    let dedup = dedup_restore_entries(&m);
    for (ip, e) in m.iter() {
        // 本机自身地址不恢复(2026-12-22 用户实锤: 注册表混入本机多接口/回环地址
        // 与同机测试实例的历史 IP, 启动即恢复出一串同名"CC Flash 电脑"占位)。
        // 注册表键可能带 IPv6 zone("fe80::1%lo0"), 先剥掉再判定。
        let bare_ip = ip.split('%').next().unwrap_or(ip);
        if let Ok(addr) = bare_ip.parse::<std::net::IpAddr>() {
            if is_local_source(addr) {
                continue;
            }
        }
        let key = (e.nickname.clone(), e.platform.clone());
        match dedup.get(&key) {
            // 只恢复去重后的代表条目(其余同名陈旧 IP 跳过)
            Some(best_ip) if best_ip == ip => {}
            _ => continue,
        }
        let id = format!("cache-{}", ip);
        let id2 = id.clone();
        peers.entry(id).or_insert_with(move || {
            crate::server::DeviceInfo {
                id: id2,
                ip: ip.clone(),
                port: e.port,
                nickname: e.nickname.clone(),
                platform: e.platform.clone(),
                caps: Vec::new(),
                busy: false,
                // 重启恢复的上次设备: 显示窗口 60 秒, 但在线态必须为离线 ——
                // 占位本质是"上次设备", 盖当前时间会让它伪装在线 12 秒误导用户
                // (2026-12-23 二次实锤: 启动截图一排绿点"在线")。宽限+1 秒即离线态。
                last_seen: now - (PEER_ONLINE_GRACE_SECS + 1.0),
                token: String::new(),
                reachable: None,
                reach_checked_at: 0.0,
                proto_v: 0,
            }
        });
    }
}

pub(crate) fn schedule_peer_cache_save() {
    use std::sync::atomic::AtomicBool;
    static PENDING: AtomicBool = AtomicBool::new(false);
    if PENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(5));
        PENDING.store(false, Ordering::SeqCst);
        let Some(path) = peer_cache_file() else {
            return;
        };
        let (seq, json) = {
            let c = peer_cache().lock().unwrap_or_else(|e| e.into_inner());
            match serde_json::to_vec(&*c) {
                Ok(v) => (persist_take_seq(), v),
                Err(_) => return,
            }
        };
        persist_write_locked(
            peer_cache_write_lock(),
            peer_cache_saved(),
            &path,
            seq,
            &json,
            "最近设备列表保存失败",
        );
    });
}

// ---------------------------------------------------------------- //
// 发现增强(参考 LocalSend 1.19): 分级发现 / 确认制回拨 / 手动地址簿 /
// 宣告三连发 / 发现日志。全部复用现有 UDP 探测与持久化机制, 不新增依赖。
// ---------------------------------------------------------------- //

/// 有效发现报文计数(新设备或已知设备续期都算): 分级发现的门控依据。
/// "本轮零确认" = 便宜路径(组播/广播/单播心跳)在这张网上可能不通, 才升级到网段扫描。
pub(crate) static DISCOVERY_CONFIRMATIONS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// 网段扫描最小间隔: 扫描是向 /24 内每台主机发 UDP probe, 不能跟随 3s 心跳狂发。
pub(crate) static DISCOVERY_LAST_SCAN_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
/// 自动全量扫描单飞: /16 一轮实测约 5 分钟, 手动刷新/启动/60s 兜底不能在扫描未结束时叠加。
pub(crate) static DISCOVERY_SCAN_RUNNING: AtomicBool = AtomicBool::new(false);
pub(crate) const DISCOVERY_SCAN_MIN_GAP_MS: u64 = 60_000;
/// 手动刷新(用户点按钮)的最小间隔: 比自动扫描短得多, 但不能为零 —— 接口在 PIN 未开时
/// 对局域网零认证, 不设间隔就是一台设备每秒往整段子网打上万 UDP 包的放大器(审查 P2-1)。
pub(crate) const DISCOVERY_SCAN_MANUAL_GAP_MS: u64 = 5_000;
/// 分级发现: 便宜路径发出后等这么久, 期间零确认才扫网段。
pub(crate) const DISCOVERY_SCAN_GRACE_MS: u64 = 1_000;
/// 一个进程最多同时探测的网段数(本机子网 + 历史设备所在 /24), 防止 peer-cache 被撑大后扫描爆炸。
pub(crate) const DISCOVERY_SCAN_MAX_NETS: usize = 8;

/// 回拨探测: 本机向对方 HTTP 服务发一个最小 GET, 证明出站可达。
/// 只要 TCP 连上并读到任意 HTTP/1.x 状态行就算可达(401/403 代表服务在跑只是要访问码)。
/// 不走 axum/reqwest: 手写 3 行 HTTP, 不新增依赖, 也不受系统代理影响。
pub(crate) fn probe_peer_reachable(ip: &str, port: u16) -> bool {
    let Some(addr) = parse_tcp_target(ip, port) else {
        return true; // IPv6 link-local 无 zone 等无法拨号: 不判死, 交给发送时校验
    };
    let Ok(mut sock) = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(1500))
    else {
        return false;
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(1500)));
    let _ = sock.set_write_timeout(Some(Duration::from_millis(1500)));
    let host = if ip.contains(':') {
        format!("[{ip}]")
    } else {
        ip.to_string()
    };
    let req = format!("GET /api/devices HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nUser-Agent: ccflash-reach\r\n\r\n");
    if sock.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 32];
    let mut n = 0;
    while n < 12 {
        match sock.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(_) => break,
        }
    }
    // "HTTP/1." 开头即对方 HTTP 服务应答
    buf.starts_with(b"HTTP/1.")
}

pub(crate) fn parse_tcp_target(ip: &str, port: u16) -> Option<std::net::SocketAddr> {
    let (host, zone) = ip.split_once('%').unwrap_or((ip, ""));
    if let Ok(v4) = host.parse::<Ipv4Addr>() {
        return Some(std::net::SocketAddr::new(std::net::IpAddr::V4(v4), port));
    }
    let Ok(v6) = host.parse::<std::net::Ipv6Addr>() else {
        return None;
    };
    if v6.is_unicast_link_local() {
        let idx = if zone.is_empty() {
            0
        } else {
            iface_index(zone).unwrap_or(0)
        };
        if idx == 0 {
            return None;
        }
        return Some(std::net::SocketAddr::V6(std::net::SocketAddrV6::new(
            v6, port, 0, idx,
        )));
    }
    Some(std::net::SocketAddr::V6(std::net::SocketAddrV6::new(
        v6, port, 0, 0,
    )))
}

/// 回拨并发上限: 伪造源/端口轮换最多占这么多 TCP 探测, 不再每包起线程。
pub(crate) const REACH_MAX_INFLIGHT: usize = 8;
pub(crate) static REACH_INFLIGHT: AtomicUsize = AtomicUsize::new(0);

pub(crate) struct ReachPermit;
impl Drop for ReachPermit {
    fn drop(&mut self) {
        REACH_INFLIGHT.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 回拨调度: 同一设备 60s 内只测一次; 结果写回设备表并即时推送在线态。
/// 时间戳在起线程前原子占位, 端口抖动不再绕过节流(2026-12-03 深查 P1)。
pub(crate) fn schedule_reach_check(id: String, ip: String, port: u16) {
    // 测试进程不向局域网发 TCP 回拨: ingest 单测用 192.168.x.x 假地址, 不应产生真实连接
    if cfg!(test) {
        return;
    }
    let Some(addr) = parse_tcp_target(&ip, port) else {
        return;
    };
    // 只回拨私网/链路本地: 伪造公网来源不能借本机做公网连接。
    if !is_lan_peer(addr.ip()) {
        return;
    }
    if REACH_INFLIGHT.fetch_add(1, Ordering::SeqCst) >= REACH_MAX_INFLIGHT {
        REACH_INFLIGHT.fetch_sub(1, Ordering::SeqCst);
        return;
    }
    let now = now_f64();
    let reserved = {
        let mut map = multicast_peers().lock().unwrap_or_else(|e| e.into_inner());
        let Some(d) = map.get_mut(&id) else {
            REACH_INFLIGHT.fetch_sub(1, Ordering::SeqCst);
            return;
        };
        if d.reach_checked_at > 0.0 && now - d.reach_checked_at < 60.0 {
            false
        } else {
            // 占位必须在 spawn 前: 旧实现等线程结束才写, 端口轮换可无限重开。
            d.reach_checked_at = now;
            true
        }
    };
    if !reserved {
        // 没有起线程, 归还全局配额(上面的 Some 分支若提前 return 也会 Drop 掉 permit 前手动减)。
        REACH_INFLIGHT.fetch_sub(1, Ordering::SeqCst);
        return;
    }
    let permit = ReachPermit;
    let probe_id = id.clone();
    let probe_ip = ip.clone();
    let spawned = std::thread::Builder::new()
        .name("ccflash-reach".into())
        .spawn(move || {
            let _permit = permit;
            let ok = probe_peer_reachable(&probe_ip, port);
            let alias = {
                let mut map = multicast_peers().lock().unwrap_or_else(|e| e.into_inner());
                let Some(d) = map.get_mut(&probe_id) else { return };
                d.reachable = Some(ok);
                d.nickname.clone()
            };
            discovery_log_push(
                if ok { "reachable" } else { "unreachable" },
                &probe_ip,
                &alias,
                if ok {
                    format!("回拨 {probe_ip}:{port} 成功，可发送")
                } else {
                    format!("回拨 {probe_ip}:{port} 失败：能听到它但连不上（对方防火墙/安全模式/单向过滤）")
                },
            );
            if !ok && log_admit(addr.ip()) {
                push_log_warn(format!(
                    "设备 {alias} ({probe_ip}:{port}) 可听到宣告但无法连接，请检查对方防火墙或安全模式"
                ));
            }
            schedule_devices_presence();
        });
    if spawned.is_err() {
        // 线程创建失败(资源耗尽): 复位时间戳让下一包重试, 且不能留 in-flight 计数。
        // permit 已被失败的 spawn 丢弃, 计数已归还。
        if let Some(d) = multicast_peers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&id)
        {
            d.reach_checked_at = 0.0;
        }
    }
}

/// 发现日志(环形 200 条): 按时间记录首次发现/地址变化/回拨结果/网段扫描/手动动作,
/// 随 /api/devices 下发给诊断弹窗, 跨子网/防火墙问题不用抓包就能看懂哪一步不通。
#[derive(Clone, Serialize)]
pub(crate) struct DiscoveryLog {
    ts: f64,
    kind: &'static str,
    ip: String,
    alias: String,
    msg: String,
}
pub(crate) fn discovery_log() -> &'static Mutex<std::collections::VecDeque<DiscoveryLog>> {
    static L: OnceLock<Mutex<std::collections::VecDeque<DiscoveryLog>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(std::collections::VecDeque::new()))
}
pub(crate) fn discovery_log_push(kind: &'static str, ip: &str, alias: &str, msg: String) {
    if cfg!(test) {
        return;
    }
    let mut q = discovery_log().lock().unwrap_or_else(|e| e.into_inner());
    if q.len() >= 200 {
        q.pop_front();
    }
    q.push_back(DiscoveryLog {
        ts: now_f64(),
        kind,
        ip: ip.to_string(),
        alias: alias.to_string(),
        msg,
    });
}
pub(crate) fn discovery_log_json(limit: usize) -> Vec<serde_json::Value> {
    let q = discovery_log().lock().unwrap_or_else(|e| e.into_inner());
    q.iter().rev().take(limit).map(|l| {
        serde_json::json!({ "ts": l.ts, "kind": l.kind, "ip": l.ip, "alias": l.alias, "msg": l.msg })
    }).collect()
}

/// 手动地址簿(参考 LocalSend Favorites): 用户添加过的 ip:port 永久进入单播探测目标,
/// 跨子网/组播被过滤时也能自动出现。与 peer-cache 的区别: 不受 32 条上限和淘汰影响,
/// 端口按用户指定(默认 1688), 由本机控制接口维护。
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct FavoriteAddr {
    pub(crate) ip: String,
    #[serde(default = "default_peer_port")]
    pub(crate) port: u16,
    #[serde(default)]
    nickname: String,
}
pub(crate) fn default_peer_port() -> u16 {
    DEFAULT_PORT
}
pub(crate) const FAVORITES_MAX: usize = 32;
pub(crate) fn favorites_file() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    ui_pref_dir().map(|d| d.join("favorites.json"))
}
pub(crate) fn favorites() -> &'static Mutex<Vec<FavoriteAddr>> {
    static F: OnceLock<Mutex<Vec<FavoriteAddr>>> = OnceLock::new();
    F.get_or_init(|| {
        let saved = favorites_file()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<Vec<FavoriteAddr>>(&s).ok())
            .unwrap_or_default();
        Mutex::new(
            saved
                .into_iter()
                .filter(|f| is_lan_peer_str(&f.ip))
                .take(FAVORITES_MAX)
                .collect(),
        )
    })
}
pub(crate) fn is_lan_peer_str(ip: &str) -> bool {
    ip.split_once('%')
        .map(|(h, _)| h)
        .unwrap_or(ip)
        .parse::<std::net::IpAddr>()
        .is_ok_and(is_lan_peer)
}
/// 地址簿落盘: 300ms 合并 + 最新快照 + 保存锁。
/// 旧实现每次调用都 spawn 一个写线程: 连续收藏 N 次会 N 个线程并发 rename,
/// 旧快照可能最后落盘覆盖新状态; 与 flush_persistents 也无互斥(第二轮深检 P3)。
fn fav_write_lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}
/// 序号: flush 与 300ms 调度线程并发时, 旧快照不得覆盖新状态(第三轮深检 P3)。
fn fav_seq() -> &'static std::sync::atomic::AtomicU64 {
    static S: OnceLock<std::sync::atomic::AtomicU64> = OnceLock::new();
    S.get_or_init(|| std::sync::atomic::AtomicU64::new(0))
}
fn fav_saved() -> &'static std::sync::atomic::AtomicU64 {
    static S: OnceLock<std::sync::atomic::AtomicU64> = OnceLock::new();
    S.get_or_init(|| std::sync::atomic::AtomicU64::new(0))
}
/// 待写快照(序号, JSON)。序号用于 flush 与调度线程的顺序仲裁。
type FavPending = Option<(u64, Vec<u8>)>;
fn fav_pending() -> &'static Mutex<FavPending> {
    static P: OnceLock<Mutex<FavPending>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(None))
}
fn fav_write_locked(path: &Path, seq: u64, json: &[u8]) {
    let _g = fav_write_lock().lock().unwrap_or_else(|e| e.into_inner());
    if fav_saved().load(std::sync::atomic::Ordering::SeqCst) >= seq {
        return; // 已有更新快照落盘, 旧快照直接丢弃
    }
    if let Err(e) = write_secret_atomic(path, json) {
        // 持久化失败必须回报: 否则收藏在重启后静默丢失(第三轮终局 P3)
        push_log_warn(format!("地址簿保存失败，重启后需重新添加（{e}）"));
        return;
    }
    fav_saved().store(seq, std::sync::atomic::Ordering::SeqCst);
}
pub(crate) fn favorites_save() {
    let json = {
        let f = favorites().lock().unwrap_or_else(|e| e.into_inner());
        match serde_json::to_vec(&*f) {
            Ok(v) => v,
            Err(_) => return,
        }
    };
    let seq = fav_seq().fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    *fav_pending().lock().unwrap_or_else(|e| e.into_inner()) = Some((seq, json));
    static SCHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if SCHED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return; // 已有调度: 本次只更新待写快照
    }
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        // take 与 SCHED 复位必须在同一临界区内, 否则并发 favorites_save 的新快照
        // 可能只留在内存无人调度(lost-wakeup, 第二轮终局 P3)
        let last = {
            let mut g = fav_pending().lock().unwrap_or_else(|e| e.into_inner());
            SCHED.store(false, std::sync::atomic::Ordering::SeqCst);
            g.take()
        };
        let (Some((seq, json)), Some(path)) = (last, favorites_file()) else {
            return;
        };
        fav_write_locked(&path, seq, &json);
    });
}
/// flush 专用: 同步写出当前快照(与调度线程共享写锁+序号, 新快照优先)
pub(crate) fn favorites_flush_now() {
    let json = {
        let f = favorites().lock().unwrap_or_else(|e| e.into_inner());
        serde_json::to_vec(&*f).ok()
    };
    let seq = fav_seq().fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    *fav_pending().lock().unwrap_or_else(|e| e.into_inner()) = None;
    if let (Some(json), Some(path)) = (json, favorites_file()) {
        fav_write_locked(&path, seq, &json);
    }
}
/// 地址簿里的目标(原始 ip, 可带 %zone), 作为单播探测/心跳/网段推断的额外来源。
pub(crate) fn favorite_ips() -> Vec<String> {
    favorites()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|f| f.ip.clone())
        .collect()
}
/// 短代码 → 候选地址: 对本机每个 /24 前缀拼上末段数字(参考 LocalSend hashtag)。
/// 把发现到的局域网 ip:port 规范成 HTTP 根地址(供远程设备页探测指纹/连接);
/// 非局域网地址(公网/组播/未指定)返回 None。
pub(crate) fn direct_lan_peer_url(ip: &str, port: u16) -> Option<String> {
    if port == 0 {
        return None;
    }
    let bare = ip.split('%').next().unwrap_or(ip);
    let addr: std::net::IpAddr = bare.parse().ok()?;
    let direct = match addr {
        std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.is_loopback(),
        std::net::IpAddr::V6(v6) => {
            v6.is_unique_local() || v6.is_unicast_link_local() || v6.is_loopback()
        }
    };
    direct.then(|| format!("http://{}", std::net::SocketAddr::new(addr, port)))
}

pub(crate) fn short_code_targets(code: &str) -> Vec<Ipv4Addr> {
    let Ok(last) = code.parse::<u8>() else {
        return vec![];
    };
    if last == 0 || last == 255 {
        return vec![];
    }
    let mut out: Vec<Ipv4Addr> = Vec::new();
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return out;
    };
    for it in ifaces {
        if discovery_iface_skipped(&it.name) {
            continue;
        }
        let if_addrs::IfAddr::V4(v4) = it.addr else {
            continue;
        };
        if v4.ip.is_loopback() || v4.ip.is_link_local() || !is_lan_peer(std::net::IpAddr::V4(v4.ip))
        {
            continue;
        }
        let o = v4.ip.octets();
        let cand = Ipv4Addr::new(o[0], o[1], o[2], last);
        if cand != v4.ip && !out.contains(&cand) {
            out.push(cand);
        }
    }
    out
}

/// 宣告三连发(参考 LocalSend announce burst): 单个 UDP 包易丢, 刚入网的手机也可能
/// 还没准备好收。启动/手动刷新/重新入组时立即+500ms+2000ms 各发一份; 常规 3s 心跳仍单发。
pub(crate) fn announce_burst() {
    send_discovery_announce();
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(500));
        send_discovery_announce();
        std::thread::sleep(Duration::from_millis(1500));
        send_discovery_announce();
    });
}

/// 自动推断要扫的网段(默认任意 CIDR, 不需要用户配置):
/// 1. 本机每块局域网网卡的真实子网(地址数 >1024 时只扫**本机 IP 所在** /24);
/// 2. peer-cache 与地址簿里历史设备 IP 所在的 /24 —— 跨子网时手机曾单播进来过一次,
///    之后就能被主动扫到。两类去重, 最多 8 段。返回 (起始, 结束, 本机在该网段的 IP)。
pub(crate) fn discovery_scan_ranges() -> Vec<(Ipv4Addr, Ipv4Addr, Ipv4Addr)> {
    // (network, mask, anchor): anchor 是推导该网段时用的具体 IP(本机 IP 或历史设备 IP),
    // 大网段截 /24 时必须以它为锚点, 否则 /22 会固定扫网段起始的 /24 而漏掉本机所在的那段。
    let mut nets: Vec<(u32, u32, u32)> = Vec::new();
    let push_net = |nets: &mut Vec<(u32, u32, u32)>, network: u32, mask: u32, anchor: u32| {
        if !nets.iter().any(|(n, m, _)| *n == network && *m == mask) {
            nets.push((network, mask, anchor));
        }
    };
    let ifaces = if_addrs::get_if_addrs().unwrap_or_default();
    let self_ips: Vec<Ipv4Addr> = ifaces
        .iter()
        .filter_map(|i| match i.ip() {
            std::net::IpAddr::V4(v4) => Some(v4),
            std::net::IpAddr::V6(_) => None,
        })
        .collect();
    for it in ifaces {
        if discovery_iface_skipped(&it.name) {
            continue;
        }
        let if_addrs::IfAddr::V4(v4) = it.addr else {
            continue;
        };
        // 169.254.x.x(awdl/bridge 自分配地址)上不会有 CC Flash 设备, 扫它只是白发包
        if v4.ip.is_loopback()
            || v4.ip.is_link_local()
            || !is_lan_peer(std::net::IpAddr::V4(v4.ip))
            || v4.netmask.octets() == [0, 0, 0, 0]
        {
            continue;
        }
        // 默认全量扫描本机所在 /16: 覆盖同 LAN 的不同 VLAN/网段(如 10.161.118/119/248),
        // 不再要求用户手填 CIDR。真实掩码小于 /16 时也按 /16 扫; 大于 /16 时同样
        // 只扫所在的 /16, 避免误扫整个 /8。
        let ip = u32::from(v4.ip);
        push_net(&mut nets, ip & 0xffff_0000, 0xffff_0000, ip);
    }
    // 历史设备所在的 /24
    let mut hist: Vec<String> = cached_peer_ips();
    hist.extend(favorite_ips());
    for raw in hist {
        let Some(host) = raw
            .split_once('%')
            .map(|(h, _)| h)
            .unwrap_or(&raw)
            .parse::<Ipv4Addr>()
            .ok()
        else {
            continue;
        };
        if host.is_link_local() || !is_lan_peer(std::net::IpAddr::V4(host)) {
            continue;
        }
        push_net(
            &mut nets,
            u32::from(host) & 0xffff_ff00,
            0xffff_ff00,
            u32::from(host),
        );
    }
    nets.truncate(DISCOVERY_SCAN_MAX_NETS);
    let mut out = Vec::new();
    let mut seen: std::collections::HashSet<(u32, u32)> = std::collections::HashSet::new();
    let mut total: u64 = 0;
    for (network, mask, anchor) in nets {
        let Some((start, end)) = scan_range_for(network, mask, anchor) else {
            continue;
        };
        if !seen.insert((start, end)) {
            continue;
        }
        let hosts = (end.saturating_sub(start) as u64) + 1;
        if total.saturating_add(hosts) > DISCOVERY_SCAN_TOTAL_MAX_HOSTS {
            continue;
        }
        total = total.saturating_add(hosts);
        // 本机落在该范围内的 IP 作为第三元素, 扫描时跳过
        let me = self_ips
            .iter()
            .copied()
            .find(|ip| {
                let v = u32::from(*ip);
                v >= start && v <= end
            })
            .unwrap_or(Ipv4Addr::UNSPECIFIED);
        out.push((Ipv4Addr::from(start), Ipv4Addr::from(end), me));
    }
    out
}

/// 一个网段的实际扫描范围: 自动扫描默认传 /16 或历史 /24, 均按真实 host 范围完整扫描;
/// 只有 /8-/15 这类不会自动生成的超大段才兜底为锚点 /24, 避免误扫整个 /8。
pub(crate) fn scan_range_for(network: u32, mask: u32, anchor: u32) -> Option<(u32, u32)> {
    let ones = mask.count_ones();
    let (start, end) = if ones < 16 {
        // 未生成的 /8-/15 兜底仍按锚点 /24, 防止误扫超大网段
        let base = anchor & 0xffff_ff00;
        (base + 1, base + 254)
    } else {
        let bcast = network | !mask;
        (network.saturating_add(1), bcast.saturating_sub(1))
    };
    (end >= start).then_some((start, end))
}

/// 分级发现(参考 LocalSend discover_staged): 先走便宜路径(组播/广播/单播心跳, 调用方
/// 已经发过), 等 1s 看有没有任何确认; 零确认才升级到网段扫描。手动刷新不受门控与间隔限制。
pub(crate) fn scan_if_silent(manual: bool) {
    if cfg!(test) {
        return;
    }
    let snapshot = DISCOVERY_CONFIRMATIONS.load(Ordering::Relaxed);
    std::thread::spawn(move || {
        if !manual {
            std::thread::sleep(Duration::from_millis(DISCOVERY_SCAN_GRACE_MS));
            if DISCOVERY_CONFIRMATIONS.load(Ordering::Relaxed) != snapshot {
                return; // 便宜路径有效, 不扫
            }
        }
        let ranges = discovery_scan_ranges();
        if ranges.is_empty() {
            return;
        }
        // 自动扫描默认 /16 全量(约 6.5 万主机 × 4 个发现端口)。实测在真实
        // 企业网单轮约 5 分钟: 逐地址 sendto 的内核路由/邻居开销与端口数成正比,
        // 非阻塞只能避免卡死、不能把耗时降到 33s。若仍按 5 分钟间隔，无 CC Flash
        // 设备的网络会接近连续扫描、长期占满一核；大网段自动扫描间隔放大到 30 分钟，
        // 小网段(/24 等)仍保持 60s。手动刷新只跳过零确认门控，不跳过大网段间隔，
        // 用户主动点刷新仍可在上一轮单飞结束后立即再扫。
        let total_hosts: u64 = ranges
            .iter()
            .map(|(s, e, _)| (u32::from(*e).saturating_sub(u32::from(*s)) as u64) + 1)
            .sum();
        let gap = if manual {
            DISCOVERY_SCAN_MANUAL_GAP_MS
        } else if total_hosts > 1024 {
            1_800_000
        } else {
            DISCOVERY_SCAN_MIN_GAP_MS
        };
        if DISCOVERY_SCAN_RUNNING.swap(true, Ordering::SeqCst) {
            return;
        }
        struct ScanGuard;
        impl Drop for ScanGuard {
            fn drop(&mut self) {
                DISCOVERY_SCAN_RUNNING.store(false, Ordering::SeqCst);
            }
        }
        let _scan_guard = ScanGuard;
        let now = unix_ms();
        let mut last = DISCOVERY_LAST_SCAN_MS.load(Ordering::Relaxed);
        // 时钟回拨钳制(遍B低4): 回拨期间 saturating_sub 恒 0, 自动扫描被推迟到
        // 墙钟追上 gap(大网段最长 30 分钟不扫)。钳到 now 从当前重新起算。
        if now < last {
            let _ = DISCOVERY_LAST_SCAN_MS.compare_exchange(
                last,
                now,
                Ordering::SeqCst,
                Ordering::Relaxed,
            );
            last = now;
        }
        loop {
            if now.saturating_sub(last) < gap {
                return;
            }
            match DISCOVERY_LAST_SCAN_MS.compare_exchange(
                last,
                now,
                Ordering::SeqCst,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => last = actual,
            }
        }
        let desc: Vec<String> = ranges
            .iter()
            .map(|(s, _, _)| {
                let o = s.octets();
                format!("{}.{}.{}.{}", o[0], o[1], o[2], 0)
            })
            .collect();
        discovery_log_push(
            "scan",
            &desc.join(" "),
            "",
            format!(
                "便宜路径零确认，扫描 {} 个网段: {}",
                ranges.len(),
                desc.join(", ")
            ),
        );
        push_log(format!("附近设备零确认，自动扫描网段：{}", desc.join("、")));
        send_subnet_probes(&ranges);
    });
}
pub(crate) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct PeerBinding {
    ip: String,
    token: String,
    pub(crate) last_seen: f64,
}

/// 设备身份 TOFU 绑定: id -> 最近一次可信来源。
/// 发现 id 是明文广播的，仅靠内存 TTL(DEVICE_TTL_SECS=60s) 条目无法阻止"等条目过期后从攻击者 IP 抢注"。
/// 这里把绑定持久化，重启/过期后仍拒绝同一 id 从不同 IP 无条件迁移；
/// 彻底的身份认证仍需签名，但这条绑定把最常见的抢注路径关掉。
pub(crate) fn peer_bindings_file() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    ui_pref_dir().map(|d| d.join("peer-bindings.json"))
}

pub(crate) fn peer_bindings() -> &'static Mutex<HashMap<String, PeerBinding>> {
    static B: OnceLock<Mutex<HashMap<String, PeerBinding>>> = OnceLock::new();
    B.get_or_init(|| {
        let now = now_f64();
        let mut map = peer_bindings_file()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<HashMap<String, PeerBinding>>(&s).ok())
            .unwrap_or_default();
        // 24 小时未出现才遗忘: 足够挡住"等 60s 条目过期再抢注"的即时攻击,
        // 又不会让长期离线/换网设备永久留在黑名单。
        map.retain(|_, b| now - b.last_seen < 24.0 * 3600.0);
        if map.len() > PEER_BINDINGS_CAP {
            let mut pairs: Vec<(String, f64)> =
                map.iter().map(|(k, b)| (k.clone(), b.last_seen)).collect();
            pairs.sort_by(|a, b| b.1.total_cmp(&a.1));
            let keep: HashSet<String> = pairs.into_iter().take(512).map(|(k, _)| k).collect();
            map.retain(|k, _| keep.contains(k));
        }
        Mutex::new(map)
    })
}

pub(crate) fn schedule_peer_bindings_save() {
    use std::sync::atomic::AtomicBool;
    static PENDING: AtomicBool = AtomicBool::new(false);
    if PENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        // 合并写: 发现报文可能每 5s 一条, 不在收包线程做 fsync。
        std::thread::sleep(std::time::Duration::from_secs(3));
        PENDING.store(false, Ordering::SeqCst);
        let Some(path) = peer_bindings_file() else {
            return;
        };
        let (seq, json) = {
            let m = peer_bindings().lock().unwrap_or_else(|e| e.into_inner());
            match serde_json::to_vec(&*m) {
                Ok(v) => (persist_take_seq(), v),
                Err(_) => return,
            }
        };
        // TOFU 绑定表是安全机制: 写失败后重启即回空, 90s 抢注保护窗口静默重开, 必须留痕
        persist_write_locked(
            bindings_write_lock(),
            bindings_saved(),
            &path,
            seq,
            &json,
            "设备绑定记录保存失败，重启后身份保护将重置",
        );
    });
}

pub(crate) fn remember_peer_binding(id: &str, ip: &str, token: &str) {
    let mut m = peer_bindings().lock().unwrap_or_else(|e| e.into_inner());
    let now = now_f64();
    let changed = match m.get_mut(id) {
        Some(b) => {
            let changed = b.ip != ip || b.token != token;
            b.last_seen = now; // 在线期间持续刷新, 供换 IP 时的 stale 判断
            changed
        }
        None => true,
    };
    if changed {
        m.insert(
            id.to_string(),
            PeerBinding {
                ip: ip.to_string(),
                token: token.to_string(),
                last_seen: now,
            },
        );
        if m.len() > PEER_BINDINGS_CAP {
            // 先删 24h 陈旧; 仍超限(伪造源 UDP 造新 id)时按 last_seen 保最新 512 ——
            // 旧实现只做时间窗 retain, 无硬上限, 可被无界增长(N2-5)
            m.retain(|_, b| now - b.last_seen < 24.0 * 3600.0);
            if m.len() > PEER_BINDINGS_CAP {
                let mut top: Vec<(String, f64)> =
                    m.iter().map(|(k, b)| (k.clone(), b.last_seen)).collect();
                top.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
                top.truncate(512);
                let keep: std::collections::HashSet<String> =
                    top.into_iter().map(|(k, _)| k).collect();
                m.retain(|k, _| keep.contains(k));
            }
        }
    }
    // 心跳只刷新内存 last_seen; 每 5 分钟才落盘一次, 避免每包 fsync, 同时
    // 保证重启后绑定不会因为长时间未变更而显得"过期"。
    static LAST_SAVE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let last = LAST_SAVE.load(Ordering::Relaxed);
    let should_save = changed || (now - last as f64) >= 300.0;
    if should_save {
        LAST_SAVE.store(now as u64, Ordering::Relaxed);
        drop(m);
        schedule_peer_bindings_save();
    }
}

pub(crate) fn local_name_slot() -> &'static Mutex<String> {
    static NAME: OnceLock<Mutex<String>> = OnceLock::new();
    NAME.get_or_init(|| Mutex::new(String::new()))
}

pub(crate) fn set_local_name(name: &str) {
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    *local_name_slot().lock().unwrap_or_else(|e| e.into_inner()) = name.chars().take(24).collect();
}

pub(crate) fn local_name() -> String {
    let configured = local_name_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if !configured.is_empty() {
        return configured;
    }
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "CC Flash 电脑".into())
}

#[derive(Default, Clone, Copy, Debug)]
pub(crate) struct IngestResult {
    pub(crate) new_device: bool,
    pub(crate) changed: bool,
    /// 本条报文是否被接受并刷新了 last_seen（即使字段未变）。
    heard: bool,
}

/// 单条发现报文的规范化视图(parse_announce 产物): 字段已清洗/校验,
/// 后续决策与登记只依赖它, 不再触碰原始 JSON。
pub(crate) struct PeerAnnounce {
    id: String,
    ip: String,
    /// 报文 port 原始值: 范围校验在 parse_announce(1024..=65535), 登记处按 u64→u16 收窄
    port: u64,
    nickname: String,
    platform: String,
    token: String,
    caps: Vec<String>,
    busy: bool,
    proto_v: u32,
}

/// 解析层(纯函数): app/来源/自包/端口守卫 + 字段清洗, 不碰任何全局状态。
/// 返回 None = 报文不具登记资格。
pub(crate) fn parse_announce(
    v: &serde_json::Value,
    src: std::net::SocketAddr,
) -> Option<PeerAnnounce> {
    if v.get("app").and_then(|x| x.as_str()) != Some(DISCOVERY_APP) {
        return None;
    }
    // 只接受私网/链路本地/回环; 公网来源一律丢弃: 发现目标是局域网设备,
    // 公网地址既点不通也不该出现在「附近设备」里(前端还有一道 isLanHost 兜底)。
    if !is_lan_peer(src.ip()) {
        return None;
    }
    // 协议版本: 旧版本(≤1.3.1.4)不带 v 字段, 按 0 兼容
    let peer_v = v.get("v").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
    let id = v
        .get("id")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    // 自身包(多播 loop)与异常 id 直接丢弃
    if id.is_empty() || id.len() > 64 || is_self_discovery_packet(Some(&id), src.ip()) {
        return None;
    }
    let port = v.get("port").and_then(|x| x.as_u64()).unwrap_or(0);
    // 系统端口(1-1023)不可能是 CC Flash 服务: 拒绝可减少"伪造包把发送方
    // 指向内网其他服务"的 SSRF 面; 0/超界同样拒绝。
    if !(1024..=u16::MAX as u64).contains(&port) {
        return None;
    }
    let clean = |s: &str| {
        s.chars()
            .filter(|c| {
                !c.is_control()
                    && !matches!(
                        c,
                        '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                            | '\u{2060}'..='\u{206f}' | '\u{feff}'
                    )
            })
            .take(24)
            .collect::<String>()
    };
    let nickname = clean(
        v.get("name")
            .and_then(|x| x.as_str())
            .unwrap_or("CC Flash 电脑"),
    );
    let nickname = if nickname.is_empty() {
        "未命名设备".into()
    } else {
        nickname
    };
    let platform = clean(v.get("platform").and_then(|x| x.as_str()).unwrap_or(""));
    let token = v
        .get("tok")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .take(64)
        .collect::<String>();
    let caps = v
        .get("caps")
        .and_then(|x| x.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str())
                .map(|item| {
                    item.chars()
                        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
                        .take(16)
                        .collect::<String>()
                        .to_ascii_lowercase()
                })
                .filter(|item| !item.is_empty())
                .take(16)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let busy = v.get("busy").and_then(|x| x.as_bool()).unwrap_or(false);
    Some(PeerAnnounce {
        id,
        ip: source_ip_string(src),
        port,
        nickname,
        platform,
        token,
        caps,
        busy,
        proto_v: peer_v,
    })
}

/// 距上次绑定超过该秒数视为陈旧, 允许同 token 跨 IP 迁移(DHCP/换 Wi-Fi)。
/// TOFU 跨 IP 迁移窗口: 绑定静默超过该值才允许同 token 换 IP 重新登记。
/// 注意与设备列表 TTL 相互独立: 迁移窗口 90s(BINDING_STALE_SECS) 与列表
/// TTL 60s(DEVICE_TTL_SECS) 是两个互不推导的独立参数 —— 列表条目 60s 才
/// 消失, 但换 IP 重登记只看 90s 绑定静默(2026-12-03 P1 修复的抢注窗口口径)。
const BINDING_STALE_SECS: f64 = 90.0;

/// 登记决策(纯函数): TOFU 绑定 / 已知 id 防抢占 / 同 IP 防驱逐 三条拒绝级联。
/// 输入全部来自调用方快照, 不碰锁/网络/时钟 —— 对抗性用例可直接构造输入单测(P3-1)。
/// 返回 Some(原因) = 拒绝; 与旧行为一致, 原因不写日志、不下发。
pub(crate) fn ingest_reject_reason(
    ann: &PeerAnnounce,
    previous: Option<&DeviceInfo>,
    binding: Option<&PeerBinding>,
    same_ip_other_id: bool,
    now: f64,
) -> Option<&'static str> {
    // 持久化 TOFU 绑定: 即使内存条目已过 DEVICE_TTL_SECS(60s) TTL, 也不允许同一 id 从新 IP
    // 无条件顶替。否则攻击者只要等条目过期就能用"受害设备 id + 自己的 IP"
    // 抢注, 之后真机从原 IP 续期会被 prev.ip 检查拒绝。
    // 允许 IPv6 link-local -> IPv4 的迁移(令牌一致), 覆盖双栈/换址场景。
    if let Some(b) = binding {
        let b_stale = now - b.last_seen > BINDING_STALE_SECS;
        if b.ip != ann.ip {
            // 跨 IP 迁移必须证明携带的是同一安装的 token: 旧实现只要设备静默 90s
            // 就允许任意 token 跨 IP 接管, 攻击者可把发往受害设备的文件/消息劫持走。
            // 空 token 是旧版兼容(其 discovery-token 尚未落盘), 只允许同 IP 轮换;
            // 新版本 token 持久化后, 正常重启/换 Wi-Fi 能通过校验。
            let b_link_local_v6 = b.ip.starts_with("fe80:") || b.ip.contains('%');
            let new_ipv4 = !ann.ip.contains(':');
            let token_ok = b.token.is_empty() || b.token == ann.token;
            // 在线期间除 link-local v6 → IPv4 外不允许换 IP(即使 token 相同,
            // token 是明文广播, 不能作为在线劫持的许可); 静默 90s 后允许同 token
            // 的 DHCP/换 Wi-Fi 迁移, 但不再允许"任意 token"接管(2026-12-03 P1)。
            if !(token_ok && ((b_link_local_v6 && new_ipv4) || b_stale)) {
                return Some("binding: 跨 IP 迁移未通过令牌/陈旧校验");
            }
        } else if !b.token.is_empty() && b.token != ann.token && ann.token.is_empty() && !b_stale {
            // 同 IP、非空→空的旧版降级继续拒绝, 防止把绑定打成免校验。
            // 非空→非空(同 IP)是同一主机的进程重启, 放行并刷新绑定。
            return Some("binding: 同 IP 令牌非空→空降级");
        }
    }
    // 已登记设备 id 只允许从原 IP 续期: id 是明文广播的, 否则同网段任意主机
    // 可用"已知 id + 自己的 IP"覆盖目标条目(列表显示真设备名, 发送却落到攻击者)。
    // 真实设备换 IP(DHCP)时最多等旧条目 TTL(60s)过期、绑定静默 90s(迁移窗口,
    // 与列表 TTL 独立)后重新登记。
    if let Some(prev) = previous {
        if prev.ip != ann.ip {
            // 跨 IP 迁移必须证明是同一安装(令牌一致); 空令牌是旧版兼容。
            // 同一设备同时发 IPv4/IPv6 link-local 宣告时 token 相同, 不会被误拒;
            // IPv4 → link-local 仍由登记逻辑优先保留 IPv4。
            let token_ok = prev.token.is_empty() || prev.token == ann.token;
            if !token_ok {
                return Some("已知 id 跨 IP 且令牌不符");
            }
        }
        // 同 id 但令牌变化: 同 IP 的非空轮换(进程重启)已由上面 binding 分支放行,
        // 这里不再按令牌拒绝 —— 否则旧条目存活的 60s 内重启仍被拒, 与 B2-1 同根。
        // 跨 IP 的令牌变化在上方 ip 检查处已拒绝(含伪造已知 id 改端口/昵称的场景)。
    }
    // 同一 IP 已有一个未过期 id 时，不允许"新 id"直接把真实设备挤掉：
    // UDP 源 IP 可伪造，否则攻击者可用随机 id 驱逐目标并伪造名称/端口。
    // 真设备换 id/换 DHCP 地址时，旧条目最多 180s 自然过期后再登记。
    if previous.is_none() && same_ip_other_id {
        return Some("同 IP 已有其他未过期 id(防驱逐)");
    }
    None
}

/// 解析并登记一条发现报文。返回是否首次出现/状态变化(用于广播 devices:changed)。
/// 独立成函数以便直接跑单测, 不依赖真实网卡 / 端口 / 等待 5s 广播周期。
pub(crate) fn ingest_peer_packet_ex(
    v: &serde_json::Value,
    src: std::net::SocketAddr,
) -> IngestResult {
    let Some(ann) = parse_announce(v, src) else {
        return IngestResult::default();
    };
    // 同机实例过滤(2026-12-22 用户实锤: 本机 smoke/selftest 测试实例各有独立
    // discovery_id, 自过滤挡不住; 它们在全部网卡接口上发宣告, 被正式实例当成
    // "新设备"登记进昵称注册表 → 启动恢复出一串同名"CC Flash 电脑"占位)。
    // 来源 IP 是本机任一地址/回环 = 同一台机器, 整体忽略。
    if is_local_source(src.ip()) {
        return IngestResult::default();
    }
    let mut map = multicast_peers().lock().unwrap_or_else(|e| e.into_inner());
    // 真实宣告优先于"上次设备"占位: 先移除同 IP 的 cache-<ip> 占位, 否则下方
    // 同 IP 异 id 的防驱逐规则会把它当成仿冒者, 重启后设备永远停在"离线占位"
    // (第二轮深检 P3)
    // 同 IP 或同昵称+平台(cache 占位按 IP 存, 设备换 IP 后旧占位会永久残留):
    // 真实宣告到来即清掉对应占位, 避免列表出现"旧 IP 离线 + 新 IP 在线"两条
    map.retain(|id, d| {
        !(id.starts_with("cache-")
            && (d.ip == ann.ip || (d.nickname == ann.nickname && d.platform == ann.platform)))
    });
    let previous = map.get(&ann.id).cloned();
    let binding = peer_bindings()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&ann.id)
        .cloned();
    let same_ip_other = map.values().any(|d| d.ip == ann.ip && d.id != ann.id);
    if ingest_reject_reason(
        &ann,
        previous.as_ref(),
        binding.as_ref(),
        same_ip_other,
        now_f64(),
    )
    .is_some()
    {
        return IngestResult::default();
    }
    // 字段名与登记段一一对应, 登记段保持原实现不动
    let PeerAnnounce {
        id,
        nickname,
        platform,
        token,
        caps,
        busy,
        proto_v: peer_v,
        ip,
        port,
    } = ann;
    let known = previous.is_some();
    if !known && map.len() >= DISCOVERY_PEERS_MAX {
        // 先清过期项, 仍满时淘汰最久未见的条目, 而不是让新设备/休眠回归设备
        // 在攻击者伪造源占满 64 条期间永久不可见(2026-12-03 深查 P2)。
        let now = now_f64();
        map.retain(|_, d| now - d.last_seen < DEVICE_TTL_SECS);
        if map.len() >= DISCOVERY_PEERS_MAX {
            if let Some(oldest) = map
                .iter()
                .min_by(|a, b| a.1.last_seen.total_cmp(&b.1.last_seen))
                .map(|(id, _)| id.clone())
            {
                map.remove(&oldest);
            } else {
                return IngestResult::default();
            }
        }
    }
    // 同一源 IP 只保留最新 id: 设备重启换 id 时不堆重复项, 也挡住单 IP 用
    // 随机 id 洪泛占满 64 条上限(不同 IP 的伪造仍受上限约束)。
    map.retain(|_, d| d.ip != ip);
    let is_new = !known;
    let changed = previous
        .as_ref()
        .map(|old| {
            old.port != port as u16
                || old.nickname != nickname
                || old.busy != busy
                || old.platform != platform
                || old.ip != ip
        })
        .unwrap_or(false);
    let binding_id = id.clone();
    let moved = previous
        .as_ref()
        .is_some_and(|old| old.ip != ip || old.port != port as u16);
    // 只有 IP 变化才重置 60s 回拨节流; 端口轮换不重置, 否则攻击者可用端口抖动
    // 让本机每包起一个 TCP 探测线程(2026-12-03 深查 P1)。
    let ip_changed = previous.as_ref().is_some_and(|old| old.ip != ip);
    map.insert(
        id.clone(),
        DeviceInfo {
            id,
            proto_v: peer_v,
            ip: ip.clone(),
            port: port as u16,
            nickname: nickname.clone(),
            platform: platform.clone(),
            caps,
            busy,
            last_seen: now_f64(),
            token: token.clone(),
            // 地址没变就沿用上次可达性结果; 新设备/换地址由下面 schedule_reach_check 重测
            reachable: if moved {
                None
            } else {
                previous.as_ref().and_then(|o| o.reachable)
            },
            reach_checked_at: if ip_changed {
                0.0
            } else {
                previous.as_ref().map(|o| o.reach_checked_at).unwrap_or(0.0)
            },
        },
    );
    drop(map);
    remember_peer_binding(&binding_id, &ip, &token);
    remember_peer_ip(&ip);
    // 确认制(回拨): 地址变化、或已通过 TOFU 绑定(同 token 第二次及以上续期)时, 由本机
    // 主动向对方 HTTP 服务探一次, 证明"我能连到它"而不只是"它能被我听到"。
    // 首见设备不回拨: 伪造源 IP 的 UDP 可借回拨把本机变成内网端口探测器(审查 P3),
    // 要求攻击者持续用同一 token 发第二包, 门槛从"一个包"提高到"持续伪造"。
    let bound = peer_bindings()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&binding_id)
        .is_some_and(|b| b.token == token && b.ip == ip);
    if moved || (!is_new && bound) {
        schedule_reach_check(binding_id.clone(), ip.clone(), port as u16);
    }
    // 发现日志只记状态变化: 已绑定设备每 3s 的常规心跳不写日志, 否则 200 条
    // 环形日志会被"地址变为同一地址"刷满, 真正的扫描/回拨结果被挤掉。
    if is_new {
        discovery_log_push(
            "discover",
            &ip,
            &nickname,
            if peer_v > 0 {
                format!("首次听到宣告 (协议 v{peer_v})")
            } else {
                "首次听到宣告 (旧版协议)".into()
            },
        );
    } else if moved {
        discovery_log_push(
            "move",
            &ip,
            &nickname,
            format!(
                "地址变为 {ip}:{port}，重新验证{}",
                previous
                    .as_ref()
                    .filter(|o| o.proto_v > 0)
                    .map(|o| format!("（原协议 v{}）", o.proto_v))
                    .unwrap_or_default()
            ),
        );
    }
    // 每次有效宣告都刷新昵称缓存(供容量 LRU); 仅字段变化时内部才落盘
    remember_device_nickname(&ip, &nickname, &platform, port as u16);
    DISCOVERY_CONFIRMATIONS.fetch_add(1, Ordering::Relaxed);
    IngestResult {
        new_device: is_new,
        changed: is_new || changed,
        heard: true,
    }
}

/// 单测兼容: 只关心是否首次出现
#[cfg(test)]
pub(crate) fn ingest_peer_packet(v: &serde_json::Value, src_ip: std::net::IpAddr) -> bool {
    ingest_peer_packet_ex(v, std::net::SocketAddr::new(src_ip, 0)).new_device
}

/// 在线判定与服务端 TTL 分开: 12s 无声宣告只表示"暂时失联"(在线态切换),
/// 列表移除按 DEVICE_TTL_SECS(60s, 离线后仍显示 1 分钟)。
/// 前端直接使用服务端下发的 online, 不再用浏览器时钟自行推算。
pub(crate) const PEER_ONLINE_GRACE_SECS: f64 = 12.0;

/// 设备列表快照: 剔除超过 DEVICE_TTL_SECS(60s) 未更新的条目, 按最后活跃排序,
/// 同一 ip:port 只留最新一条。
pub(crate) fn device_snapshot(now: f64) -> Vec<DeviceInfo> {
    let mut list: Vec<DeviceInfo> = {
        let mut peers = multicast_peers().lock().unwrap_or_else(|e| e.into_inner());
        // cache-* = 重启恢复的"上次设备"离线占位, last_seen 故意是 1h 前:
        // 不能按 DEVICE_TTL_SECS(60s) TTL 裁剪(否则占位在首个快照即被清, 恢复功能形同虚设)
        // 统一 TTL: 离线 1 分钟后不再显示(含重启恢复的占位; 真实宣告会清除同 IP/同名占位)
        peers.retain(|_, d| now - d.last_seen < DEVICE_TTL_SECS);
        peers.values().cloned().collect()
    };
    list.sort_by(|a, b| b.last_seen.total_cmp(&a.last_seen));
    // 用元组而不是 "ip:port" 字符串: IPv6 地址本身含冒号, 字符串拼键有碰撞可能
    let mut seen: HashSet<(String, u16)> = HashSet::new();
    list.retain(|d| seen.insert((d.ip.clone(), d.port)));
    list
}

/// 广播准入: 服务在跑、开放了局域网、且已绑定端口才广播。
/// 安全模式(仅 127.0.0.1)下必须为 false —— 否则别人会看到手机却连不上。
/// 设备 JSON: 在 DeviceInfo 的公开字段上补一个服务端计算的 online，
/// 避免各客户端时钟/网络延迟导致在线态判断不一致。
pub(crate) fn device_json(d: &DeviceInfo, now: f64) -> serde_json::Value {
    let mut v = serde_json::to_value(d).unwrap_or_else(|_| serde_json::json!({}));
    v["online"] = serde_json::json!(now - d.last_seen < PEER_ONLINE_GRACE_SECS);
    v["remoteCapable"] = serde_json::json!(d.caps.iter().any(|cap| cap == "remote"));
    v
}

pub(crate) fn device_list_json(now: f64) -> Vec<serde_json::Value> {
    device_snapshot(now)
        .iter()
        .map(|d| device_json(d, now))
        .collect()
}

/// 手动"重新发现": 立即重发宣告 + 探测包(组播/广播/网卡定向), 并跳过一次
/// 零确认门控触发子网扫描。不改变既有 UDP 组播地址/端口参数。
pub(crate) fn request_rediscovery() {
    if cfg!(test) {
        return;
    }
    discovery_log_push("manual", "", "", "手动重新发现附近设备".into());
    send_discovery_announce();
    send_discovery_probe();
    scan_if_silent(true);
}

/// 1 秒合并的广播调度: 高频报文只发首包 + 尾包, 最终状态一定送达。
/// 在线态与 devices:changed 各自一份 LAST/PENDING, 共用这段时序, 避免重复实现。
pub(crate) fn schedule_coalesced(
    last: &'static AtomicU64,
    pending: &'static AtomicBool,
    action: fn(),
) {
    const MIN_GAP_MS: u64 = 1000;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let mut last_ms = last.load(Ordering::Relaxed);
    // 时钟回拨钳制(遍B低4): 回拨期间 saturating_sub 恒 0, 合并退化为每次调用
    // spawn 睡 1s 线程。回拨后把 last 钳到 now, 窗口从当前重新起算。
    if now_ms < last_ms {
        last.store(now_ms, Ordering::Relaxed);
        last_ms = now_ms;
    }
    if now_ms.saturating_sub(last_ms) >= MIN_GAP_MS {
        last.store(now_ms, Ordering::Relaxed);
        action();
        return;
    }
    if pending.swap(true, Ordering::Relaxed) {
        return;
    }
    let wait =
        std::time::Duration::from_millis(MIN_GAP_MS.saturating_sub(now_ms.saturating_sub(last_ms)));
    std::thread::spawn(move || {
        std::thread::sleep(wait);
        last.store(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            Ordering::Relaxed,
        );
        pending.store(false, Ordering::Relaxed);
        action();
    });
}

pub(crate) fn schedule_devices_presence() {
    static LAST_MS: AtomicU64 = AtomicU64::new(0);
    static PENDING: AtomicBool = AtomicBool::new(false);
    schedule_coalesced(&LAST_MS, &PENDING, broadcast_devices_presence);
}

pub(crate) fn broadcast_devices_changed() {
    // 这里必须是"真正发事件"; 写成再调用 schedule_devices_changed 会形成
    // 每秒自我递归的线程链, 且 devices:changed 永远不会到达前端。
    broadcast_event("devices:changed");
}

/// 端口/昵称/busy 抖动不应每包触发一次 devices:changed 广播(WS 放大)。
pub(crate) fn schedule_devices_changed() {
    static LAST_MS: AtomicU64 = AtomicU64::new(0);
    static PENDING: AtomicBool = AtomicBool::new(false);
    schedule_coalesced(&LAST_MS, &PENDING, broadcast_devices_changed);
}

/// 实时在线态推送: 每条有效宣告/bye 后把所有设备连同 online 一起发给订阅端，
/// 前端直接应用，不再等 3s 轮询或自己算时间差。
pub(crate) fn broadcast_devices_presence() {
    let now = now_f64();
    let payload = serde_json::json!({
        "type": "devices:presence",
        "devices": device_list_json(now),
    });
    let _ = event_bus().send(payload.to_string());
}

pub(crate) fn broadcast_allowed(running: bool, lan_active: bool, port: u16) -> bool {
    running && lan_active && port != 0
}

/// 启动多播监听/广播线程(整个进程一次)。端口被占用或系统不支持多播时静默降级,
/// 不影响 HTTP 服务与浏览器端扫码/手动地址。
/// 用 AtomicBool 而不是 OnceLock: 首次 bind 失败(端口被别的程序占用)时可复位,
/// 下次启动服务时重试, 不需要重启整个 App。
pub(crate) static DISCOVERY_STARTED: AtomicBool = AtomicBool::new(false);
/// 发现线程代际: ensure_discovery 每次拉起线程前递增, 线程闭包持有自己的代数。
/// 停服把 DISCOVERY_CANCEL_GEN 盖到当前代, ≤CANCEL_GEN 的旧代线程在下一个
/// 检查点(收包超时窗/广播 100ms tick)退出。不再用可被清零的布尔停机标志 ——
/// 布尔在"停服后 ~1-3s 内重启"的窗口会被 ensure_discovery 清零, 还没轮询到
/// 停机位的旧收包/广播线程变成永生线程, 反复启停累积线程与 fd
/// (2026-12-24 深检 P2-2)。
pub(crate) static DISCOVERY_GEN: AtomicU64 = AtomicU64::new(1);
pub(crate) static DISCOVERY_CANCEL_GEN: AtomicU64 = AtomicU64::new(0);
pub(crate) static DISCOVERY_JOINED: AtomicBool = AtomicBool::new(false);
pub(crate) static DISCOVERY_V6_JOINED: AtomicBool = AtomicBool::new(false);

/// 本代发现线程是否已被停服取消。
pub(crate) fn discovery_cancelled(my_gen: u64) -> bool {
    DISCOVERY_CANCEL_GEN.load(Ordering::SeqCst) >= my_gen
}

/// 停服时取消当前全部发现线程(收包/广播/v6)。启动侧无须复位: 新一代
/// DISCOVERY_GEN 必然大于 CANCEL_GEN, 天然不受旧停机影响。
pub(crate) fn stop_discovery_threads() {
    DISCOVERY_CANCEL_GEN.store(DISCOVERY_GEN.load(Ordering::SeqCst), Ordering::SeqCst);
    DISCOVERY_STARTED.store(false, Ordering::SeqCst);
}

/// 发现不可用时给前端的可读原因: 只展示"多播端口被占用/加入组播失败"这类
/// 用户能动手解决的情况, 不要把底层错误码直接抛给手机页面。
pub(crate) fn discovery_error() -> &'static Mutex<String> {
    static E: OnceLock<Mutex<String>> = OnceLock::new();
    E.get_or_init(|| Mutex::new(String::new()))
}

pub(crate) fn set_discovery_error(msg: impl Into<String>) {
    *discovery_error().lock().unwrap_or_else(|e| e.into_inner()) = msg.into();
}

/// 附近设备接口附带发现诊断: 前端在"设备为空"时据此给出本地网络权限/防火墙指引。
pub(crate) fn discovery_status_json() -> serde_json::Value {
    serde_json::json!({
        "started": DISCOVERY_STARTED.load(Ordering::SeqCst),
        "joined": DISCOVERY_JOINED.load(Ordering::SeqCst),
        "ipv6": DISCOVERY_V6_JOINED.load(Ordering::SeqCst),
        "error": discovery_error().lock().unwrap_or_else(|e| e.into_inner()).clone(),
        "port": discovery_active_port(),
        "portRange": [DISCOVERY_PORT, DISCOVERY_PORT_LAST],
    })
}

/// 本机当前应当广播的发现报文。返回 None = 服务未在局域网监听, 不应对外宣告。
pub(crate) fn announce_packet_bytes() -> Option<Vec<u8>> {
    let port = service_port().load(Ordering::Relaxed);
    // 看"实际绑定"而不是偏好: 用户刚拨开开关但没重启服务时监听仍是 127.0.0.1,
    // 此时广播出去只会让别的设备看到一台连不上的机器。
    if !broadcast_allowed(is_running(), LAN_ACTIVE.load(Ordering::Relaxed), port) {
        return None;
    }
    let busy = active_uploads()
        .lock()
        .map(|m| m.values().any(|v| *v > 0))
        .unwrap_or(false);
    let packet = serde_json::json!({
    "v": PROTO_VERSION,
        "app": DISCOVERY_APP,
        "id": discovery_id(),
        "tok": discovery_token(),
        "name": local_name(),
        "port": port,
        "platform": std::env::consts::OS,
        "busy": busy,
        "caps": ["transfer", "chat", "discover", "remote"],
        "dport": discovery_active_port(),
        "ts": now_f64(),
    });
    Some(packet.to_string().into_bytes())
}

/// 主动探测包: 不登记为设备, 只让收到包的对端立即单播回自己的宣告。
pub(crate) fn probe_packet_bytes() -> Option<Vec<u8>> {
    if !broadcast_allowed(
        is_running(),
        LAN_ACTIVE.load(Ordering::Relaxed),
        service_port().load(Ordering::Relaxed),
    ) {
        return None;
    }
    Some(
        serde_json::json!({
        "v": PROTO_VERSION,
            "app": DISCOVERY_APP,
            "t": "probe",
            "id": discovery_id(),
            "dport": discovery_active_port(),
        })
        .to_string()
        .into_bytes(),
    )
}

/// 正常退出时宣告离线; 对端立即移除, 不必等 TTL。
pub(crate) fn bye_packet_bytes() -> Option<Vec<u8>> {
    if !LAN_ACTIVE.load(Ordering::Relaxed) || service_port().load(Ordering::Relaxed) == 0 {
        return None;
    }
    Some(
        serde_json::json!({
        "v": PROTO_VERSION,
            "app": DISCOVERY_APP,
            "t": "bye",
            "id": discovery_id(),
            "tok": discovery_token(),
            "dport": discovery_active_port(),
        })
        .to_string()
        .into_bytes(),
    )
}

/// 回包节流表的有界清理: 先按节流窗口淘汰过期项, 再按硬上限保留最多 cap 条。
/// 旧实现超过 128 条直接 clear(), 大子网(>128 台)下会把所有设备的节流状态
/// 一起清掉, 下一轮扫描时已回过的设备会再次回包, 形成短时放大。
pub(crate) fn trim_throttle_map<K: Eq + std::hash::Hash>(
    m: &mut HashMap<K, std::time::Instant>,
    max_age: Duration,
    cap: usize,
) {
    let now = std::time::Instant::now();
    // 先按时间淘汰, 再在超限时保留"最近"的 cap 条: HashMap 的迭代顺序不保证,
    // 任意删除可能丢掉仍在窗口内的活跃项、留下更旧的项, 反而放大回包。
    let mut entries: Vec<(K, std::time::Instant)> = m.drain().collect();
    entries.retain(|(_, t)| now.saturating_duration_since(*t) <= max_age);
    if entries.len() > cap {
        entries.sort_by_key(|(_, t)| *t); // 旧 → 新
        entries.drain(0..entries.len() - cap);
    }
    *m = entries.into_iter().collect();
}

pub(crate) fn reply_port(v: &serde_json::Value) -> u16 {
    v.get("dport")
        .and_then(|x| x.as_u64())
        // 只允许回到发现端口范围, 不能被伪造包引去打任意 UDP 端口
        .filter(|p| (DISCOVERY_PORT as u64..=DISCOVERY_PORT_LAST as u64).contains(p))
        .unwrap_or(DISCOVERY_PORT as u64) as u16
}

pub(crate) fn send_discovery_packet(packet: &[u8]) {
    for port in DISCOVERY_PORT..=DISCOVERY_PORT_LAST {
        let per_iface = send_announcement_on_all_interfaces(packet, port);
        let _v6 = send_announcement_on_all_interfaces_v6(packet, port);
        // v4 多播成功的场景仍补一次全局广播, 覆盖 Android/路由器过滤组播的接收端
        if per_iface {
            if let Ok(s) = UdpSocket::bind(("0.0.0.0", 0)) {
                let _ = s.set_broadcast(true);
                let _ = s.send_to(packet, (Ipv4Addr::new(255, 255, 255, 255), port));
            }
        }
    }
}

pub(crate) fn send_discovery_announce() {
    if let Some(packet) = announce_packet_bytes() {
        send_discovery_packet(&packet);
    }
}

pub(crate) fn send_discovery_probe() {
    if let Some(packet) = probe_packet_bytes() {
        send_discovery_packet(&packet);
    }
    send_unicast_probes();
}

pub(crate) fn send_discovery_bye() {
    if let Some(packet) = bye_packet_bytes() {
        send_discovery_packet(&packet);
    }
}

/// 向指定局域网 IP 发单播 probe(手动探测): 多播/广播被交换机或防火墙拦截时,
/// 只要目标放行 UDP 53318-53321 入站, 单播仍可触发对方回宣告。
pub(crate) fn send_probe_to(ip: std::net::IpAddr) -> bool {
    let Some(packet) = probe_packet_bytes() else {
        return false;
    };
    match ip {
        std::net::IpAddr::V4(v4) => {
            let Ok(sock) = UdpSocket::bind(("0.0.0.0", 0)) else {
                return false;
            };
            for port in DISCOVERY_PORT..=DISCOVERY_PORT_LAST {
                let _ = sock.send_to(&packet, (v4, port));
            }
            true
        }
        std::net::IpAddr::V6(v6) => {
            let Ok(sock) = UdpSocket::bind(("::", 0)) else {
                return false;
            };
            for port in DISCOVERY_PORT..=DISCOVERY_PORT_LAST {
                let _ = sock.send_to(&packet, (v6, port));
            }
            true
        }
    }
}

/// 单播心跳/探测的目标集: 历史 peer-cache ∪ 手动地址簿(去重)。地址簿里的地址
/// 永久参与单播探测, 跨子网/组播被过滤时设备也能自动出现。
pub(crate) fn unicast_targets() -> Vec<String> {
    let mut out = cached_peer_ips();
    for ip in favorite_ips() {
        if !out.iter().any(|x| x == &ip) {
            out.push(ip);
        }
    }
    out
}

/// 已发现 peer 的单播心跳：有些 Android/企业 Wi-Fi 会单向过滤多播/广播，
/// 双方首次能发现，但后续 announce 收不到，设备状态就会在在线/离线间跳。
/// 已知 peer IP 时每 3s 直接单播一份 announce，不再依赖组播通路。
pub(crate) fn send_unicast_announcements() {
    let Some(packet) = announce_packet_bytes() else {
        return;
    };
    let Ok(v4) = UdpSocket::bind(("0.0.0.0", 0)) else {
        return;
    };
    let mut v6: Option<UdpSocket> = None;
    for raw in unicast_targets() {
        let (host, zone) = raw.split_once('%').unwrap_or((raw.as_str(), ""));
        if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
            if ip.is_loopback() || !is_lan_peer(std::net::IpAddr::V4(ip)) {
                continue;
            }
            for port in DISCOVERY_PORT..=DISCOVERY_PORT_LAST {
                let _ = v4.send_to(&packet, (ip, port));
            }
        } else if let Ok(ip) = host.parse::<std::net::Ipv6Addr>() {
            if ip.is_loopback() || !is_lan_peer(std::net::IpAddr::V6(ip)) {
                continue;
            }
            let idx = if zone.is_empty() {
                0
            } else {
                iface_index(zone).unwrap_or(0)
            };
            if ip.is_unicast_link_local() && idx == 0 {
                continue;
            }
            if v6.is_none() {
                v6 = UdpSocket::bind(("::", 0)).ok();
            }
            if let Some(sock) = v6.as_ref() {
                for port in DISCOVERY_PORT..=DISCOVERY_PORT_LAST {
                    let dst =
                        std::net::SocketAddr::V6(std::net::SocketAddrV6::new(ip, port, 0, idx));
                    let _ = sock.send_to(&packet, dst);
                }
            }
        }
    }
}

/// 多播/广播都被交换机或系统过滤时的兜底: 向自动推断出的网段(本机子网 + 历史设备
/// 所在 /24, 见 discovery_scan_ranges)逐个主机发 unicast probe。单播探测不依赖组播组，
/// 能穿过常见的企业 Wi-Fi 组播过滤与跨 VLAN 的三层转发。只扫私网/链路本地，
/// 每个网段最多 1024 个地址，避免误扫公网或大网段。
pub(crate) fn send_subnet_probes(ranges: &[(Ipv4Addr, Ipv4Addr, Ipv4Addr)]) {
    let Some(packet) = probe_packet_bytes() else {
        return;
    };
    if ranges.is_empty() {
        return;
    }
    let Ok(sock) = UdpSocket::bind(("0.0.0.0", 0)) else {
        return;
    };
    // /16 会向数万个地址发探测。阻塞 socket 在 ARP 队列满时会把 sendto 卡住,
    // 实测一轮 /16 扫描 4 分钟以上仍 100% CPU(服务可用但整核被占)。UDP 探测是
    // best-effort: 非阻塞后内核缓冲满就丢弃该包, 组播/广播与下一轮扫描仍会兜底。
    // 注意非阻塞只能避免"无限期卡死"; 逐地址 sendto 的内核路由/邻居开销仍在,
    // 本机真实企业网单轮约 5 分钟, 因此大网段自动扫描间隔按 30 分钟控制占空比。
    let _ = sock.set_nonblocking(true);
    // 跳过本机全部网卡地址, 而不只是推导该网段用的锚点 IP: 多网卡机器上
    // 其它本机地址也可能落在扫描段内, 探测自己只产生自发现噪声。
    let self_ips: HashSet<u32> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .iter()
        .filter_map(|i| match i.ip() {
            std::net::IpAddr::V4(v4) => Some(u32::from(v4)),
            std::net::IpAddr::V6(_) => None,
        })
        .collect();
    let mut seen: HashSet<u32> = HashSet::new();
    let mut batch: Vec<u32> = Vec::with_capacity(DISCOVERY_SCAN_BATCH_HOSTS);
    let flush = |batch: &mut Vec<u32>, sock: &UdpSocket| {
        for h in batch.drain(..) {
            let host = Ipv4Addr::from(h);
            for port in DISCOVERY_PORT..=DISCOVERY_PORT_LAST {
                let _ = sock.send_to(&packet, (host, port));
            }
        }
    };
    for (start, end, me) in ranges {
        let (start, end) = (u32::from(*start), u32::from(*end));
        if end < start {
            continue;
        }
        // 自动全量扫描: /16 也要完整扫完; 总数已由 discovery_scan_ranges 限制。
        let count = end - start + 1;
        for off in 0..count {
            // 每批之间检查服务状态: 关服务/切回仅本机后不再继续发剩余网段
            if batch.is_empty()
                && !broadcast_allowed(
                    is_running(),
                    LAN_ACTIVE.load(Ordering::Relaxed),
                    service_port().load(Ordering::Relaxed),
                )
            {
                return;
            }
            let h = start.saturating_add(off);
            if h == u32::from(*me) || self_ips.contains(&h) || !seen.insert(h) {
                continue;
            }
            batch.push(h);
            if batch.len() >= DISCOVERY_SCAN_BATCH_HOSTS {
                flush(&mut batch, &sock);
                std::thread::sleep(Duration::from_millis(DISCOVERY_SCAN_BATCH_PAUSE_MS));
            }
        }
    }
    flush(&mut batch, &sock);
}

/// 向历史设备地址(含地址簿)发单播 probe: 发送到整个发现端口范围, 兼容对方端口顺延。
pub(crate) fn send_unicast_probes() {
    let Some(packet) = probe_packet_bytes() else {
        return;
    };
    for raw in unicast_targets() {
        let (host, zone) = raw.split_once('%').unwrap_or((raw.as_str(), ""));
        if let Ok(v4) = host.parse::<std::net::Ipv4Addr>() {
            if v4.is_loopback() || !is_lan_peer(std::net::IpAddr::V4(v4)) {
                continue;
            }
            if let Ok(sock) = UdpSocket::bind(("0.0.0.0", 0)) {
                for port in DISCOVERY_PORT..=DISCOVERY_PORT_LAST {
                    let _ = sock.send_to(&packet, (v4, port));
                }
            }
        } else if let Ok(v6) = host.parse::<std::net::Ipv6Addr>() {
            if v6.is_loopback() || !is_lan_peer(std::net::IpAddr::V6(v6)) {
                continue;
            }
            let idx = if zone.is_empty() {
                0
            } else {
                iface_index(zone).unwrap_or(0)
            };
            // link-local 没有 zone 时无法路由, 跳过而不是发一个必然失败的包
            if v6.is_unicast_link_local() && idx == 0 {
                continue;
            }
            if let Ok(sock) = UdpSocket::bind(("::", 0)) {
                for port in DISCOVERY_PORT..=DISCOVERY_PORT_LAST {
                    let dst =
                        std::net::SocketAddr::V6(std::net::SocketAddrV6::new(v6, port, 0, idx));
                    let _ = sock.send_to(&packet, dst);
                }
            }
        }
    }
}

/// 发现报文不走的接口: VPN/隧道/虚拟网卡; bridge 热点保留。
pub(crate) fn discovery_iface_skipped(name: &str) -> bool {
    // 与 ws.rs lan_ip 的隧道/虚拟网卡口径保持一致(第二轮深检 P2/P3): 漏掉 WireGuard/
    // ZeroTier/vEthernet(WSL)/VirtualBox/VMware/virbr 等会把宣告发进隧道, 并把
    // 该私网(如 192.168.56.0/16、192.168.122.0/16)纳入全量 UDP 扫描
    let name = name.to_ascii_lowercase();
    const PREFIXES: &[&str] = &[
        "utun",
        "tun",
        "tap",
        "ppp",
        "ipsec",
        "awdl",
        "llw",
        "docker",
        "vboxnet",
        "vmnet",
        "virbr",
        "tailscale",
        "wg",
        "vethernet",
        "veth",
        "zerotier",
        "zt",
        "wireguard",
        "ham",
        "br-",
        "cni",
        "flannel",
        "kube",
        "feth",
        "orbstack",
        "colima",
        "lima",
        "multipass",
    ];
    const KEYWORDS: &[&str] = &[
        "virtualbox",
        "vmware",
        "hyper-v",
        "wsl",
        "virtual adapter",
        "vpn",
    ];
    PREFIXES.iter().any(|p| name.starts_with(p)) || KEYWORDS.iter().any(|k| name.contains(k))
}

/// 从每个真实网卡各发一份: 绑定到该网卡地址并显式设置 IP_MULTICAST_IF。
/// 单靠 0.0.0.0 的默认路由在"Wi-Fi + VPN/虚拟网卡"机器上会把多播/广播发到
/// 错误的接口 —— 表现为桌面端明明开着服务, 却永远发现不了同一 Wi-Fi 的手机。
/// 同时补发子网定向广播(如 10.1.2.255), 某些路由器/Android 过滤组播但放行广播。
pub(crate) fn send_announcement_on_all_interfaces(packet: &[u8], dest_port: u16) -> bool {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return false;
    };
    let mut sent_iface = false;
    for it in ifaces {
        // 跳过 VPN / 虚拟网卡: 宣告只应留在真实局域网
        if discovery_iface_skipped(&it.name) {
            continue;
        }
        let if_addrs::IfAddr::V4(v4) = it.addr else {
            continue;
        };
        if v4.ip.is_loopback() {
            continue;
        }
        // 公网 IPv4 接口不广播昵称/平台/端口: 校园网/云主机/PPPoE 上直接持有
        // 公网地址时, 旧实现会把发现报文发到公网同二层网段(TTL=1 只限路由跳数,
        // 不限广播域)。接收端虽会按 is_lan_peer 丢弃，但抓包者仍可见。
        if !is_lan_peer(std::net::IpAddr::V4(v4.ip)) {
            continue;
        }
        let sk = match socket2::Socket::new(
            socket2::Domain::IPV4,
            socket2::Type::DGRAM,
            Some(socket2::Protocol::UDP),
        ) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let _ = sk.set_broadcast(true);
        let _ = sk.set_multicast_ttl_v4(1);
        // 关键: 显式把多播出口钉在这块网卡上
        let _ = sk.set_multicast_if_v4(&v4.ip);
        let _ = sk.bind(&std::net::SocketAddr::from((v4.ip, 0)).into());
        let group =
            socket2::SockAddr::from(std::net::SocketAddr::from((DISCOVERY_GROUP, dest_port)));
        if sk.send_to(packet, &group).is_ok() {
            sent_iface = true;
        }
        let bcast = v4
            .broadcast
            .unwrap_or_else(|| Ipv4Addr::from(u32::from(v4.ip) | !u32::from(v4.netmask)));
        if bcast != v4.ip {
            let dst = socket2::SockAddr::from(std::net::SocketAddr::from((bcast, dest_port)));
            let _ = sk.send_to(packet, &dst);
        }
    }
    // 没有成功发出任何逐网卡多播(极端环境)时, 退回系统默认路由;
    // 正常情况由调用方只补一次 255.255.255.255 广播, 不再重复发多播。
    if !sent_iface {
        if let Ok(s) = UdpSocket::bind(("0.0.0.0", 0)) {
            let _ = s.set_broadcast(true);
            let _ = s.set_multicast_ttl_v4(1);
            let _ = s.send_to(packet, (DISCOVERY_GROUP, dest_port));
            let _ = s.send_to(packet, (Ipv4Addr::new(255, 255, 255, 255), dest_port));
        }
    }
    sent_iface
}

/// 网卡名 → 系统 interface index: IPv6 多播必须按 index 指定出口。
#[cfg(unix)]
pub(crate) fn iface_index(name: &str) -> Option<u32> {
    let c = std::ffi::CString::new(name).ok()?;
    let idx = unsafe { libc::if_nametoindex(c.as_ptr()) };
    (idx > 0).then_some(idx)
}

#[cfg(windows)]
pub(crate) fn iface_index(name: &str) -> Option<u32> {
    let c = std::ffi::CString::new(name).ok()?;
    let idx = unsafe {
        windows_sys::Win32::NetworkManagement::IpHelper::if_nametoindex(c.as_ptr() as *const u8)
    };
    (idx > 0).then_some(idx)
}

/// interface index → 网卡名: 链路本地 IPv6 的 URL 必须带 zone(%en0 / %25en0)
#[cfg(unix)]
pub(crate) fn iface_name(index: u32) -> Option<String> {
    // c_char 的平台类型不同: macOS/iOS 是 i8, Android(bionic) 是 u8。
    // 写死 [0i8; 128] 会让 Android 目标编译失败(expected *mut u8, found *mut i8)。
    let mut buf = [0 as libc::c_char; 128];
    let p = unsafe { libc::if_indextoname(index, buf.as_mut_ptr()) };
    if p.is_null() {
        return None;
    }
    let c = unsafe { std::ffi::CStr::from_ptr(p) };
    c.to_str().ok().map(|s| s.to_string())
}

#[cfg(windows)]
pub(crate) fn iface_name(index: u32) -> Option<String> {
    let mut buf = [0u8; 256];
    let p = unsafe {
        windows_sys::Win32::NetworkManagement::IpHelper::if_indextoname(
            index,
            buf.as_mut_ptr() as *mut u8,
        )
    };
    if p.is_null() {
        return None;
    }
    let c = unsafe { std::ffi::CStr::from_ptr(p as *const std::ffi::c_char) };
    c.to_str().ok().map(|s| s.to_string())
}

/// 设备 URL 用的地址: IPv6 link-local 带 `%zone`, 否则浏览器无法路由。
pub(crate) fn source_ip_string(src: std::net::SocketAddr) -> String {
    if let std::net::SocketAddr::V6(v6) = src {
        if v6.ip().is_unicast_link_local() && v6.scope_id() != 0 {
            if let Some(name) = iface_name(v6.scope_id()) {
                return format!("{}%{}", v6.ip(), name);
            }
        }
    }
    src.ip().to_string()
}

/// 从每个 IPv6 网卡各发一份到 link-local 多播组。
pub(crate) fn send_announcement_on_all_interfaces_v6(packet: &[u8], dest_port: u16) -> bool {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return false;
    };
    let mut sent = false;
    for it in ifaces {
        let if_addrs::IfAddr::V6(v6) = it.addr else {
            continue;
        };
        if v6.ip.is_loopback() {
            continue;
        }
        // VPN/虚拟网卡与 v4 保持同样的隔离策略
        if discovery_iface_skipped(&it.name) {
            continue;
        }
        // 与 v4 侧"公网接口不广播昵称/端口"对齐: 只从 ULA / link-local 接口发宣告,
        // 持有公网 GUA 的主机不把设备信息发到公网链路(审查 P3)
        if !is_lan_peer(std::net::IpAddr::V6(v6.ip)) {
            continue;
        }
        let Some(idx) = it.index.or_else(|| iface_index(&it.name)) else {
            continue;
        };
        let Ok(sk) = socket2::Socket::new(
            socket2::Domain::IPV6,
            socket2::Type::DGRAM,
            Some(socket2::Protocol::UDP),
        ) else {
            continue;
        };
        let _ = sk.set_only_v6(true);
        let _ = sk.set_multicast_if_v6(idx);
        let _ = sk.set_multicast_loop_v6(true);
        if sk
            .bind(&std::net::SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, 0)).into())
            .is_err()
        {
            continue;
        }
        let dst = std::net::SocketAddr::V6(std::net::SocketAddrV6::new(
            DISCOVERY_GROUP_V6,
            dest_port,
            0,
            idx,
        ));
        if sk.send_to(packet, &socket2::SockAddr::from(dst)).is_ok() {
            sent = true;
        }
    }
    sent
}

/// IPv6 监听: 与 v4 同端口但 v6only, 加入 link-local 自定义多播组。
/// 没有 IPv6 / 端口被占用时静默降级, 不影响 v4 发现。
pub(crate) fn ensure_discovery_v6(port: u16, my_gen: u64) {
    let sk = match socket2::Socket::new(
        socket2::Domain::IPV6,
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    ) {
        Ok(s) => s,
        Err(_) => return,
    };
    let _ = sk.set_only_v6(true);
    let _ = sk.set_reuse_address(true);
    let _ = sk.set_multicast_loop_v6(true);
    if sk
        .bind(&std::net::SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, port)).into())
        .is_err()
    {
        return;
    }
    let sock: UdpSocket = sk.into();
    let _ = sock.set_read_timeout(Some(Duration::from_secs(1)));
    let mut joined = false;
    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for it in ifaces {
            let if_addrs::IfAddr::V6(v6) = it.addr else {
                continue;
            };
            if v6.ip.is_loopback() || discovery_iface_skipped(&it.name) {
                continue;
            }
            if let Some(idx) = it.index.or_else(|| iface_index(&it.name)) {
                if sock.join_multicast_v6(&DISCOVERY_GROUP_V6, idx).is_ok() {
                    joined = true;
                }
            }
        }
    }
    DISCOVERY_V6_JOINED.store(joined, Ordering::SeqCst);
    let listener = match sock.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let reply_sock = sock.try_clone().ok();
    std::thread::spawn(move || {
        let mut buf = [0u8; 2048];
        let mut last_rescan = std::time::Instant::now();
        let mut last_reply: HashMap<std::net::IpAddr, std::time::Instant> = HashMap::new();
        let mut last_probe_reply: HashMap<std::net::IpAddr, std::time::Instant> = HashMap::new();
        loop {
            if last_rescan.elapsed() >= Duration::from_secs(30) {
                last_rescan = std::time::Instant::now();
                let mut any = false;
                if let Ok(ifs) = if_addrs::get_if_addrs() {
                    for it in ifs {
                        let if_addrs::IfAddr::V6(v6) = it.addr else {
                            continue;
                        };
                        if v6.ip.is_loopback() || discovery_iface_skipped(&it.name) {
                            continue;
                        }
                        if let Some(idx) = it.index.or_else(|| iface_index(&it.name)) {
                            if listener.join_multicast_v6(&DISCOVERY_GROUP_V6, idx).is_ok() {
                                any = true;
                            }
                        }
                    }
                }
                if any {
                    DISCOVERY_V6_JOINED.store(true, Ordering::SeqCst);
                }
            }
            let Ok((n, src)) = listener.recv_from(&mut buf) else {
                // 超时窗内检查停机(v4 线程同款): 本代被取消则收包线程退出(重启服务时重拉)
                if discovery_cancelled(my_gen) {
                    return;
                }
                continue;
            };
            // Ok 分支同样要检查停机: 持续有 v6 宣告流量时 recv_from 恒 Ok,
            // 缺检查会让停服后的旧线程永不退出并一直持有 socket(深检 P2-1)
            if discovery_cancelled(my_gen) {
                return;
            }
            if src.ip().is_loopback() || !is_running() || !discovery_packet_admit(src.ip()) {
                continue;
            }
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(&buf[..n]) else {
                continue;
            };
            let t = v.get("t").and_then(|x| x.as_str()).unwrap_or("announce");
            if t == "probe" {
                if is_lan_peer(src.ip())
                    && v.get("app").and_then(|x| x.as_str()) == Some(DISCOVERY_APP)
                    && !is_self_discovery_packet(v.get("id").and_then(|x| x.as_str()), src.ip())
                {
                    let due = last_probe_reply
                        .get(&src.ip())
                        .map(|at| at.elapsed() >= Duration::from_millis(500))
                        .unwrap_or(true);
                    if due {
                        if let (Some(s), Some(pkt)) = (reply_sock.as_ref(), announce_packet_bytes())
                        {
                            // 必须保留 src 的 scope id: fe80:: 目标没有 scope 时 send 直接失败
                            let mut dst = src;
                            dst.set_port(reply_port(&v));
                            let _ = s.send_to(&pkt, dst);
                            last_probe_reply.insert(src.ip(), std::time::Instant::now());
                            if last_probe_reply.len() > 128 {
                                trim_throttle_map(
                                    &mut last_probe_reply,
                                    Duration::from_secs(1),
                                    128,
                                );
                            }
                        }
                    }
                }
                continue;
            }
            if t == "bye" {
                let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
                if is_lan_peer(src.ip())
                    && !id.is_empty()
                    && !is_self_discovery_packet(Some(id), src.ip())
                {
                    let mut map = multicast_peers().lock().unwrap_or_else(|e| e.into_inner());
                    let tok = v.get("tok").and_then(|x| x.as_str()).unwrap_or("").trim();
                    let same = map
                        .get(id)
                        .map(|d| {
                            // 空令牌 bye 不再放行: 旧版兼容会让任何知道 id 的人
                            // 用空 tok 删掉条目, 为随后抢注腾位置。
                            d.ip == source_ip_string(src) && !d.token.is_empty() && d.token == tok
                        })
                        .unwrap_or(false);
                    if same && map.remove(id).is_some() {
                        drop(map);
                        schedule_devices_changed();
                        broadcast_devices_presence();
                    }
                }
                continue;
            }
            let res = ingest_peer_packet_ex(&v, src);
            if res.new_device || res.changed {
                schedule_devices_changed();
            }
            // 所有在线态更新统一走 1s 合并: changed 也直接全量广播时,
            // 一个 busy/昵称交替的伪造包就能把设备表塞满所有 WS。
            if res.new_device || res.changed || res.heard {
                schedule_devices_presence();
            }
            if !is_lan_peer(src.ip()) {
                continue;
            }
            let due = last_reply
                .get(&src.ip())
                .map(|at| at.elapsed() >= Duration::from_secs(15))
                .unwrap_or(true);
            if due {
                if let (Some(s), Some(pkt)) = (reply_sock.as_ref(), announce_packet_bytes()) {
                    let mut dst = src;
                    dst.set_port(reply_port(&v));
                    let _ = s.send_to(&pkt, dst);
                    last_reply.insert(src.ip(), std::time::Instant::now());
                    if last_reply.len() > 128 {
                        trim_throttle_map(&mut last_reply, Duration::from_secs(15), 128);
                    }
                }
            }
        }
    });
}

pub(crate) fn ensure_discovery() {
    // 测试进程不加入多播、不发宣告: 否则 cargo test 会在开发机局域网
    // 广播一台"幽灵设备"(N2-1)
    if cfg!(test) {
        return;
    }
    // 先取新一代再判 STARTED: 已有线程在跑(旧代)时提前返回无害 —— 新代数只是
    // 让下次 stop 的停机盖多盖一层。真正要拉线程时, 新代线程不受旧 CANCEL_GEN 影响。
    let my_gen = DISCOVERY_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    if DISCOVERY_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    // 端口顺延: 53318 被占用时依次尝试 53319..53321; 每个实例只绑一个接收端口,
    // 发送端向整个范围发, 因此同机多实例/端口冲突时仍能互相发现。
    let mut picked: Option<(UdpSocket, u16)> = None;
    let mut last_err = String::new();
    for port in DISCOVERY_PORT..=DISCOVERY_PORT_LAST {
        match UdpSocket::bind(("0.0.0.0", port)) {
            Ok(s) => {
                picked = Some((s, port));
                break;
            }
            Err(e) => last_err = format!("{e}"),
        }
    }
    let Some((sock, active_port)) = picked else {
        DISCOVERY_STARTED.store(false, Ordering::SeqCst);
        set_discovery_error(format!(
            "发现端口 {DISCOVERY_PORT}-{DISCOVERY_PORT_LAST} 均被占用或不可用: {last_err}"
        ));
        push_log_warn(format!(
            "局域网设备发现不可用（端口 {DISCOVERY_PORT}-{DISCOVERY_PORT_LAST}）：{last_err}"
        ));
        return;
    };
    DISCOVERY_ACTIVE_PORT.store(active_port, Ordering::Relaxed);
    push_log(format!(
        "设备发现监听 UDP {active_port}（可用顺延范围 {DISCOVERY_PORT}-{DISCOVERY_PORT_LAST}）"
    ));
    ensure_discovery_v6(active_port, my_gen);
    {
        let _ = sock.set_multicast_loop_v4(true); // 同机多实例测试; 自身包会按 id 忽略
        let _ = sock.set_multicast_ttl_v4(1); // 只留在局域网
        let _ = sock.set_broadcast(true); // Android 过滤组播时的广播兜底
        let _ = sock.set_read_timeout(Some(Duration::from_secs(1)));

        let mut joined = false;
        // 启动时已入组的接口地址: 交给收包线程做基线, 之后 rejoin 出现新地址才算"切网"
        let mut joined_ifaces: std::collections::HashSet<Ipv4Addr> =
            std::collections::HashSet::new();
        if let Ok(ifaces) = if_addrs::get_if_addrs() {
            for it in ifaces {
                if let if_addrs::IfAddr::V4(v4) = it.addr {
                    // 与 v6 监听/发送侧一致: VPN/虚拟网卡不 join, 否则隧道侧(docker/
                    // tailscale/utun)的宣告会被收包线程受理并登记进"附近设备"(审查 S2)
                    if v4.ip.is_loopback() || discovery_iface_skipped(&it.name) {
                        continue;
                    }
                    if sock.join_multicast_v4(&DISCOVERY_GROUP, &v4.ip).is_ok() {
                        joined = true;
                        joined_ifaces.insert(v4.ip);
                    }
                }
            }
        }
        if !joined {
            joined = sock
                .join_multicast_v4(&DISCOVERY_GROUP, &Ipv4Addr::UNSPECIFIED)
                .is_ok();
        }
        DISCOVERY_JOINED.store(joined, Ordering::SeqCst);
        if !joined {
            set_discovery_error("加入局域网多播组失败，其他 CC Flash 设备可能无法自动出现");
            push_log_warn(
                "局域网设备自动发现不可用，其他 CC Flash 设备可能无法自动出现".into(),
            );
        }

        let listener = match sock.try_clone() {
            Ok(s) => s,
            Err(e) => {
                DISCOVERY_STARTED.store(false, Ordering::SeqCst);
                set_discovery_error(format!("多播监听初始化失败: {e}"));
                push_log_warn(format!("设备发现初始化失败：{e}"));
                return;
            }
        };
        // 单播回包用的发送端: 收到谁的报文就回谁一份自己的宣告。
        // 只靠多播时, 某些 AP 隔离/防火墙存在"对方能收到我、我收不到对方"的单向
        // 通路; 单播回包让双方都能在 5s 内补齐设备表。
        let reply_sock = sock.try_clone().ok();

        std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            let mut last_rescan = std::time::Instant::now();
            let mut joined_ifaces = joined_ifaces;
            // 每个来源的单播回包节流: 同一设备最多 15s 回一次, 避免 N 台设备
            // 互发宣告形成无谓的 N² 流量。
            let mut last_reply: HashMap<std::net::IpAddr, std::time::Instant> = HashMap::new();
            let mut last_probe_reply: HashMap<std::net::IpAddr, std::time::Instant> =
                HashMap::new();
            loop {
                // 切 Wi-Fi / 插拔网卡后, 新接口需要重新 join 组播组, 否则只能发广播、
                // 收不到别人(设备列表 180s 后清空, 直到重启 App)。每 30s 幂等 rejoin。
                if last_rescan.elapsed() >= Duration::from_secs(30) {
                    last_rescan = std::time::Instant::now();
                    let mut any = false;
                    // 新出现的接口地址(切 Wi-Fi / 插网线 / 开热点): 与上次 rejoin 对比
                    let mut new_iface = false;
                    if let Ok(ifs) = if_addrs::get_if_addrs() {
                        for it in ifs {
                            if let if_addrs::IfAddr::V4(v4) = it.addr {
                                if !v4.ip.is_loopback()
                                    && !discovery_iface_skipped(&it.name)
                                    && listener.join_multicast_v4(&DISCOVERY_GROUP, &v4.ip).is_ok()
                                {
                                    any = true;
                                    if joined_ifaces.insert(v4.ip) {
                                        new_iface = true;
                                    }
                                }
                            }
                        }
                    }
                    if any {
                        DISCOVERY_JOINED.store(true, Ordering::SeqCst);
                        set_discovery_error("");
                    }
                    // 新接口入组成功: 立刻三连发宣告 + 分级扫描, 让新网段的对端不用等
                    // 3s 心跳也能看到本机; 放独立线程, 不占收包循环。
                    if new_iface {
                        std::thread::spawn(|| {
                            announce_burst();
                            scan_if_silent(false);
                        });
                    }
                }
                let (n, src) = match listener.recv_from(&mut buf) {
                    Ok(v) => v,
                    // 超时窗内检查停机: 本代被取消则整个收包线程退出(重启服务时重拉)
                    Err(_) if discovery_cancelled(my_gen) => return,
                    Err(_) => continue,
                };
                if src.ip().is_loopback() {
                    continue;
                }
                if discovery_cancelled(my_gen) {
                    return;
                }
                // 服务已停止时不再刷新设备表(广播线程同样会停)
                if !is_running() || !discovery_packet_admit(src.ip()) {
                    continue;
                }
                let Ok(v) = serde_json::from_slice::<serde_json::Value>(&buf[..n]) else {
                    continue;
                };
                let t = v.get("t").and_then(|x| x.as_str()).unwrap_or("announce");
                // 主动探测: 立即单播回自己的宣告(1s/来源限流), 不再等 15s 常规回包节流
                if t == "probe" {
                    if is_lan_peer(src.ip())
                        && v.get("app").and_then(|x| x.as_str()) == Some(DISCOVERY_APP)
                        && !is_self_discovery_packet(v.get("id").and_then(|x| x.as_str()), src.ip())
                    {
                        let due = last_probe_reply
                            .get(&src.ip())
                            .map(|at| at.elapsed() >= Duration::from_millis(500))
                            .unwrap_or(true);
                        if due {
                            if let (Some(s), Some(pkt)) =
                                (reply_sock.as_ref(), announce_packet_bytes())
                            {
                                let mut dst = src;
                                dst.set_port(reply_port(&v));
                                let _ = s.send_to(&pkt, dst);
                                last_probe_reply.insert(src.ip(), std::time::Instant::now());
                                if last_probe_reply.len() > 128 {
                                    trim_throttle_map(
                                        &mut last_probe_reply,
                                        Duration::from_secs(1),
                                        128,
                                    );
                                }
                            }
                        }
                    }
                    continue;
                }
                // 正常退出: 同 IP 同 id 才能移除, 防止伪造 bye 清掉别人
                if t == "bye" {
                    let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
                    if is_lan_peer(src.ip())
                        && !id.is_empty()
                        && !is_self_discovery_packet(Some(id), src.ip())
                    {
                        let mut map = multicast_peers().lock().unwrap_or_else(|e| e.into_inner());
                        let tok = v.get("tok").and_then(|x| x.as_str()).unwrap_or("").trim();
                        let same = map
                            .get(id)
                            .map(|d| {
                                // 空令牌 bye 不再放行: 旧版兼容会让任何知道 id 的人
                                // 用空 tok 删掉条目, 为随后抢注腾位置。
                                d.ip == source_ip_string(src)
                                    && !d.token.is_empty()
                                    && d.token == tok
                            })
                            .unwrap_or(false);
                        if same && map.remove(id).is_some() {
                            drop(map);
                            schedule_devices_changed();
                            broadcast_devices_presence();
                        }
                    }
                    continue;
                }
                let res = ingest_peer_packet_ex(&v, src);
                if res.new_device || res.changed {
                    schedule_devices_changed();
                }
                // 所有在线态更新统一走 1s 合并: changed 也直接全量广播时,
                // 一个 busy/昵称交替的伪造包就能把设备表塞满所有 WS。
                if res.new_device || res.changed || res.heard {
                    schedule_devices_presence();
                }
                // 单播回包只发给局域网来源: 公网伪造包不回, 避免把本机信息发到外网。
                if !is_lan_peer(src.ip()) {
                    continue;
                }
                // 单播回包: 新增来源立即回, 已知来源 15s 一次。reply_sock 绑定在
                // 0.0.0.0:DISCOVERY_PORT, 对端按来源端口 53318 接收。
                let due = last_reply
                    .get(&src.ip())
                    .map(|t| t.elapsed() >= Duration::from_secs(15))
                    .unwrap_or(true);
                if due {
                    if let (Some(s), Some(pkt)) = (reply_sock.as_ref(), announce_packet_bytes()) {
                        let _ = s.send_to(&pkt, (src.ip(), reply_port(&v)));
                        last_reply.insert(src.ip(), std::time::Instant::now());
                        if last_reply.len() > 128 {
                            // 防止大量伪造源地址把表撑大; 按时间淘汰而不是全清
                            trim_throttle_map(&mut last_reply, Duration::from_secs(15), 128);
                        }
                    }
                }
            }
        });

        std::thread::spawn(move || {
            let mut last_unicast = std::time::Instant::now();
            let mut last_scan_check = std::time::Instant::now();
            loop {
                // 广播前看"实际绑定"而不是偏好: 服务停在仅 127.0.0.1(桌面端关闭局域网、
                // 或启动失败回落)时不广播本机 —— 否则其他设备会在列表里看到它却连不上。
                // 移动端自 v1.2.4 起始终开放局域网(由自动令牌兜底), 这里只是统一走同一闸门。
                if let Some(bytes) = announce_packet_bytes() {
                    for port in DISCOVERY_PORT..=DISCOVERY_PORT_LAST {
                        // 逐网卡显式指定出口, 避免 Wi-Fi + VPN/虚拟网卡时走错接口
                        let per_iface = send_announcement_on_all_interfaces(&bytes, port);
                        if !per_iface {
                            let _ = sock.send_to(&bytes, (DISCOVERY_GROUP, port));
                        }
                        // 广播兜底: 部分 Android 网络默认过滤组播, 广播在多数家用路由器仍可达
                        let _ = sock.send_to(&bytes, (Ipv4Addr::new(255, 255, 255, 255), port));
                    }
                }
                // 已知 peer 直接单播心跳：绕过 Android/企业 Wi-Fi 的单向组播过滤。
                send_unicast_announcements();
                // 即使没有新报文，也每 3s 推一次权威在线态：保证设备静默 12s 后，
                // 前端不依赖 HTTP 轮询也能准时从 online 切成 offline。
                broadcast_devices_presence();
                // 单播 probe 兼容旧版对端：新 peer 直接收 announce，旧 peer 只有
                // probe 回包才会主动回 announce；5s 一次确保 last_seen 不会被 12s 宽限判离线。
                if last_unicast.elapsed() >= Duration::from_secs(5) {
                    last_unicast = std::time::Instant::now();
                    send_unicast_probes();
                }
                // 分级发现兜底: 每 60s 检查一次, 零确认才扫网段(函数内有间隔与门控)。
                if last_scan_check.elapsed() >= Duration::from_secs(60) {
                    last_scan_check = std::time::Instant::now();
                    scan_if_silent(false);
                }
                for _ in 0..30 {
                    if discovery_cancelled(my_gen) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                if discovery_cancelled(my_gen) {
                    return;
                }
            }
        });
    }
}

pub(crate) async fn device_hello(
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
    Json(body): Json<HelloIn>,
) -> Response {
    let ip = normalize_peer(addr.ip());
    let nickname = body
        .nickname
        .unwrap_or_default()
        .trim()
        .chars()
        .filter(|c| *c != '\0')
        .take(NICK_MAX_CHARS)
        .collect::<String>();
    let nickname = if nickname.is_empty() {
        "未命名设备".into()
    } else {
        nickname
    };
    // 只有本机页面(回环)的昵称用于 UDP 广播; 远程浏览器没有自己的监听端口,
    // 不再登记为"可发送目标"(旧实现把 ip:本服务端口 当成对方地址, 点击必然失败)。
    if ip.is_loopback() {
        set_local_name(&nickname);
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

pub(crate) async fn device_list() -> Response {
    let now = now_f64();
    Json(serde_json::json!({
        "devices": device_list_json(now),
        "discovery": discovery_status_json(),
        // 最近 50 条发现日志(新→旧): 诊断弹窗直接展示, 不另开接口
        "log": discovery_log_json(50),
    }))
    .into_response()
}

/// 单来源发现包准入: 正常设备每 5s 一包, 50 包/秒足够; 挡住 UDP 洪泛占锁/刷列表。
pub(crate) const DISCOVERY_PACKETS_PER_SEC: u32 = 50;
/// 限流表条目硬上限: 正常局域网设备数远低于此; 超过即视为伪造源洪泛, 整表清空
pub(crate) const DISCOVERY_RATE_TABLE_MAX: usize = 4096;
/// 限流表条目: (窗口内计数, 窗口起点, 插入序 seq —— 超限 trim 用, 见
/// discovery_packet_admit)
type DiscoveryRateEntry = (u32, std::time::Instant, u64);

pub(crate) fn discovery_packet_rate(
) -> &'static Mutex<HashMap<std::net::IpAddr, DiscoveryRateEntry>> {
    static RATE: OnceLock<Mutex<HashMap<std::net::IpAddr, DiscoveryRateEntry>>> = OnceLock::new();
    RATE.get_or_init(|| Mutex::new(HashMap::new()))
}
pub(crate) fn discovery_packet_admit(peer: std::net::IpAddr) -> bool {
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    static LAST_CLEAN_MS: AtomicU64 = AtomicU64::new(0);
    // 插入序单调计数(遍2 P3-10): 超限时保留最新 4096 条, 不能整表清空
    static INSERT_SEQ: AtomicU64 = AtomicU64::new(0);
    let now = std::time::Instant::now();
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let mut m = discovery_packet_rate()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // 旧实现每个包都对 >256 的表做一次 retain; 大量伪造源时 O(n) 扫描把
    // UDP 线程钉死。清理最多 1s 一次, 与限流窗口同粒度。
    if m.len() > PROBE_TABLE_CAP
        && now_ms.saturating_sub(LAST_CLEAN_MS.load(AtomicOrdering::Relaxed)) >= 1000
    {
        m.retain(|_, (_, t, _)| now.duration_since(*t).as_secs() < 2);
        // 硬上限与速率无关: 伪造多源洪泛时 2s 窗口内条目数由攻击速率决定,
        // 清理只能压到"2s × 源速率", 表仍可瞬态膨胀到几十万条(审查 S3)。
        // 超限保留最新 4096 条(按插入序 trim)而非 clear —— 整表清空会把合法
        // 设备的已用配额一并抹掉, 攻击者恰好借清空窗口重置配额(遍2 P3-10)。
        if m.len() > DISCOVERY_RATE_TABLE_MAX {
            let max_seq = m.values().map(|(_, _, seq)| *seq).max().unwrap_or(0);
            let cutoff = max_seq.saturating_sub(DISCOVERY_RATE_TABLE_MAX as u64);
            m.retain(|_, (_, _, seq)| *seq > cutoff);
        }
        LAST_CLEAN_MS.store(now_ms, AtomicOrdering::Relaxed);
    }
    let seq = INSERT_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let e = m.entry(rate_key(peer)).or_insert((0, now, seq));
    if now.duration_since(e.1).as_millis() >= 1000 {
        // 窗口刷新时同步刷新插入序(遍A低9): 否则长期在线设备的旧 seq 条目
        // 会在"保留最新 4096"trim 中被优先淘汰, 合法限流计数被洗掉
        *e = (0, now, seq);
    } else {
        e.2 = seq;   // 窗口内命中也刷新 seq, 防活跃条目被判旧
    }
    if e.0 >= DISCOVERY_PACKETS_PER_SEC {
        return false;
    }
    e.0 = e.0.saturating_add(1);
    true
}

/// 限流键: IPv6 按 /64 聚合 —— 同一网段内轮换接口地址(隐私扩展)不能刷新配额。
/// v4(mapped 已折回)无轮换诉求, 仍按单地址计。
pub(crate) fn rate_key(peer: std::net::IpAddr) -> std::net::IpAddr {
    // 双栈监听下 IPv4 客户端是 ::ffff:a.b.c.d; 若不先折回纯 v4, pin_prefix6
    // 会取前 8 字节(全 0)得到 "::", 所有 IPv4 设备共用同一个限流/连接桶。
    let peer = normalize_peer(peer);
    pin_prefix6(peer).unwrap_or(peer)
}

pub(crate) const DISCOVERY_PROBE_PER_MIN: u32 = 30;
pub(crate) fn discovery_probe_rate(
) -> &'static Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>> {
    static RATE: OnceLock<Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>>> =
        OnceLock::new();
    RATE.get_or_init(|| Mutex::new(HashMap::new()))
}
pub(crate) fn discovery_probe_allow(peer: std::net::IpAddr) -> bool {
    let now = std::time::Instant::now();
    let mut m = discovery_probe_rate()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if m.len() > PROBE_TABLE_CAP {
        m.retain(|_, (_, t)| now.duration_since(*t).as_secs() < 60);
    }
    let e = m.entry(rate_key(peer)).or_insert((0, now));
    // 固定窗口: e.1 是窗口起点, 只有窗口过期才重置。旧实现每次成功都刷新 e.1,
    // 结果不是"N 次/分钟", 而是"突发 N 次后整窗封禁"(额度耗尽后要等最后一次成功满 60s)。
    if now.duration_since(e.1).as_secs() >= 60 {
        *e = (0, now);
    }
    if e.0 >= DISCOVERY_PROBE_PER_MIN {
        return false;
    }
    e.0 = e.0.saturating_add(1);
    true
}

#[derive(serde::Deserialize)]
pub(crate) struct ProbeIn {
    ip: Option<String>,
    /// 仅用户主动点击「扫描」时允许网段扫描；WS 重连/自动探测走分级门控。
    scan: Option<bool>,
    /// 短代码(参考 LocalSend hashtag): "251" → 对本机每个 /24 前缀拼成 x.x.x.251 发单播探测。
    #[serde(default)]
    code: Option<String>,
}

pub(crate) async fn discovery_probe(
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
    body: Option<Json<ProbeIn>>,
) -> Response {
    let peer = normalize_peer(addr.ip());
    if !discovery_probe_allow(peer) {
        return err(StatusCode::TOO_MANY_REQUESTS, "扫描过于频繁，请稍后再试");
    }
    // 手动探测: 指定局域网 IP 时只向该地址发单播 probe, 用于绕过交换机/防火墙
    // 对多播与广播的过滤; 不填则沿用全局多播+广播+历史地址探测。
    let body = body.map(|Json(b)| b);
    if let Some(raw) = body.as_ref().and_then(|b| b.ip.clone()) {
        let Ok(ip) = raw.trim().parse::<std::net::IpAddr>() else {
            return err(StatusCode::BAD_REQUEST, "IP 格式不正确");
        };
        if !is_lan_peer(ip) {
            return err(StatusCode::BAD_REQUEST, "只支持局域网 IP");
        }
        let sent = tokio::task::spawn_blocking(move || send_probe_to(ip))
            .await
            .unwrap_or(false);
        if !sent {
            return err(
                StatusCode::SERVICE_UNAVAILABLE,
                "探测包发送失败，请检查服务是否运行",
            );
        }
        push_log(format!("手动单播探测 {ip} ← {}", peer_display(&peer)));
        discovery_log_push("probe", &ip.to_string(), "", "手动单播探测".into());
        return Json(serde_json::json!({
            "ok": true, "port": discovery_active_port(), "target": ip.to_string()
        }))
        .into_response();
    }
    // 短代码/网段扫描是放大面(一次请求数千 UDP 包), 只接受本机发起: 桌面壳走 127.0.0.1,
    // 移动壳 apiBase 也是回环。局域网其他设备的 scan:true 降级为普通探测(仍可被发现)。
    let local = peer.is_loopback();
    if let Some(code) = body.as_ref().and_then(|b| b.code.clone()) {
        if !local {
            return err(StatusCode::FORBIDDEN, "短代码探测仅限本机");
        }
        let code = code.trim().trim_start_matches('#').to_string();
        let targets = short_code_targets(&code);
        if targets.is_empty() {
            return err(StatusCode::BAD_REQUEST, "短代码应为 1-254 的数字");
        }
        let desc: Vec<String> = targets.iter().map(|t| t.to_string()).collect();
        let sent = tokio::task::spawn_blocking(move || {
            targets
                .iter()
                .filter(|t| send_probe_to(std::net::IpAddr::V4(**t)))
                .count()
        })
        .await
        .unwrap_or(0);
        discovery_log_push(
            "probe",
            &desc.join(" "),
            "",
            format!("短代码 #{code} → 探测 {}", desc.join(", ")),
        );
        return Json(serde_json::json!({
            "ok": sent > 0, "port": discovery_active_port(), "targets": desc
        }))
        .into_response();
    }
    // 用户主动刷新: 宣告三连发 + 立即探测 + 不受门控的网段扫描。
    // WS 重连/自动探测(scan 缺省): 只走多播/广播/缓存地址, 网段扫描交给分级门控。
    let manual = body.as_ref().and_then(|b| b.scan).unwrap_or(false) && local;
    tokio::task::spawn_blocking(move || {
        if manual {
            announce_burst();
            send_discovery_probe();
            scan_if_silent(true);
            discovery_log_push("refresh", "", "", "手动刷新：宣告三连发 + 网段扫描".into());
        } else {
            send_discovery_probe();
            scan_if_silent(false);
        }
    })
    .await
    .ok();
    Json(serde_json::json!({ "ok": true, "port": discovery_active_port() })).into_response()
}

/// 文件 → 上传者昵称(目录摘要 + 相对路径为键)。重启后由文件事件历史补齐。
/// 用途: 其他设备在时间线里看到的文件卡片能显示上传者头像, 与聊天消息一致。
/// seq 为全局单调插入序号: 容量触顶时按"最旧插入"淘汰, 不再整体 clear()
/// (审查 P3-4: 批量上传 1 万文件的合法用户会瞬间丢掉全部归属映射)。
#[derive(Clone)]
pub(crate) struct UpMeta {
    pub(crate) val: String,
    pub(crate) seq: u64,
}

pub(crate) static META_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
pub(crate) fn next_meta_seq() -> u64 {
    META_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// 淘汰 seq 最小的条目直到 len <= keep(每次 O(n) 扫描, 触发频率 = 每 1/10 容量一次)
pub(crate) fn evict_oldest_meta(m: &mut HashMap<String, UpMeta>, keep: usize) {
    while m.len() > keep {
        let Some(oldest) = m.iter().min_by_key(|(_, e)| e.seq).map(|(k, _)| k.clone()) else {
            break;
        };
        if m.remove(&oldest).is_none() {
            break;
        }
    }
}

pub(crate) fn uploaders() -> &'static Mutex<HashMap<String, UpMeta>> {
    static UP: OnceLock<Mutex<HashMap<String, UpMeta>>> = OnceLock::new();
    UP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 目录摘要 + 文件相对路径 → 上传者稳定 id(内存态; 重启后由文件事件历史补齐)
pub(crate) fn uploader_senders() -> &'static Mutex<HashMap<String, UpMeta>> {
    static S: OnceLock<Mutex<HashMap<String, UpMeta>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct UploadDone {
    pub(crate) name: String,
    pub(crate) size: u64,
    ts: f64,
    #[serde(default)]
    pub(crate) publication: Option<UploadPublication>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) share_run: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct UploadPublication {
    pub(crate) root: (PathBuf, UploadObject),
    pub(crate) file: UploadObject,
    pub(crate) modified: SystemTime,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UploadObject {
    device: u64,
    inode: u64,
    created: SystemTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    windows_id: Option<[u8; 16]>,
}

impl UploadObject {
    #[cfg(unix)]
    pub(crate) fn from_metadata(meta: &std::fs::Metadata) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        (meta.ino() != 0).then_some(Self {
            device: meta.dev(),
            inode: meta.ino(),
            created: meta.created().ok()?,
            windows_id: None,
        })
    }

    #[cfg(windows)]
    pub(crate) fn from_handle(file: &std::fs::File, meta: &std::fs::Metadata) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
        };
        let mut info = FILE_ID_INFO::default();
        // The live handle identifies the object; a path lookup after closing it cannot.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                (&mut info as *mut FILE_ID_INFO).cast(),
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            )
        };
        let id = info.FileId.Identifier;
        if ok == 0 || id == [0; 16] {
            return None;
        }
        Some(Self {
            device: info.VolumeSerialNumber,
            inode: 0,
            created: meta.created().ok()?,
            windows_id: Some(id),
        })
    }

    pub(crate) fn read_path(path: &Path) -> Option<(std::fs::Metadata, Self)> {
        #[cfg(unix)]
        {
            let meta = std::fs::metadata(path).ok()?;
            let object = Self::from_metadata(&meta)?;
            Some((meta, object))
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
            };
            let file = std::fs::OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(path)
                .ok()?;
            let meta = file.metadata().ok()?;
            let object = Self::from_handle(&file, &meta)?;
            Some((meta, object))
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = path;
            None
        }
    }

    pub(crate) fn share_root(share: &Path) -> Option<(PathBuf, Self)> {
        let canonical = std::fs::canonicalize(share).ok()?;
        let (meta, object) = Self::read_path(&canonical)?;
        meta.is_dir().then_some((canonical, object))
    }
}

impl UploadDone {
    pub(crate) fn still_published(&self, share: &Path) -> bool {
        let Some(publication) = &self.publication else {
            return false;
        };
        let Some(root) = UploadObject::share_root(share) else {
            return false;
        };
        if root != publication.root {
            return false;
        }
        let Some(path) = safe_join_existing(&root.0, &self.name) else {
            return false;
        };
        UploadObject::read_path(&path).is_some_and(|(meta, object)| {
            meta.is_file()
                && meta.len() == self.size
                && meta.modified().ok() == Some(publication.modified)
                && object == publication.file
        })
    }
}

/// 上传幂等账本: 客户端响应丢失后重试前先查这里, 已完成则直接标记成功,
/// 避免同名文件被自动顺延成 `xxx(1)` 产生重复。
pub(crate) fn upload_results_file() -> PathBuf {
    port_pref_file().with_file_name("upload-results.json")
}

pub(crate) fn upload_results() -> &'static Mutex<HashMap<String, UploadDone>> {
    static M: OnceLock<Mutex<HashMap<String, UploadDone>>> = OnceLock::new();
    M.get_or_init(|| {
        Mutex::new({
            // 服务重启后仍要认得"响应丢失前已完成"的记录, 否则重试会再传出 xxx(1)(B2-15)。
            // 测试进程不加载用户账本, 保持用例隔离(N2-1 同源)
            #[cfg(not(test))]
            {
                std::fs::read(upload_results_file())
                    .ok()
                    .and_then(|b| serde_json::from_slice::<HashMap<String, UploadDone>>(&b).ok())
                    .unwrap_or_default()
            }
            #[cfg(test)]
            {
                HashMap::new()
            }
        })
    })
}

/// 落盘采用 1s 尾随单飞: 批量上传不逐条写盘, 崩溃最多丢最近 1 秒的记录
// 账本落盘仲裁(2027-01-01 深检 P1): 与 chat/clip/file-events/favorites 同款
// "快照+取号同临界区 + 专用保存锁 + seq 仲裁" —— 此前本表是全仓库唯一
// PENDING 先清后写且 flush 直写无互斥的持久化, 旧快照可覆盖新快照,
// "响应丢失重试"的幂等回执回滚会生成 xxx(1) 重复文件。
fn upload_results_write_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}
fn upload_results_seq() -> &'static std::sync::atomic::AtomicU64 {
    static SEQ: OnceLock<std::sync::atomic::AtomicU64> = OnceLock::new();
    SEQ.get_or_init(|| std::sync::atomic::AtomicU64::new(0))
}
fn upload_results_saved() -> &'static std::sync::atomic::AtomicU64 {
    static SAVED: OnceLock<std::sync::atomic::AtomicU64> = OnceLock::new();
    SAVED.get_or_init(|| std::sync::atomic::AtomicU64::new(0))
}
/// 快照与取号必须在同一临界区: 分离时在途调度线程可用更大序号标记本快照为已保存
pub(crate) fn upload_results_snapshot_with_seq() -> Option<(u64, Vec<u8>)> {
    let m = upload_results().lock().unwrap_or_else(|e| e.into_inner());
    serde_json::to_vec(&*m).ok().map(|bytes| {
        (upload_results_seq().fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1, bytes)
    })
}
pub(crate) fn upload_results_write_locked(path: &std::path::Path, seq: u64, bytes: &[u8]) {
    let _g = upload_results_write_lock().lock().unwrap_or_else(|e| e.into_inner());
    if upload_results_saved().load(std::sync::atomic::Ordering::SeqCst) >= seq {
        return; // 已有更新快照落盘, 旧快照直接丢弃
    }
    if write_secret_atomic(path, bytes).is_err() {
        push_receipt_persist_fail();
        return;
    }
    upload_results_saved().store(seq, std::sync::atomic::Ordering::SeqCst);
}

pub(crate) fn schedule_upload_results_save() {
    #[cfg(test)]
    return;
    #[cfg(not(test))]
    {
        static PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if PENDING.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(1));
            // 先放行 pending 再快照: 快照期间的新记录会再排一次, 不丢
            PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
            if let Some((seq, bytes)) = upload_results_snapshot_with_seq() {
                // 原子写 + seq 仲裁: 旧快照不覆盖新快照; 掉电留半截 JSON 时
                // 启动解析失败按空账本处理, 之后响应丢失重试会生成 xxx(1) 重复文件。
                upload_results_write_locked(&upload_results_file(), seq, &bytes);
            }
        });
    }
}

pub(crate) fn record_upload_result(
    id: &str,
    name: &str,
    size: u64,
    publication: Option<UploadPublication>,
    share_run: Option<String>,
) {
    let id = id.trim();
    if id.is_empty() {
        return;
    }
    let mut m = upload_results().lock().unwrap_or_else(|e| e.into_inner());
    let now = now_f64();
    // 时钟回拨保护(遍B低3): now 前跳 >24h 会把刚写入的记录连同全表 retain 掉,
    // 客户端"丢失响应后重试"落空 → 同名文件重复顺延。ts 在未来(>now)的条目保留。
    m.retain(|_, r| now - r.ts < 24.0 * 3600.0 || r.ts > now);
    if m.len() > 2000 {
        // 按时间淘汰最旧, 不再整体清空: 批量上传 >2000 个文件时清空会让
        // 最近上传的幂等键也丢失, 响应丢失重试立刻产生重复文件。
        let mut old: Vec<(String, f64)> = m.iter().map(|(k, r)| (k.clone(), r.ts)).collect();
        old.sort_by(|a, b| a.1.total_cmp(&b.1));
        for (k, _) in old.into_iter().take(m.len().saturating_sub(1500)) {
            m.remove(&k);
        }
    }
    m.insert(
        id.chars().take(64).collect(),
        UploadDone {
            name: name.to_string(),
            size,
            ts: now,
            publication,
            share_run,
        },
    );
    drop(m);
    schedule_upload_results_save();
}

#[track_caller]
pub(crate) fn log_admit(peer: std::net::IpAddr) -> bool {
    log_admit_key(rate_key(peer))
}

// ---- 手动地址簿(仅本机控制接口): 添加过的 ip:port 永久参与单播探测 ---- //

#[derive(serde::Deserialize)]
pub(crate) struct FavoriteIn {
    ip: String,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    nickname: String,
}
pub(crate) async fn ctrl_favorites_list() -> Response {
    let f = favorites().lock().unwrap_or_else(|e| e.into_inner());
    Json(serde_json::json!({ "favorites": f.iter().cloned().collect::<Vec<_>>() })).into_response()
}
pub(crate) async fn ctrl_favorites_add(body: Option<Json<FavoriteIn>>) -> Response {
    let Some(Json(b)) = body else {
        return err(StatusCode::BAD_REQUEST, "缺少参数");
    };
    let ip =
        b.ip.trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .replace("%25", "%")
            .to_string();
    let Ok(parsed) = ip
        .split_once('%')
        .map(|(h, _)| h)
        .unwrap_or(&ip)
        .parse::<std::net::IpAddr>()
    else {
        return err(StatusCode::BAD_REQUEST, "IP 格式不正确");
    };
    if !is_lan_peer(parsed) {
        return err(StatusCode::BAD_REQUEST, "只支持局域网 IP");
    }
    let port = b.port.unwrap_or(DEFAULT_PORT);
    if !(1024..=65535).contains(&port) {
        return err(StatusCode::BAD_REQUEST, "端口应在 1024-65535");
    }
    let nickname: String = b
        .nickname
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(24)
        .collect();
    let added = {
        let mut f = favorites().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = f.iter_mut().find(|x| x.ip == ip) {
            old.port = port;
            if !nickname.is_empty() {
                old.nickname = nickname.clone();
            }
            false
        } else {
            if f.len() >= FAVORITES_MAX {
                return err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    format!("地址簿最多 {FAVORITES_MAX} 条"),
                );
            }
            f.push(FavoriteAddr {
                ip: ip.clone(),
                port,
                nickname: nickname.clone(),
            });
            true
        }
    };
    favorites_save();
    let label = if nickname.is_empty() {
        ip.clone()
    } else {
        nickname
    };
    discovery_log_push(
        "favorite",
        &ip,
        &label,
        if added {
            "已加入地址簿，将持续单播探测".into()
        } else {
            "地址簿条目已更新".into()
        },
    );
    push_log(format!(
        "地址簿{}: {ip}:{port}",
        if added { "新增" } else { "更新" }
    ));
    // 立即探测一次, 不等下一个 5s 周期
    if let Ok(v4) = ip.parse::<Ipv4Addr>() {
        let _ = tokio::task::spawn_blocking(move || send_probe_to(std::net::IpAddr::V4(v4))).await;
    } else if let Ok(v6) = ip
        .split_once('%')
        .map(|(h, _)| h)
        .unwrap_or(&ip)
        .parse::<std::net::Ipv6Addr>()
    {
        let _ = tokio::task::spawn_blocking(move || send_probe_to(std::net::IpAddr::V6(v6))).await;
    }
    Json(serde_json::json!({ "ok": true, "added": added })).into_response()
}
pub(crate) async fn ctrl_favorites_remove(body: Option<Json<FavoriteIn>>) -> Response {
    let Some(Json(b)) = body else {
        return err(StatusCode::BAD_REQUEST, "缺少参数");
    };
    let ip = b.ip.trim().to_string();
    let removed = {
        let mut f = favorites().lock().unwrap_or_else(|e| e.into_inner());
        let before = f.len();
        f.retain(|x| x.ip != ip);
        before != f.len()
    };
    if removed {
        favorites_save();
        discovery_log_push("favorite", &ip, "", "已从地址簿移除".into());
    }
    Json(serde_json::json!({ "ok": true, "removed": removed })).into_response()
}

/// 从 User-Agent 猜测设备类型(仅用于日志展示)。
pub(crate) fn device_kind(ua: &str) -> String {
    for (kw, label) in [
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Android", "Android"),
        ("MicroMessenger", "微信内置"),
        ("Macintosh", "Mac"),
        ("Windows", "Windows"),
        ("Linux", "Linux"),
    ] {
        if ua.contains(kw) {
            return label.to_string();
        }
    }
    "未知设备".into()
}

/// 浏览器跨源防护: 阻断"恶意网页借用户浏览器打本机服务"(drive-by CSRF/数据外带)。
/// 无鉴权的局域网定位不变, 但至少不能让互联网上的任意页面操作本机接口:
/// - Host 必须是 IP 或 localhost(挡 DNS 重绑定);
/// - 带 Origin 的请求(浏览器跨源/预检后真实请求)只放行 自身 / WebView(tauri://localhost、tauri.localhost);
/// - 无 Origin 的非浏览器客户端(curl、局域网 App)不受影响。
///
/// 从 Host / Origin 的 host 部分提取 IP 字面量(支持 `[v6]:port` 形态)。
/// v4-mapped IPv6 统一折回 v4, 否则 `[::ffff:192.168.1.5]` 与 `192.168.1.5`
/// 会被当成两个不同地址(同源判断失败、私网判定失效)。
pub(crate) fn host_literal_ip(host: &str) -> Option<std::net::IpAddr> {
    let raw = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next()?
    } else {
        host.split(':').next()?
    };
    // 链路本地 IPv6 的 Host 可能是 [fe80::1%25en0]:1688; %25(URL) 或 %(系统 zone)
    // 都必须先剥掉再 parse，否则发现到的 fe80 设备所有 API 都会被判 Host 非法。
    let literal = raw.split('%').next().unwrap_or(raw);
    let ip = literal.parse().ok()?;
    Some(normalize_peer(ip))
}

/// 返回值: `Ok(cross_lan)` = 放行, 且是否为"局域网跨设备"来源
/// (true 时中间件不得因源地址是本机而豁免 PIN, 否则恶意页面可借同机浏览器打本机服务)。
// axum 的 Response 作为 Err 类型是框架惯例(Box 化反而要改所有调用方的 .into_response())
#[allow(clippy::result_large_err)]
pub(crate) fn browser_origin_guard(req: &axum::extract::Request) -> Result<bool, Response> {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    // IPv6 字面量 Host("[::1]:1688")不能按 ':' 硬切(会截出 "[")——必须先判括号形态,
    // 从原始 host 上取 "]" 之前的 "[::1" 解析; 只有非括号 Host 才按 ':' 摘端口
    let host_ip = host_literal_ip(host);
    // 允许: IP / localhost。曾放行 *.local —— 但同 Wi-Fi 攻击者可自架 mDNS 应答:
    // 先让受害者从攻击者机器加载页面, 再把 evil.local 重绑到受害者 IP, 页面同源
    // 请求直连其本机服务(源地址是本机 → is_local_source 豁免 pin), 攻击者 JS 即可
    // 拿到无码的 files/upload/delete。二维码/地址栏给的都是 IP, 收紧不损失正常路径
    let host_ok = host_ip.is_some() || host.split(':').next().unwrap_or("") == "localhost";
    if !host_ok {
        return Err(err(StatusCode::BAD_REQUEST, "非法的 Host"));
    }
    if let Some(origin) = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
    {
        // 全部精确匹配: 子串匹配可被 tauri.localhost.evil.com 绕过(该域名合法注册即含此子串),
        // 叠加 CorsLayer::permissive 的 ACAO:* 后攻击者 JS 可读取全部响应
        let self_ok = origin == format!("http://{host}")
            || shell_origin(origin)
            // tauri dev: 窗口加载自 devServer(5173)。仅 debug 构建放行 ——
            // release 下放行"本机任意端口"会让本机任何网页跨源读数据/启停服务
            || (cfg!(debug_assertions)
                && (origin.starts_with("http://localhost:")
                    || origin.starts_with("http://127.0.0.1:")));
        let origin_ip = origin
            .strip_prefix("http://")
            .or_else(|| origin.strip_prefix("https://"))
            .map(|r| r.split('/').next().unwrap_or(""))
            .and_then(host_literal_ip);
        let origin_lan = origin_ip
            .map(|ip| is_lan_peer(ip) || ip.is_loopback())
            .unwrap_or(false);
        let host_is_lan = host_ip
            .map(|ip| is_lan_peer(ip) || ip.is_loopback())
            .unwrap_or(false);
        // 局域网设备互发(附近设备)唯一放开面:
        // 目标必须是私网 IP 且不能是 loopback, 来源与目标也不能是同一 IP。
        // 这样恶意局域网页面既不能借浏览器打 127.0.0.1, 也不能伪装成"同机页面";
        // 并且返回 cross_lan 让中间件对这些请求不豁免 PIN。
        let cross_lan = !self_ok
            && origin_lan
            && host_is_lan
            && !host_ip.map(|ip| ip.is_loopback()).unwrap_or(false)
            && origin_ip != host_ip;
        if !self_ok && !cross_lan {
            return Err(err(StatusCode::FORBIDDEN, "跨源请求被拒绝"));
        }
        return Ok(cross_lan);
    }
    Ok(false)
}

/// 日志脱敏: 查询串里的访问码不落日志(日志可能被截图/复制分享, 码一泄即失效)
pub(crate) fn mask_pin(query: &str) -> String {
    query
        .split('&')
        .map(|kv| {
            if kv.starts_with("pin=") {
                "pin=***"
            } else if kv.starts_with("ticket=") {
                "ticket=***"
            } else if kv.starts_with("media=") {
                "media=***"
            } else {
                kv
            }
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// 判定请求来源是否为本机: 回环地址, 或源地址是本机任一网卡的地址。
/// 同一台电脑的浏览器用局域网 IP 访问本机服务时(如 http://10.x.x.x:1688),
/// TCP 源地址是本机网卡 IP 而非 127.0.0.1 —— 只判回环会把"坐在电脑前的人"当成
/// 远程设备锁在访问码外面。伪造该源地址需完成 TCP 握手(收不到 SYN-ACK), 不可冒充
/// 是否私网/链路本地地址: 公网 IPv6(或被路由到公网的地址)默认不允许无配对码访问,
/// 避免主机有公网 IPv6 时把共享目录暴露到互联网。
pub(crate) fn is_lan_peer(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            // 100.64.0.0/10 是运营商级 NAT / Tailscale 使用的共享地址段,
            // 不属于 RFC1918; 不认它会把远程访问用户当成公网直接 403。
            let o = v4.octets();
            v4.is_private()
                || v4.is_link_local()
                || v4.is_loopback()
                || (o[0] == 100 && (o[1] & 0xc0) == 0x40)
        }
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            v6.is_loopback()
                || (s[0] & 0xfe00) == 0xfc00   // fc00::/7 ULA
                || (s[0] & 0xffc0) == 0xfe80 // fe80::/10 link-local
        }
    }
}

/// 本机网卡地址集合缓存(3s TTL): is_local_source 位于 UDP 收包线程与 HTTP 中间件
/// 两条高频路径, 逐次 get_if_addrs()(macOS=sysctl 全量网卡枚举)可被高频宣告打满
/// 单核(2027-01-01 深检 P1疑似)。网卡变化的自愈延迟 ≤3s; 伪造本机源地址需完成
/// TCP 握手, 3s 窗口不构成绕过面。
fn local_ip_set_cached() -> std::collections::HashSet<std::net::IpAddr> {
    static CACHE: OnceLock<Mutex<(Option<std::time::Instant>, std::collections::HashSet<std::net::IpAddr>)>> =
        OnceLock::new();
    let mut guard = CACHE
        .get_or_init(|| Mutex::new((None, std::collections::HashSet::new())))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let fresh = guard
        .0
        .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(3));
    if !fresh {
        let set = if_addrs::get_if_addrs()
            .map(|ifs| ifs.iter().map(|i| i.ip()).collect())
            .unwrap_or_default();
        *guard = (Some(std::time::Instant::now()), set);
    }
    guard.1.clone()
}

pub(crate) fn is_local_source(ip: std::net::IpAddr) -> bool {
    if ip.is_loopback() {
        return true;
    }
    // 精确匹配本机网卡地址集合(3s 缓存)。旧实现用"能否 bind 到该地址"判定,
    // 在 net.ipv4.ip_nonlocal_bind=1 等环境下远端地址也能 bind 成功,
    // 会把所有远端请求当本机从而整体绕过访问码。
    local_ip_set_cached().contains(&ip)
}

/// 双栈监听([::])下 IPv4 连接的源地址是 v4-mapped 形态(::ffff:a.b.c.d), 而
/// is_loopback()/is_private()/UDP 绑定探测都只认纯 v4 —— 127.0.0.1 会被控制接口
/// 误判成远程设备 403(桌面窗口的日志面板因此一直拉不到), 同机浏览器会被访问码误拦。
/// 统一折回纯 v4 再判定; 真实 IPv6 客户端(非映射形态)原样保留
pub(crate) fn normalize_peer(ip: std::net::IpAddr) -> std::net::IpAddr {
    match ip {
        std::net::IpAddr::V6(v6) => v6.to_ipv4_mapped().map(std::net::IpAddr::V4).unwrap_or(ip),
        _ => ip,
    }
}

pub(crate) const RECEIVER_HEADER: &str = "x-receiver-id";
pub(crate) const RECEIVER_CHECK: &str = "/api/receiver-check";

pub(crate) fn shell_origin(origin: &str) -> bool {
    matches!(
        origin,
        "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost"
    )
}

// Ordinary same-server browser operations have no selected peer. Once a target
// is specified, never downgrade an invalid/ambiguous header to untargeted use.
pub(crate) fn check_receiver(headers: &HeaderMap, required: bool) -> Result<(), StatusCode> {
    let mut ids = headers.get_all(RECEIVER_HEADER).iter();
    match ids.next() {
        None if required => Err(StatusCode::PRECONDITION_REQUIRED),
        None => Ok(()),
        Some(id) if ids.next().is_none() && id.as_bytes() == discovery_id().as_bytes() => Ok(()),
        Some(_) => Err(StatusCode::CONFLICT),
    }
}

pub(crate) async fn receiver_check() -> Response {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "receiverId": discovery_id(), "v": PROTO_VERSION })),
    )
        .into_response()
}

/// 请求日志中间件: 每个 HTTP 请求记一行(方法/路径/状态/耗时/来源)。
/// 高频轮询噪音不记录, 清单见 config.rs 的 NOISY_GET_PATHS
/// (与前端 config.js 的轮询路径一一对应, 前端调整轮询时需同步)。
pub(crate) async fn log_middleware(
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
    Extension(run): Extension<ShareRun>,
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let peer = normalize_peer(addr.ip());
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    // Host/Origin 校验只作用于 API/WS: 静态页面仍允许用主机名访问, 但页面内的
    // 每个数据读写都走 API 的严格校验 —— DNS rebinding 能加载页面也拿不到数据。
    let is_api = path == "/api" || path.starts_with("/api/") || path == "/ws";
    let mut cross_lan_origin = false;
    if is_api {
        match browser_origin_guard(&req) {
            Ok(v) => cross_lan_origin = v,
            Err(resp) => return resp,
        }
        let probe = path == RECEIVER_CHECK && method == "GET";
        let directed_post = method == "POST"
            && matches!(path.as_str(), "/api/chat" | "/api/upload")
            && (cross_lan_origin
                || (req
                    .headers()
                    .get(header::ORIGIN)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(shell_origin)
                    && !is_local_source(peer)));
        if let Err(status) = check_receiver(req.headers(), probe || directed_post) {
            return err(status, "目标设备未指定或已更改，请重新发现设备");
        }
        // Only this read-only LAN check is available before PIN authentication.
        // Older receivers may serve the SPA fallback: clients must verify the JSON ID.
        if probe && is_lan_peer(peer) {
            return next.run(req).await;
        }
    }
    // 无访问令牌时禁止跨设备 Origin: 否则恶意局域网页面可借受害者浏览器
    // (源地址=受害者本机, 默认豁免 PIN)绕过 AP 隔离读取/删除本机文件。
    // Tauri 壳(tauri://localhost)与同源页面不是 cross_lan, 不受影响。
    if cross_lan_origin
        && access_pin()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none()
    {
        // 无令牌时只放行“投递类”POST(附近设备发消息/文件)。读列表、下载、删除、
        // 生成分享票据等一律拒绝 —— 否则恶意局域网页面可借同机浏览器读取/删除/外带。
        let deliver = method.as_str() == "POST" && (path == "/api/upload" || path == "/api/chat");
        if deliver {
            // 浏览器跨站页面(恶意网页借受害者浏览器)不允许直接投递:
            // 无 Origin 的原生客户端/同源页面不受影响; Sec-Fetch-Site 由浏览器强制附带,
            // 普通 <form>/fetch/beacon 无法伪造为 same-origin。
            let sfs = req
                .headers()
                .get("sec-fetch-site")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if sfs == "cross-site" {
                return err(
                    StatusCode::FORBIDDEN,
                    "跨站页面不允许直接投递，请在应用内发送",
                );
            }
        }
        if !deliver {
            return err(StatusCode::FORBIDDEN, "跨源请求需要目标设备开启访问令牌");
        }
    }
    // 移动端控制接口只走应用内 Tauri 命令: 127.0.0.1 在 Android 上不按应用隔离,
    // 同机任意 App 都能调 HTTP 控制面(停服/读日志)。桌面端仍需 HTTP 日志面板。
    // 地址簿(favorites)无启停副作用且移动壳需要它(收藏附近设备 = 置顶 + 写入地址簿),
    // 不受"移动端控制接口只走 Tauri 命令"约束, 但仍受下面的回环 + Sec-Fetch-Site 门控
    // (2026-12-02 深查 P1-2: 此前移动壳收藏必 403, 地址簿在 Android/iOS 完全不可用)
    let is_favorites = path.starts_with("/api/control/favorites");
    if path.starts_with("/api/control/") && mobile_client_only() && !is_favorites {
        return err(StatusCode::FORBIDDEN, "移动端控制接口仅限应用内命令");
    }
    // 控制接口(启停/日志/清空)仅限本机: 桌面壳走 127.0.0.1 回环或 Tauri 命令,
    // 局域网任意设备可 curl 调用的话, 任何人能关停服务/读走全部活动日志(文件名+IP+聊天预览)
    if path.starts_with("/api/control/") && !peer.is_loopback() {
        return err(StatusCode::FORBIDDEN, "控制接口仅限本机访问");
    }
    // 控制接口有副作用。浏览器跨站请求(<a ping>、sendBeacon)可能不带 Origin,
    // 但会带 Sec-Fetch-Site —— 不拦的话恶意页面点一下链接就能停服/清空审计日志。
    if path.starts_with("/api/control/") {
        let sfs = req
            .headers()
            .get("sec-fetch-site")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        // 只拦"无 Origin 且跨站"的请求(<a ping> 等简单请求): 桌面壳的
        // tauri://localhost 跨源调用会带 Origin, 不能被误伤(日志面板/启停)。
        let has_origin = req.headers().contains_key(header::ORIGIN);
        if !has_origin && (sfs == "cross-site" || sfs == "same-site") {
            return err(StatusCode::FORBIDDEN, "控制接口拒绝跨站请求");
        }
    }
    let query = req.uri().query().unwrap_or("").to_string();
    let read = method == "GET" || method == "HEAD";
    let file_read = read && path.starts_with("/api/download/");
    let upload_request = (method == "POST" && path == "/api/upload")
        || (read && path == "/api/upload_status");
    // Reject a stale condition before consuming a download ticket or admitting an upload body.
    if (file_read || upload_request)
        && !run.accepts_optional(req.headers(), file_read.then_some(query.as_str()))
    {
        return err(StatusCode::PRECONDITION_FAILED, "共享会话已切换，请刷新文件列表");
    }
    // v5 viewer 凭证路径自带一次性 ticket / HttpOnly resume Cookie，并在宿主端
    // 二次批准；不能让全站访问码覆盖这条专用认证链。宿主管理动作仍只走 Tauri IPC。
    let share_viewer_credential = path == "/api/share/v5/claim" || path == "/ws/share";
    // 访问码(可选, 设置页开启): 非本机来源的 API/WS 请求必须携带 ?pin= 或 X-Access-Pin。
    // 本机来源(回环 + 本机网卡地址, 覆盖"同机浏览器经局域网 IP 访问")豁免 ——
    // 在电脑前的人本就拥有完全控制权; 安卓/iOS 壳走 127.0.0.1 同样命中。
    // 例外: 局域网跨设备 Origin(附近设备互发)即使 TCP 源地址是本机(受害者浏览器
    // 代发), 也绝不豁免 PIN —— 否则恶意局域网页面可借同机浏览器无码操作服务。
    // 静态页面不走此中间件, 网页端先加载页面再由 401 引导输入访问码
    // 移动端开启访问令牌后, loopback 也不再豁免: 127.0.0.1 在 Android 上不按应用
    // 隔离, 同机其他 App 不能凭"本机来源"直接读写/停服。移动壳页面通过 Tauri 命令
    // 取得本机码并自动放进 X-Access-Pin; 浏览器访问时正常输入配对码。
    // 移动端只要启用了访问令牌，就对所有来源强制校验 —— 包括本机网卡 IP。
    // Android/iOS 的 127.0.0.1 不按应用隔离，同机其他 App 改连本机 Wi-Fi IP
    // 时源地址会命中 is_local_source；只锁 loopback 会留下完整绕过口。
    let mobile_pin_required = mobile_client_only()
        && access_pin()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
    if is_api && (cross_lan_origin || mobile_pin_required || !is_local_source(peer)) {
        // 公网地址(非私网/链路本地)默认必须带访问令牌: 主机有公网 IPv6 且防火墙
        // 未拦入站时, 旧行为会把共享目录直接暴露给互联网。私网/本机仍零配置直连。
        if !is_lan_peer(peer)
            && access_pin()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none()
        {
            return err(
                StatusCode::FORBIDDEN,
                "公网地址访问需先在电脑端「CC设置」开启访问令牌",
            );
        }
        // 分享票据先于访问码校验: 票据是一次性、绑定单文件的下载凭证 ——
        // 若放在 pin 之后, 开启访问码时仅带 ?ticket= 的分享链接会先吃 401,
        // 接收方被迫索要全站配对码, 与"链接仅授权下载该文件"的承诺矛盾
        if path.starts_with("/api/download/") {
            // 媒体会话: 缩略图/预览共用, IP 绑定 + 10min, 可重复 HEAD/GET/Range。
            // 只用于读取, 不授予上传/删除/API 能力; 无效则继续走票据/访问码。
            // 加固(媒体"绑文件"的等价安全面): 令牌只放行 inline=1 且目标在预览白名单
            // 的读取 —— 令牌泄露不再等于 exe/zip 等整目录可下, 仍需票据或访问码。
            if let Some(raw) = query.split('&').find_map(|kv| kv.strip_prefix("media=")) {
                let tok = percent_encoding::percent_decode_str(raw)
                    .decode_utf8_lossy()
                    .to_string();
                if media_session_allows(&tok, peer) {
                    let wants_inline = query.split('&').any(|kv| kv == "inline=1");
                    let media_name = path
                        .strip_prefix("/api/download/")
                        .unwrap_or("")
                        .split('?')
                        .next()
                        .unwrap_or("");
                    if wants_inline
                        && ticket_path_name(media_name).is_some_and(|s| is_inline_safe(&s))
                    {
                        return next.run(req).await;
                    }
                    // 不满足 → 落回票据/访问码路径(有票/有码的正常请求不受影响)
                }
            }
            // 单次剥离前缀(与 handler 的 AxPath 对齐): trim_start_matches 会循环剥,
            // /api/download/api/download/x 会被剥成 x 造成票据绑定错位(#3)
            let raw_path = path.strip_prefix("/api/download").unwrap_or("");
            // HEAD 只是预检, 不消费票据; GET 先原子取出票据再执行, 失败(4xx/5xx)放回。
            // 这样并发 GET 只有一个能拿到票据, 一次性承诺不再有 TOCTOU 窗口。
            if method == "HEAD" {
                if valid_ticket(&query, raw_path).await.is_some() {
                    ticket_fails()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&rate_key(peer));
                    return next.run(req).await;
                }
            } else if let Some((id, ticket)) = take_ticket(&query, raw_path).await {
                ticket_fails()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&rate_key(peer));
                let res = next.run(req).await;
                if !(method == "GET" && res.status().is_success()) {
                    put_ticket(id, ticket);
                } else {
                    // 记下"已消费": Safari 媒体/PDF 查看器还会发后续 Range 请求
                    remember_ticket(&id, &ticket, peer);
                }
                // 分支提前 return 会跳过末尾的请求日志: 一次性分享链接被谁消费必须留审计痕迹
                // (只记文件路径与状态, 票据值不进日志); 失败记 err 级, 面板一行见成败
                let ticket_name =
                    percent_encoding::percent_decode_str(raw_path).decode_utf8_lossy();
                push_log_lvl_mod(
                    "文件传输",
                    if res.status().is_success() { "info" } else { "err" },
                    format!(
                        "下载 {ticket_name}（分享链接）→ {} ← {}",
                        res.status().as_u16(),
                        peer_display(&peer)
                    ),
                );
                return res;
            }
            // 已消费票据的后续 Range 请求(分段预览/断点续传): 同票、同 IP、同文件、
            // 文件内容未变才放行; 无 Range 的第二次整包下载仍然 401。
            if method == "GET"
                && req.headers().get(header::RANGE).is_some()
                && query.split('&').any(|kv| kv.starts_with("ticket="))
            {
                // 不能把 &Request 跨 await 传入(内部 Body 非 Sync, 会让中间件 future 非 Send)
                let range_hdr = req
                    .headers()
                    .get(header::RANGE)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                let reusable = match query_ticket_value(&query).zip(ticket_path_name(raw_path)) {
                    Some((id, name)) => {
                        reserve_recent_range(&id, &name, peer, range_hdr.as_deref()).await
                    }
                    None => None,
                };
                if let Some(reservation) = reusable {
                    req.extensions_mut().insert(reservation);
                    return next.run(req).await;
                }
            }
            // 无效/已消费票据(取票失败): 无论 pin 开关都按探测限流并 401 —— 关闭访问
            // 令牌时「一次性/下载即焚」语义同样成立(此前 pin-off 可无限重放)。
            // 可复用的 Range 续传已在上方分支放行, 走到这里的一律拒绝。
            if query.split('&').any(|kv| kv.starts_with("ticket=")) {
                if !ticket_admit(peer) {
                    return err(
                        StatusCode::TOO_MANY_REQUESTS,
                        "分享链接尝试过于频繁，请稍后再试",
                    );
                }
                return err(
                    StatusCode::UNAUTHORIZED,
                    "分享链接已失效或已消费，请重新获取分享链接",
                );
            }
        }
        let pin_enabled = access_pin()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(pin) = pin_enabled.filter(|_| !share_viewer_credential) {
            let given = query
                .split('&')
                .filter_map(|kv| kv.strip_prefix("pin="))
                .map(|v| {
                    percent_encoding::percent_decode_str(v)
                        .decode_utf8_lossy()
                        .to_string()
                })
                // 先出现空 pin= 时继续找后面的非空值(旧书签/二次拼接链接)
                .find(|v| !v.is_empty())
                .or_else(|| {
                    req.headers()
                        .get("X-Access-Pin")
                        .and_then(|v| v.to_str().ok())
                        .map(String::from)
                });
            let ok = ct_eq(given.as_deref().unwrap_or(""), &pin);
            // 爆破防护: 只统计"实际提交了配对码"的尝试(未配对设备的无码轮询不计,
            // 否则正常页面十几秒把自己轰进锁定)。带码连续失败达阈值后按 IP 指数退避。
            // 锁定窗内一律 429 —— 正确码也必须拒: 若放行, 对/错码的响应可区分,
            // 攻击者伪造 Accept: text/html(导航形态)即可全速逐个试码, 退避形同虚设。
            // 逐 IP 计数使攻击者只能锁住自己的源地址, 不存在"锁害他人"; 窗不因
            // 轰炸延长(pin_admit 锁定中不记数), 到期自动解, 最短 15s 对真人无感
            // 只有真正提交了配对码才进入失败计数；无码请求直接走 401，
            // 否则正常页面轮询会把自己轰进退避锁定。
            let admitted = if given.is_some() {
                // 局域网来源的全局焦油坑: 失败累计后每次尝试先睡 1-5s,
                // 拖慢"轮换源地址 + 8 次免费额度"的暴力穷举。公网来源已有
                // 全局失败预算, 不再叠加延迟。
                if is_lan_peer(peer) {
                    let d = pin_lan_delay_for_peer(peer);
                    if !d.is_zero() {
                        tokio::time::sleep(d).await;
                    }
                }
                pin_admit(peer, ok)
            } else {
                true
            };
            let is_nav = method == "GET"
                && req
                    .headers()
                    .get(header::ACCEPT)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|a| a.contains("text/html"));
            if !admitted {
                // 导航请求(地址栏/表单)回可重新提交的 HTML 表单页, 其余回 JSON;
                // 两者状态码同为 429 —— 不给"这次码对没对"的任何信号
                if is_nav {
                    let esc = path
                        .replace('&', "&amp;")
                        .replace('"', "&quot;")
                        .replace('<', "&lt;")
                        .replace('>', "&gt;");
                    let html = format!(
                        "<!DOCTYPE html><html><head><meta charset=\"utf-8\">\
                         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
                         <title>尝试过于频繁</title></head>\
                         <body style=\"font-family:-apple-system,'PingFang SC','Microsoft YaHei',sans-serif;background:#0d1017;color:#e1e4ed;display:flex;min-height:100vh;align-items:center;justify-content:center;margin:0\">\
                         <div style=\"background:#161b26;border:1px solid rgba(255,255,255,0.08);border-radius:14px;padding:30px 26px;max-width:340px;width:88%;text-align:center\">\
                         <h1 style=\"font-size:18px;margin:0 0 8px\">尝试过于频繁</h1>\
                         <p style=\"font-size:13px;color:#9ca3b8;margin:0 0 16px;line-height:1.6\">配对尝试过于频繁，请稍后再试</p>\
                         <form method=\"get\" action=\"{esc}\">\
                         <input name=\"pin\" required placeholder=\"配对码\" style=\"width:100%;box-sizing:border-box;padding:13px 12px;font-size:16px;text-align:center;letter-spacing:3px;border:1px solid rgba(255,255,255,0.1);border-radius:12px;background:rgba(255,255,255,0.06);color:#e1e4ed;outline:none\">\
                         <button type=\"submit\" style=\"width:100%;margin-top:14px;padding:13px 0;font-size:15px;font-weight:600;letter-spacing:8px;text-indent:8px;border:none;border-radius:12px;background:linear-gradient(135deg,#4f8af7,#7c6ff7);color:#fff;cursor:pointer\">配 对</button>\
                         </form></div></body></html>"
                    );
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        [(header::CONTENT_TYPE, "text/html; charset=utf-8".to_string())],
                        html,
                    )
                        .into_response();
                }
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(serde_json::json!({
                        "error": "配对尝试过于频繁，请稍后再试",
                        "pinRequired": true
                    })),
                )
                    .into_response();
            }
            if !ok {
                // 浏览器地址栏直接打开分享链接(导航请求, Accept 含 text/html)时返回可输入
                // 访问码的 HTML 中转页而非裸 JSON —— 拿到旧链接/未带码的接收方当场补输
                // 正确码即可继续下载; fetch(网页端)仍是 JSON, 由页面 401 弹框统一处理
                if is_nav {
                    // path 是线上原始(已编码)形态, 仅做 HTML 属性转义, 不得再走一次
                    // 百分号编码(否则 %E6.. 变 %25E6.. 双重编码指错文件)
                    let esc = path
                        .replace('&', "&amp;")
                        .replace('"', "&quot;")
                        .replace('<', "&lt;")
                        .replace('>', "&gt;");
                    let html = format!(
                        "<!DOCTYPE html><html><head><meta charset=\"utf-8\">\
                         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
                         <title>需要配对</title></head>\
                         <body style=\"font-family:-apple-system,'PingFang SC','Microsoft YaHei',sans-serif;background:#0d1017;color:#e1e4ed;display:flex;min-height:100vh;align-items:center;justify-content:center;margin:0\">\
                         <div style=\"background:#161b26;border:1px solid rgba(255,255,255,0.08);border-radius:14px;padding:30px 26px;max-width:340px;width:88%;text-align:center\">\
                         <h1 style=\"font-size:18px;margin:0 0 8px\">需要配对</h1>\
                         <p style=\"font-size:13px;color:#9ca3b8;margin:0 0 16px;line-height:1.6\">输入电脑「访问令牌」完成配对</p>\
                         <form method=\"get\" action=\"{esc}\">\
                         <input name=\"pin\" required placeholder=\"配对码\" style=\"width:100%;box-sizing:border-box;padding:13px 12px;font-size:16px;text-align:center;letter-spacing:3px;border:1px solid rgba(255,255,255,0.1);border-radius:12px;background:rgba(255,255,255,0.06);color:#e1e4ed;outline:none\">\
                         <button type=\"submit\" style=\"width:100%;margin-top:14px;padding:13px 0;font-size:15px;font-weight:600;letter-spacing:8px;text-indent:8px;border:none;border-radius:12px;background:linear-gradient(135deg,#4f8af7,#7c6ff7);color:#fff;cursor:pointer\">配 对</button>\
                         </form></div></body></html>"
                    );
                    return (
                        StatusCode::UNAUTHORIZED,
                        [(header::CONTENT_TYPE, "text/html; charset=utf-8".to_string())],
                        html,
                    )
                        .into_response();
                }
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(serde_json::json!({ "error": "需要配对码", "pinRequired": true })),
                )
                    .into_response();
            }
        }
    }
    // 昵称: 优先 X-Nickname 头, 其次 ?nick= 参数(浏览器端避免自定义头触发 CORS 预检)
    let qnick = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("nick="))
        .map(|v| {
            percent_encoding::percent_decode_str(v)
                .decode_utf8_lossy()
                .to_string()
        });
    // 日志昵称消毒: 剥 CR/LF 防伪造日志条目; 截断到 NICK_MAX(查询参数昵称不受 chat_post 截断约束)
    let nick: String = qnick
        .unwrap_or_else(|| {
            req.headers()
                .get("X-Nickname")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string()
        })
        .replace(['\r', '\n'], " ")
        .chars()
        .take(NICK_MAX_CHARS)
        .collect();
    let device = req
        .headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(device_kind)
        .unwrap_or_else(|| "未知设备".into());
    let started = std::time::Instant::now();
    let res = next.run(req).await;
    let noisy = (method == "GET" && NOISY_GET_PATHS.contains(&path.as_str()))
        // 静态资源/页面每开一次就十几条请求, 不进服务日志(只记 API/WS)
        || (!path.starts_with("/api") && path != "/ws")
        || path == "/favicon.ico"
        // 附近设备心跳: 每个客户端每 12s 一次 POST, 逐条记会刷爆日志环
        || (path == "/api/hello" && method == "POST")
        // 并行分片上传: 每个大文件几十个成功分片请求, 逐条记会把日志环冲爆;
        // 开始/完成/中断由 upload handler 自己记关键日志, 中间片仅失败时留痕
        || (path == "/api/upload" && method == "POST" && res.status().is_success())
        // 成功下载同样可被高频刷屏, 挤掉 PIN 锁定等安全事件; 只按来源采样记录
        || (path.starts_with("/api/download/") && res.status().is_success() && !log_admit(peer))
        // 审计防洪水: 4xx/5xx 失败请求按来源限流(每 IPv4/IPv6-/64 每分钟 60 条),
        // 否则未认证设备可用 2000+ 次 404 把 PIN 锁定/删除等事件挤出日志环,
        // handler bug 的 500 循环也能刷满 err 预留环
        || ((res.status().is_client_error() || res.status().is_server_error())
            && !log_admit(peer));
    if !noisy {
        let ms = started.elapsed().as_millis();
        let size = res
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .map(humans)
            .unwrap_or_else(|| "-".into());
        // 昵称完全由客户端自报, 只作展示不作身份: 标注"自称"避免被嫁祸到他人名下
        let who = if nick.is_empty() {
            device
        } else {
            format!("{nick}(自称)·{device}")
        };
        // 失败请求(4xx/5xx)记 err 级: 面板一行即见成败; err 落独立预留环,
        // 洪水挤不掉 warn 安全事件。5xx 的采样在上方 noisy 判定里。
        let level = if res.status().is_client_error() || res.status().is_server_error() {
            "err"
        } else {
            "info"
        };
        let (module, line) = match request_desc(method.as_str(), &path) {
            // 常用端点人话化: "下载 照片.png → 200 · 1.2 MB · 34ms ← 本机（…）"
            Some((module, d)) => (
                module,
                format!(
                    "{d} → {} · {size} · {ms}ms ← {}（{who}）",
                    res.status().as_u16(),
                    peer_display(&peer)
                ),
            ),
            // 未知路径回退原始形态(保留脱敏后的查询串), 归"服务"模块
            None => {
                let q = if query.is_empty() {
                    String::new()
                } else {
                    format!("?{}", mask_pin(&query))
                };
                (
                    "服务",
                    format!(
                        "{method} {path}{q} → {} {size} {ms}ms ← {}（{who}）",
                        res.status().as_u16(),
                        peer_display(&peer)
                    ),
                )
            }
        };
        push_log_lvl_mod(module, level, line);
    }
    res
}

/// 请求行的通俗描述: 常用端点映射人话动词, 未知路径返回 None(调用方按原样记)。
/// 文件名经百分号解码; 注入消毒(CR/LF 剥除)与长度截断由 push_log_lvl 统一兜底。
/// 返回 (功能模块, 通俗描述): 模块按请求类别归属, 让模块筛选真正可用。
fn request_desc(method: &str, path: &str) -> Option<(&'static str, String)> {
    let tail_name = |prefix: &str| -> Option<String> {
        let raw = path.strip_prefix(prefix)?;
        if raw.is_empty() {
            return None;
        }
        Some(percent_encoding::percent_decode_str(raw).decode_utf8_lossy().to_string())
    };
    match (method, path) {
        ("GET", p) if p.starts_with("/api/download/") => {
            Some(("文件传输", format!("下载 {}", tail_name("/api/download/")?)))
        }
        ("DELETE", p) if p.starts_with("/api/delete-bound/") => {
            Some(("文件传输", format!("删除文件 {}", tail_name("/api/delete-bound/")?)))
        }
        ("DELETE", p) if p.starts_with("/api/delete/") => {
            Some(("文件传输", format!("删除文件 {}", tail_name("/api/delete/")?)))
        }
        ("POST", "/api/upload") => Some(("文件传输", "上传文件".into())),
        ("POST", "/api/upload_cancel") => Some(("文件传输", "取消上传".into())),
        ("POST", "/api/share-ticket") => Some(("文件传输", "申请分享链接".into())),
        ("POST", "/api/media-session") => Some(("文件传输", "申请视频播放会话".into())),
        ("POST", "/api/chat") => Some(("聊天", "发送消息".into())),
        ("DELETE", p) if p.starts_with("/api/chat/") => Some(("聊天", "删除消息".into())),
        ("POST", "/api/clipboard") => Some(("剪贴板", "更新共享剪贴板".into())),
        ("DELETE", "/api/clipboard") => Some(("剪贴板", "清空共享剪贴板".into())),
        ("POST", "/api/discovery/probe") => Some(("设备发现", "探测局域网设备".into())),
        ("GET", "/api/receiver-check") => Some(("设备发现", "接收端连通性自检".into())),
        ("GET", "/ws") => Some(("实时通道", "建立实时通道".into())),
        _ => None,
    }
}

/// P3-1 可测化单测: 纯解析/纯决策层的对抗性用例。
/// 不依赖 UDP/网卡/全局表 —— 输入全部手工构造, 断言拒绝级联逐条成立。
#[cfg(test)]
mod ingest_pure_tests {
    use super::*;

    const NOW: f64 = 1_000_000.0;
    const TOK: &str = "a1b2c3d4";

    fn ann(id: &str, ip: &str, token: &str) -> PeerAnnounce {
        PeerAnnounce {
            id: id.into(),
            ip: ip.into(),
            port: 40917,
            nickname: "测试设备".into(),
            platform: "mac".into(),
            token: token.into(),
            caps: Vec::new(),
            busy: false,
            proto_v: PROTO_VERSION,
        }
    }
    fn dev(ip: &str, token: &str, last_seen: f64) -> DeviceInfo {
        DeviceInfo {
            id: "dev-A".into(),
            proto_v: PROTO_VERSION,
            ip: ip.into(),
            port: 40917,
            nickname: "旧昵称".into(),
            platform: "mac".into(),
            caps: Vec::new(),
            busy: false,
            last_seen,
            token: token.into(),
            reachable: None,
            reach_checked_at: 0.0,
        }
    }
    fn bind(ip: &str, token: &str, last_seen: f64) -> PeerBinding {
        PeerBinding {
            ip: ip.into(),
            token: token.into(),
            last_seen,
        }
    }
    fn pkt(id: &str, port: u64, tok: &str) -> serde_json::Value {
        serde_json::json!({"app": DISCOVERY_APP, "id": id, "name": "设备X", "port": port,
            "tok": tok, "platform": "win", "busy": false, "v": PROTO_VERSION})
    }
    fn parse_with_ip(v: &serde_json::Value, ip: &str) -> Option<PeerAnnounce> {
        parse_announce(v, format!("{ip}:51000").parse().unwrap())
    }

    // ---- 决策层: 拒绝级联 ----

    #[test]
    fn announce_caps_are_sanitized_and_remote_capability_is_exposed() {
        let mut v = pkt("dev-A", 1688, TOK);
        v["caps"] = serde_json::json!(["transfer", "REMOTE", "remote!!", "", 7, "chat-room"]);
        let parsed = parse_with_ip(&v, "192.168.1.5").expect("parse caps");
        assert_eq!(parsed.caps, vec!["transfer", "remote", "remote", "chat-room"]);
        let mut remote = dev("192.168.1.5", TOK, NOW);
        remote.caps = parsed.caps;
        let json = device_json(&remote, NOW);
        assert_eq!(json["remoteCapable"], true);
        assert_eq!(device_json(&dev("192.168.1.6", TOK, NOW), NOW)["remoteCapable"], false);
        // 旧版本/异常 caps 字段不拖垮解析
        let mut legacy = pkt("dev-B", 1688, TOK);
        legacy["caps"] = serde_json::json!("remote");
        assert!(parse_with_ip(&legacy, "192.168.1.7").expect("legacy parse").caps.is_empty());
    }

    #[test]
    fn direct_lan_peer_url_only_accepts_lan_hosts_and_valid_ports() {
        assert_eq!(
            direct_lan_peer_url("192.168.1.5", 1688).as_deref(),
            Some("http://192.168.1.5:1688")
        );
        assert_eq!(
            direct_lan_peer_url("fe80::1%en0", 1688).as_deref(),
            Some("http://[fe80::1]:1688")
        );
        assert_eq!(direct_lan_peer_url("192.168.1.5", 0), None);
        assert_eq!(direct_lan_peer_url("8.8.8.8", 1688), None);
        assert_eq!(direct_lan_peer_url("not-an-ip", 1688), None);
    }

    #[test]
    fn decision_new_device_clean_table_accepted() {
        assert_eq!(
            ingest_reject_reason(&ann("dev-A", "192.168.1.5", TOK), None, None, false, NOW),
            None
        );
    }

    #[test]
    fn decision_heartbeat_same_ip_same_token_accepted() {
        let prev = dev("192.168.1.5", TOK, NOW - 3.0);
        let b = bind("192.168.1.5", TOK, NOW - 3.0);
        assert_eq!(
            ingest_reject_reason(
                &ann("dev-A", "192.168.1.5", TOK),
                Some(&prev),
                Some(&b),
                false,
                NOW
            ),
            None
        );
    }

    #[test]
    fn decision_known_id_other_ip_wrong_token_rejected() {
        let prev = dev("192.168.1.5", TOK, NOW - 3.0);
        let b = bind("192.168.1.5", TOK, NOW - 3.0);
        assert!(ingest_reject_reason(
            &ann("dev-A", "192.168.1.9", "deadbeef"),
            Some(&prev),
            Some(&b),
            false,
            NOW
        )
        .is_some());
    }

    #[test]
    fn decision_fresh_binding_blocks_cross_ip_even_with_right_token() {
        let b = bind("192.168.1.5", TOK, NOW - 5.0);
        assert!(ingest_reject_reason(
            &ann("dev-A", "192.168.1.9", TOK),
            None,
            Some(&b),
            false,
            NOW
        )
        .is_some());
    }

    #[test]
    fn decision_stale_binding_allows_same_token_migration() {
        let b = bind("192.168.1.5", TOK, NOW - 91.0);
        assert_eq!(
            ingest_reject_reason(
                &ann("dev-A", "192.168.1.9", TOK),
                None,
                Some(&b),
                false,
                NOW
            ),
            None
        );
    }

    #[test]
    fn decision_v6_linklocal_to_ipv4_same_token_allowed() {
        let b = bind("fe80::1%en0", TOK, NOW - 5.0);
        assert_eq!(
            ingest_reject_reason(
                &ann("dev-A", "192.168.1.9", TOK),
                None,
                Some(&b),
                false,
                NOW
            ),
            None
        );
    }

    #[test]
    fn decision_v6_linklocal_to_ipv4_wrong_token_rejected() {
        let b = bind("fe80::1%en0", TOK, NOW - 5.0);
        assert!(ingest_reject_reason(
            &ann("dev-A", "192.168.1.9", "ffff"),
            None,
            Some(&b),
            false,
            NOW
        )
        .is_some());
    }

    #[test]
    fn decision_same_ip_token_downgrade_fresh_rejected() {
        let b = bind("192.168.1.5", TOK, NOW - 5.0);
        let prev = dev("192.168.1.5", TOK, NOW - 3.0);
        assert!(ingest_reject_reason(
            &ann("dev-A", "192.168.1.5", ""),
            Some(&prev),
            Some(&b),
            false,
            NOW
        )
        .is_some());
    }

    #[test]
    fn decision_same_ip_token_downgrade_stale_allowed() {
        let b = bind("192.168.1.5", TOK, NOW - 91.0);
        assert_eq!(
            ingest_reject_reason(&ann("dev-A", "192.168.1.5", ""), None, Some(&b), false, NOW),
            None
        );
    }

    #[test]
    fn decision_same_ip_other_id_eviction_rejected() {
        assert!(
            ingest_reject_reason(&ann("dev-B", "192.168.1.5", TOK), None, None, true, NOW)
                .is_some()
        );
    }

    #[test]
    fn decision_known_id_other_ip_empty_prev_token_legacy_allowed() {
        // 旧版兼容: 绑定/旧条目 token 为空时跨 IP 放行(历史行为, 显式固化)
        let prev = dev("192.168.1.5", "", NOW - 3.0);
        assert_eq!(
            ingest_reject_reason(
                &ann("dev-A", "192.168.1.9", "whatever"),
                Some(&prev),
                None,
                false,
                NOW
            ),
            None
        );
    }

    // ---- 解析层: 守卫与清洗 ----

    #[test]
    fn parse_rejects_wrong_app() {
        let v = serde_json::json!({"app": "other", "id": "dev-X", "port": 40917});
        assert!(parse_with_ip(&v, "192.168.1.5").is_none());
    }

    #[test]
    fn parse_rejects_public_source() {
        assert!(parse_with_ip(&pkt("dev-X", 40917, TOK), "8.8.8.8").is_none());
    }

    #[test]
    fn parse_rejects_system_zero_and_oversize_ports() {
        assert!(parse_with_ip(&pkt("dev-X", 1023, TOK), "192.168.1.5").is_none());
        assert!(parse_with_ip(&pkt("dev-X", 0, TOK), "192.168.1.5").is_none());
        assert!(parse_with_ip(&pkt("dev-X", 65536, TOK), "192.168.1.5").is_none());
        assert!(parse_with_ip(&pkt("dev-X", 1024, TOK), "192.168.1.5").is_some());
    }

    #[test]
    fn parse_rejects_empty_and_oversized_id() {
        assert!(parse_with_ip(&pkt("", 40917, TOK), "192.168.1.5").is_none());
        assert!(parse_with_ip(&pkt(&"x".repeat(65), 40917, TOK), "192.168.1.5").is_none());
    }

    #[test]
    fn parse_cleans_nickname_strips_control_bidi_caps_24_chars() {
        let name = format!("ab\u{7}\u{202E}cd{}", "长".repeat(30));
        let v =
            serde_json::json!({"app": DISCOVERY_APP, "id": "dev-X", "port": 40917, "name": name});
        let a = parse_with_ip(&v, "192.168.1.5").unwrap();
        assert_eq!(a.nickname.chars().count(), 24);
        assert!(!a.nickname.contains('\u{202E}'));
        assert!(a.nickname.starts_with("abcd"));
    }

    #[test]
    fn parse_filters_token_to_hex_and_caps_64() {
        let tok = format!("zz{}gg", "f".repeat(70));
        let v = serde_json::json!({"app": DISCOVERY_APP, "id": "dev-X", "port": 40917, "tok": tok});
        let a = parse_with_ip(&v, "192.168.1.5").unwrap();
        assert_eq!(a.token, "f".repeat(64));
    }

    #[test]
    fn parse_defaults_missing_fields() {
        let v = serde_json::json!({"app": DISCOVERY_APP, "id": "dev-X", "port": 40917});
        let a = parse_with_ip(&v, "192.168.1.5").unwrap();
        assert_eq!(a.nickname, "CC Flash 电脑");
        assert_eq!(a.proto_v, 0);
        assert!(!a.busy);
    }
}

/// 设备昵称缓存: 容量淘汰顺序 + 旧落盘格式(3 元组)向后兼容。
#[cfg(test)]
mod nickname_cache_tests {
    use super::*;

    fn entry(nick: &str, port: u16, seen_at: f64) -> NickEntry {
        NickEntry {
            nickname: nick.into(),
            platform: "mac".into(),
            port,
            seen_at,
        }
    }

    #[test]
    fn evicts_oldest_announce_keeps_recent_and_caps_at_64() {
        let mut m: DeviceNickMap = (0..70)
            .map(|i| (format!("ip-{i:02}"), entry("dev", 40917, i as f64)))
            .collect();
        assert!(evict_oldest_nicknames(&mut m));
        assert_eq!(m.len(), 64);
        // seen_at 最小的 6 条(0..5)被淘汰; 最新插入的仍在
        for i in 0..6 {
            assert!(
                !m.contains_key(&format!("ip-{i:02}")),
                "最旧条目 {i} 应被淘汰"
            );
        }
        for i in 6..70 {
            assert!(
                m.contains_key(&format!("ip-{i:02}")),
                "较新条目 {i} 不应被淘汰"
            );
        }
        // 未超限时不动
        let mut small: DeviceNickMap = (0..3)
            .map(|i| (format!("x{i}"), entry("d", 40917, i as f64)))
            .collect();
        assert!(!evict_oldest_nicknames(&mut small));
        assert_eq!(small.len(), 3);
    }

    #[test]
    fn deserializes_legacy_three_tuple_and_new_four_tuple() {
        // 旧版落盘: [nickname, platform, port]
        let old: NickEntry = serde_json::from_str(r#"["旧设备","win",40917]"#).unwrap();
        assert_eq!(old.nickname, "旧设备");
        assert_eq!(old.port, 40917);
        assert_eq!(old.seen_at, 0.0);
        // 新版: 带 seen_at
        let new: NickEntry = serde_json::from_str(r#"["新设备","android",1688,123.5]"#).unwrap();
        assert_eq!(new.seen_at, 123.5);
        // 序列化回 4 元组
        let json = serde_json::to_string(&new).unwrap();
        assert!(
            json.starts_with("[\"新设备\",\"android\",1688,123.5"),
            "{json}"
        );
    }
}

#[cfg(test)]
mod restore_dedup_tests {
    use super::*;

    #[test]
    fn restore_dedup_keeps_latest_per_name_and_platform() {
        let mut m = std::collections::HashMap::new();
        let mk = |ip: &str, port: u16, seen: f64| NickEntry {
            nickname: "CC Flash 电脑".into(),
            platform: "macos".into(),
            port,
            seen_at: seen,
        };
        // 同一台设备的三个历史 IP(链路本地轮换/换端口)
        m.insert("169.254.1.2".into(), mk("169.254.1.2", 17740, 100.0));
        m.insert("169.254.3.4".into(), mk("169.254.3.4", 17740, 300.0));
        m.insert("10.0.0.9".into(), mk("10.0.0.9", 1688, 200.0));
        // 平台不同不合并
        m.insert(
            "10.0.0.10".into(),
            NickEntry {
                nickname: "CC Flash 电脑".into(),
                platform: "ios".into(),
                port: 1688,
                seen_at: 250.0,
            },
        );
        // 昵称空格/大小写漂移合并(归一化): seen 400 最新 → 代表切到它
        m.insert(
            "10.0.0.12".into(),
            NickEntry {
                nickname: "cc flash 电脑".into(),
                platform: "macos".into(),
                port: 1688,
                seen_at: 400.0,
            },
        );
        // 昵称不同不合并
        m.insert("10.0.0.11".into(), NickEntry {
            nickname: "hank".into(),
            platform: "macos".into(),
            port: 1688,
            seen_at: 150.0,
        });
        let dedup = dedup_restore_entries(&m);
        assert_eq!(dedup.len(), 3, "同名同平台(归一化后)折叠为最新一条");
        // 返回映射的键即归一键(查询也用归一形式)
        assert_eq!(
            dedup
                .get(&("ccflash电脑".to_string(), "macos".to_string()))
                .map(String::as_str),
            Some("10.0.0.12"),
            "归一化后取 seen_at 最新代表"
        );
        assert_eq!(
            dedup
                .get(&("ccflash电脑".to_string(), "ios".to_string()))
                .map(String::as_str),
            Some("10.0.0.10")
        );
        assert_eq!(
            dedup
                .get(&("hank".to_string(), "macos".to_string()))
                .map(String::as_str),
            Some("10.0.0.11")
        );
    }
}
