//! 访问码爆破防护: 按来源 IP 记连续失败次数, 达到阈值后指数退避
//! 从 server.rs 拆出(P0 结构手术); 经 `use super::*` 回接 server 作用域,
//! crate 内路径 `crate::server::<item>` 由 server.rs 的 `pub use` 重导出保持不变。

use super::*;

// ---- 访问码爆破防护: 按来源 IP 记连续失败次数, 达到阈值后指数退避 ---- //
// 6 位数字码共 90 万组合, 无节流时局域网百级 req/s 数小时即可穷举。
// 只锁"错误尝试", 成功配对立即清零; 锁定窗口不因持续轰炸延长(到期自动解,
// 攻击者无法把合法用户永久锁在外面); 表容量有界, 超限时回收 1h 内无失败的旧条目

/// 连续失败达到该次数后开始退避(前几次留给手滑输错的真实用户)
pub(crate) const PIN_FAIL_FREE: u32 = 8;
/// 基础退避秒数: 第 8 次失败锁 15s, 之后每次翻倍, 上限 1h
pub(crate) const PIN_FAIL_BASE_SECS: u64 = 15;
pub(crate) const PIN_FAIL_MAX_SECS: u64 = 3600;
/// IPv6 /64 聚合锁窗上限: 单台设备可锁整个前缀, 上限取 10 分钟避免长期误伤同网段
pub(crate) const PIN6_MAX_SECS: u64 = 600;
/// IPv6 /64 聚合层(隐私扩展轮换接口地址不换前缀, 轮换刷不掉聚合窗口):
/// 阈值放宽 5 倍、基础退避 60s —— 提高分布式试码成本, 又不误伤同网段真人
pub(crate) const PIN6_FAIL_FREE: u32 = 40;
pub(crate) const PIN6_BASE_SECS: u64 = 60;

pub(crate) fn pin_fails(
) -> &'static Mutex<std::collections::HashMap<std::net::IpAddr, (u32, std::time::Instant)>> {
    static FAILS: OnceLock<
        Mutex<std::collections::HashMap<std::net::IpAddr, (u32, std::time::Instant)>>,
    > = OnceLock::new();
    FAILS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

pub(crate) fn pin_prefix_fails(
) -> &'static Mutex<std::collections::HashMap<std::net::IpAddr, (u32, std::time::Instant)>> {
    static FAILS: OnceLock<
        Mutex<std::collections::HashMap<std::net::IpAddr, (u32, std::time::Instant)>>,
    > = OnceLock::new();
    FAILS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// 公网来源的全局失败预算: 单 IP 退避 + IPv6 /64 聚合仍挡不住持有 /48 的
/// 攻击者轮换前缀, 或分布式 IPv4 同时试码。公网来源累计失败达到阈值后整体
/// 暂停受理(私网/本机不受影响), 把 6 位码的在线爆破成本抬到不可行。
pub(crate) const PIN_GLOBAL_FREE: u32 = 60;
pub(crate) const PIN_GLOBAL_WINDOW_SECS: u64 = 300;

pub(crate) fn pin_global_fails() -> &'static Mutex<(u32, std::time::Instant)> {
    static G: OnceLock<Mutex<(u32, std::time::Instant)>> = OnceLock::new();
    G.get_or_init(|| Mutex::new((0, std::time::Instant::now())))
}

/// 公网全局预算是否已耗尽(窗口内)。窗口过期自动清零, 不做永久封禁。
pub(crate) fn pin_global_locked(now: std::time::Instant) -> bool {
    let g = pin_global_fails().lock().unwrap_or_else(|e| e.into_inner());
    g.0 >= PIN_GLOBAL_FREE && now.duration_since(g.1).as_secs() < PIN_GLOBAL_WINDOW_SECS
}

pub(crate) fn pin_global_fail(now: std::time::Instant) {
    let mut g = pin_global_fails().lock().unwrap_or_else(|e| e.into_inner());
    if now.duration_since(g.1).as_secs() >= PIN_GLOBAL_WINDOW_SECS {
        *g = (0, now);
    }
    g.0 = g.0.saturating_add(1);
    g.1 = now;
}

/// 局域网来源的全局 PIN 失败预算(与来源无关)。单 IP/单 /64 退避挡不住
/// "自己给自己配一堆源地址"的攻击机：IPv6 link-local 每地址 8 次免费尝试且
/// 不做 /64 聚合，IPv4 也没有前缀聚合。这里再叠一层主机级"焦油坑"：
/// 失败累计到阈值后，所有局域网 PIN 尝试统一加延迟(不硬锁，避免攻击者
/// 用少量错误把正常用户永久锁在门外)。900k 组合在 1-5s/次下需要数天到数十天。
pub(crate) const PIN_LAN_SLOW_FREE: u32 = 60;
pub(crate) const PIN_LAN_WINDOW_SECS: u64 = 600;

pub(crate) fn pin_lan_state() -> &'static Mutex<(u32, std::time::Instant)> {
    static G: OnceLock<Mutex<(u32, std::time::Instant)>> = OnceLock::new();
    G.get_or_init(|| Mutex::new((0, std::time::Instant::now())))
}

/// 纯函数便于单测: 0/1/2/5 秒四档
pub(crate) fn pin_lan_delay_for(count: u32) -> std::time::Duration {
    let secs = if count >= 600 {
        5
    } else if count >= 200 {
        2
    } else if count >= PIN_LAN_SLOW_FREE {
        1
    } else {
        0
    };
    std::time::Duration::from_secs(secs)
}

pub(crate) fn pin_lan_delay(now: std::time::Instant) -> std::time::Duration {
    let g = pin_lan_state().lock().unwrap_or_else(|e| e.into_inner());
    if now.duration_since(g.1).as_secs() >= PIN_LAN_WINDOW_SECS {
        return std::time::Duration::ZERO;
    }
    pin_lan_delay_for(g.0)
}

pub(crate) fn pin_lan_fail(now: std::time::Instant) {
    let mut g = pin_lan_state().lock().unwrap_or_else(|e| e.into_inner());
    if now.duration_since(g.1).as_secs() >= PIN_LAN_WINDOW_SECS {
        *g = (0, now);
    }
    g.0 = g.0.saturating_add(1);
    g.1 = now;
}

pub(crate) fn pin_lan_reset(now: std::time::Instant) {
    *pin_lan_state().lock().unwrap_or_else(|e| e.into_inner()) = (0, now);
}

/// IPv6 聚合键: /64 前缀(同网段设备同前缀, 隐私扩展只换接口标识); v4 与已折叠的
/// v4-mapped 返回 None —— v4 无轮换诉求, 单 IP 层足够
pub(crate) fn pin_prefix6(ip: std::net::IpAddr) -> Option<std::net::IpAddr> {
    match ip {
        std::net::IpAddr::V6(v6) => {
            // 链路本地 fe80::/64 在同一个二层网络里被所有设备共用: 按 /64 聚合
            // 会让一台设备的发现/上传/配对失败把全体 IPv6 邻居一起限流。
            // link-local 接口标识天然稳定, 直接用完整地址做 key 更公平。
            if v6.is_unicast_link_local() {
                return None;
            }
            let o = v6.octets();
            let mut p = [0u8; 16];
            p[..8].copy_from_slice(&o[..8]);
            Some(std::net::IpAddr::V6(p.into()))
        }
        _ => None,
    }
}

/// 滑动退避锁定判定: 累计失败 ≥ free 后, 距上次失败不足 base×2^(n-free) 秒(封顶 max)内为锁定。
/// 锁定窗内**不计数不延长**(轰炸无法把窗口推到无穷, 到期自动解)
pub(crate) fn pin_locked(
    map: &mut std::collections::HashMap<std::net::IpAddr, (u32, std::time::Instant)>,
    key: std::net::IpAddr,
    now: std::time::Instant,
    free: u32,
    base: u64,
    max: u64,
) -> bool {
    let Some(&(n, t)) = map.get(&key) else {
        return false;
    };
    if n < free {
        return false;
    }
    let extra = n.saturating_sub(free).min(16);
    let wait = base.checked_shl(extra).unwrap_or(max).min(max);
    now.duration_since(t) < std::time::Duration::from_secs(wait)
}

pub(crate) fn pin_count(
    map: &mut std::collections::HashMap<std::net::IpAddr, (u32, std::time::Instant)>,
    key: std::net::IpAddr,
    now: std::time::Instant,
) -> u32 {
    let e = map.entry(key).or_insert((0, now));
    e.0 = e.0.saturating_add(1);
    e.1 = now;
    e.0
}

/// 常量时间比较(纵深防御): 等长后逐字节异或累计, 无逐字符短路时序差。
/// 网络抖动下时序攻击实操不可行, 此处成本为零
pub(crate) fn ct_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 配对尝试准入(双层滑动退避): ① 单 IP 指数退避(公平: 只锁自己) ② IPv6 额外按 /64
/// 聚合计数(隐私扩展轮换接口地址刷新不了聚合窗口; 阈值放宽 5 倍防误伤同网段真人)。
/// 成功清零两层; 失败时任一层处于锁定窗内 → false(429 且两层都不计数不延长)。
/// 调用方语义: false → 429; true 且 !ok → 401
pub(crate) fn pin_admit(peer: std::net::IpAddr, ok: bool) -> bool {
    let now = std::time::Instant::now();
    let is_public = !is_lan_peer(peer);
    // 公网来源: 全局预算耗尽后连正确码也拒(与单 IP 锁定同理, 不制造对/错 oracle)
    if is_public && pin_global_locked(now) {
        return false;
    }
    let pfx = pin_prefix6(peer);
    // 锁判定先行(与调用处"锁内正确码也必须拒"的注释对齐): 若正确码在锁内短路放行,
    // 锁窗就成为对/错 oracle(200 vs 429) —— 攻击者每窗全速试一轮且失败不延长窗口,
    // 指数退避形同虚设, 6位码可逐窗穷举。代价: 被锁的就是攻击者自己的设备(自锁),
    // 同 /64 他人等一个窗周期后任一正确码即清零恢复 —— 可用性换安全, 值得。
    // ② 聚合层: /64 窗口锁定中 → 429(两层都不计数, 轮换地址与持续轰炸同样徒劳)
    if let Some(p) = pfx {
        let mut pm = pin_prefix_fails().lock().unwrap_or_else(|e| e.into_inner());
        if pm.len() > 4096 {
            pm.retain(|_, (_, t)| now.duration_since(*t).as_secs() < PIN_FAIL_MAX_SECS);
        }
        if pin_locked(
            &mut pm,
            p,
            now,
            PIN6_FAIL_FREE,
            PIN6_BASE_SECS,
            PIN6_MAX_SECS,
        ) {
            return false;
        }
        drop(pm);
    }
    // ① 单 IP 层: 锁定窗内不计数不延长
    {
        let mut m = pin_fails().lock().unwrap_or_else(|e| e.into_inner());
        if m.len() > LOG_RATE_CAP {
            m.retain(|_, (_, t)| now.duration_since(*t).as_secs() < PIN_FAIL_MAX_SECS);
        }
        if pin_locked(
            &mut m,
            peer,
            now,
            PIN_FAIL_FREE,
            PIN_FAIL_BASE_SECS,
            PIN_FAIL_MAX_SECS,
        ) {
            return false;
        }
        if ok {
            // 两层都未锁定才走到: 正确码清零两层计数并放行。
            // 同时清空公网全局失败预算 —— 合法用户成功一次即可从公网 DoS 中恢复。
            if is_public {
                *pin_global_fails().lock().unwrap_or_else(|e| e.into_inner()) = (0, now);
            } else {
                pin_lan_reset(now);
            }
            m.remove(&peer);
            drop(m);
            if let Some(p) = pfx {
                pin_prefix_fails()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&p);
            }
            return true;
        }
        // 失败才计数(ok 已在上方返回): /64 聚合层与单 IP 层各记一次 ——
        // 锁序改为"判定先行"后前缀计数原在判定块内, 重排时必须补回, 否则前缀锁永不触发
        if is_public {
            pin_global_fail(now);
        } else {
            // 局域网来源: 记录主机级失败数, 后续请求进入焦油坑延迟
            pin_lan_fail(now);
        }
        if let Some(p) = pfx {
            let mut pm = pin_prefix_fails().lock().unwrap_or_else(|e| e.into_inner());
            pin_count(&mut pm, p, now);
        }
        let n = pin_count(&mut m, peer, now);
        if n == PIN_FAIL_FREE {
            // 锁定窗从此刻开始(此后窗口内该 IP 一律 429): 桌面日志给出明确安全事件。
            // 次数用 n(含本次)而非自增前值 —— 否则第 8 次失败日志写成 7 次
            push_log_warn(format!(
                "访问码连续输错 {n} 次，已锁定 {peer}，{}s 内拒绝重试(指数退避)",
                PIN_FAIL_BASE_SECS
            ));
        }
    }
    true
}

#[tauri::command]
pub fn set_access_pin_cmd(enable: bool) -> serde_json::Value {
    // 磁盘 IO(write_secret_atomic×2/删文件)与清票据/kick 都不能持 access_pin 锁:
    // 该锁被鉴权热路径与 control_status 共享, 持锁跨多次 fsync 会把全站请求串行
    // 卡死(遍2 P2-2)。顺序不变 —— 先锁外写盘成功, 再短临界区更新内存, 之后才清
    // 票据/踢连接(写盘失败时报错且内存/票据均不动, 语义与原实现一致)。
    if !enable {
        // 先写关闭标记再撤码值: 标记写失败不能对外宣称已关闭
        if let Err(e) = write_pin_enabled(false) {
            return serde_json::json!({
                "ok": false,
                "error": format!("关闭标记保存失败，保护仍开启: {e}")
            });
        }
        if let Err(e) = std::fs::remove_file(pin_pref_file()) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return serde_json::json!({
                    "ok": false,
                    "error": format!("码值文件删除失败，保护仍开启: {e}")
                });
            }
        }
        *access_pin().lock().unwrap_or_else(|e| e.into_inner()) = None;
        clear_share_tickets(); // 关闭保护: 已签发的下载凭证一并作废
        let _ = ws_kick().send(()); // 关闭/开启令牌都重新握手: 旧 WS 不得继续订阅
        push_log_warn("访问令牌已关闭 —— 局域网设备不再需要配对".into());
        return serde_json::json!({ "ok": true });
    }
    let pin = new_pin();
    let path = pin_pref_file();
    // 先原子落盘成功再改内存: 写失败必须报错 —— 否则 UI 显示"已开启"，
    // 重启后读不到文件，保护静默消失（比没有保护更危险）
    if let Err(e) = install_pin(&pin) {
        push_log_err(format!(
            "访问令牌开启失败: 无法写入 {} ({e})",
            path.display()
        ));
        return serde_json::json!({
            "ok": false,
            "error": format!("访问令牌保存失败（{}），保护未开启: {e}", path.display())
        });
    }
    *access_pin().lock().unwrap_or_else(|e| e.into_inner()) = Some(pin.clone());
    // 轮换配对码 = 旧凭证作废: 必须真的清掉票据, 否则日志宣称的"旧分享链接失效"是假的
    clear_share_tickets();
    let _ = ws_kick().send(()); // 新码生效: 旧连接必须重新认证
    push_log_ok("访问令牌已开启（已生成新配对码，旧分享链接随之失效）".into());
    serde_json::json!({ "ok": true, "pin": pin })
}

#[tauri::command]
pub async fn control_status_cmd() -> ControlStatusResponse {
    use std::sync::atomic::{AtomicBool, Ordering};
    static IN_FLIGHT: AtomicBool = AtomicBool::new(false);
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<ControlStatusResponse>>> =
        std::sync::OnceLock::new();
    let cache = || CACHE.get_or_init(|| std::sync::Mutex::new(None));
    // 单飞 + 缓存: 共享目录在休眠盘/SMB 上时 disk_space 可能永久阻塞, 前端超时后
    // 每 2.5s 重发会不断堆积 blocking 任务直至耗尽线程池(第二轮深检 P3)。
    // 在途时直接返回最近一次成功快照; 首次无缓存仍等待(需要真实值)。
    if IN_FLIGHT.swap(true, Ordering::SeqCst) {
        if let Some(cached) = cache().lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return cached;
        }
        // 在途且无缓存(首次调用恰在阻塞中): 返回占位而不是再 spawn 一个 ——
        // 否则前端超时重试会无界堆积 blocking 任务直至耗尽线程池(第二轮深检 P2)
        return ControlStatusResponse::unavailable("状态读取中，请稍候");
    }
    // 网卡枚举/磁盘查询是同步阻塞调用, 每 2.5s 一次: 放工作线程, 不能卡 UI 主线程
    // 外层加 5s 超时(二轮 P2-1): disk_space 对断连的网络盘可能无限阻塞, 原实现
    // IN_FLIGHT 永不复位 → 状态面板永久"读取中"且阻塞线程池, 重启才能恢复。
    // 复位+缓存写入移入任务本体(遍A中2): 超时放弃等待后任务仍在跑且自会复位——
    // 原遍3补丁只靠外层复位, 任务被弃后无观测者、panic 时永不复位 → 面板冻结。
    // catch_unwind 确保 panic 也复位; 超时分支不复位(单飞护栏保持, 不堆积任务)。
    match tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tauri::async_runtime::spawn_blocking(move || {
            let cache = || CACHE.get_or_init(|| std::sync::Mutex::new(None));
            let result = std::panic::catch_unwind(|| {
                let snapshot = service_snapshot();
                let share = share_dir().to_str().map(strip_verbatim);
                let (free, total) = disk_space();
                let pin = access_pin()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                ControlStatusResponse {
                    running: snapshot.running,
                    port: snapshot.port,
                    ip: snapshot.ip,
                    phase: snapshot.phase,
                    share,
                    free: free.map(humans).unwrap_or_else(|| "无法获取".into()),
                    total: total.map(humans).unwrap_or_else(|| "无法获取".into()),
                    version: APP_VERSION.into(),
                    config: frontend_config(),
                    // 访问码仅供可信桌面壳(设置页展示), HTTP 通道不下发
                    pin_enabled: pin.is_some(),
                    open_lan: open_lan(),
                    lan_active: LAN_ACTIVE.load(Ordering::Relaxed),
                    pin: pin.unwrap_or_default(),
                    error: None,
                }
            });
            IN_FLIGHT.store(false, Ordering::SeqCst);
            match result {
                Ok(response) => {
                    *cache().lock().unwrap_or_else(|e| e.into_inner()) = Some(response.clone());
                    response
                }
                Err(_) => ControlStatusResponse::unavailable("状态读取失败，稍后自动重试"),
            }
        }),
    )
    .await
    {
        // spawn_blocking 的 JoinHandle 解出双层 Result(任务 panic 走 Ok(Err), 已在
        // 任务体内复位 IN_FLIGHT); 外层 Err = 5s 超时——不复位(单飞护栏保持,
        // 挂死任务仍在跑自会复位), 不堆积挂死任务。
        Ok(Ok(response)) => response,
        Ok(Err(_)) => ControlStatusResponse::unavailable("状态读取失败，稍后自动重试"),
        Err(_) => ControlStatusResponse::unavailable("状态读取超时（共享目录可能暂不可达），稍后自动重试"),
    }
}

/// 移动端不能"托管任意共享目录": 手机沙盒里没有用户可浏览的目录概念,
/// 允许改目录只会制造"文件存哪"的困惑与越权写入面。服务启停与局域网开关
/// 则允许(默认安全模式, 用户可自行开启局域网)。
pub(crate) fn mobile_client_only() -> bool {
    cfg!(any(target_os = "android", target_os = "ios"))
}

#[tauri::command]
pub async fn control_start_cmd(port: Option<u16>) -> CommandResult {
    // start 内含两轮各 1.5s 的残留清理扫描: 同步命令会卡住 UI 主线程
    tauri::async_runtime::spawn_blocking(move || match start(port) {
        Ok(port) => CommandResult::success(Some(port)),
        Err(e) => CommandResult::failure(e),
    })
    .await
    .unwrap_or_else(|_| CommandResult::failure("启动失败"))
}

#[tauri::command]
pub async fn control_stop_cmd() -> CommandResult {
    // stop 最多等待 2s 关闭 + 3s 在途上传: 必须离开主线程执行
    tauri::async_runtime::spawn_blocking(|| {
        // 保持旧接口形态: stop() 返回 false 时仍只返回 {ok:false},
        // 由调用方沿用原有兜底文案。
        CommandResult {
            ok: stop(),
            port: None,
            error: None,
        }
    })
    .await
    .unwrap_or_else(|_| CommandResult::failure("停止失败"))
}

#[tauri::command]
pub fn control_clear_logs_cmd() -> serde_json::Value {
    clear_logs();
    serde_json::json!({ "ok": true })
}

#[tauri::command]
pub fn set_open_lan_cmd(open: bool) -> Result<serde_json::Value, String> {
    set_open_lan(open)?;
    // 回报实际保存值(监听地址需下次 start 才切换)
    Ok(serde_json::json!({ "ok": true, "openLan": open_lan() }))
}

pub(crate) fn path_component_eq(a: &Path, b: &Path) -> bool {
    let mut ac = a.components();
    let mut bc = b.components();
    loop {
        match (ac.next(), bc.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) => {
                let eq = if cfg!(windows) {
                    x.as_os_str().eq_ignore_ascii_case(y.as_os_str())
                } else {
                    x == y
                };
                if !eq {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

/// child 是否以 base 为前缀(按路径组件, Windows 忽略大小写)。
/// 不能用字符串 starts_with: C:\Users\foo 会错误匹配 C:\Users\foobar。
pub(crate) fn path_starts_with_components(child: &Path, base: &Path) -> bool {
    let cc: Vec<_> = child.components().collect();
    let bc: Vec<_> = base.components().collect();
    if cc.len() < bc.len() {
        return false;
    }
    cc[..bc.len()].iter().zip(bc.iter()).all(|(x, y)| {
        if cfg!(windows) {
            x.as_os_str().eq_ignore_ascii_case(y.as_os_str())
        } else {
            x == y
        }
    })
}

/// 高风险共享目录: 家目录本身 / 家目录的祖先(/Users、C:\Users 等) / 磁盘根。
/// 共享这些位置等于把个人全部文件对整个 Wi-Fi 开放读写删, 前端须二次确认(force)后才放行
pub(crate) fn is_dangerous_share_dir(p: &Path) -> bool {
    // 必须先 canonicalize: 词法比较会被 `/Users/name/..`、指向家目录的符号链接、
    // Windows 大小写/8.3 短名绕过, 最终共享的仍是整个家目录或根
    let canon = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    #[cfg(target_os = "windows")]
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    #[cfg(not(target_os = "windows"))]
    let home = std::env::var("HOME").unwrap_or_default();
    let home_path = if home.is_empty() {
        None
    } else {
        Some(std::fs::canonicalize(&home).unwrap_or_else(|_| PathBuf::from(&home)))
    };
    if let Some(home_path) = home_path {
        // 家目录本身, 或其任意祖先(覆盖 / 、/Users 、C:\ 、C:\Users)
        let same = path_component_eq(&canon, &home_path);
        let ancestor = path_starts_with_components(&home_path, &canon);
        if same || ancestor {
            return true;
        }
        // 敏感子目录不是"家目录/祖先", 旧判定会直接放行; 把 SSH/密钥/凭据/
        // 登录即执行配置设为高风险, 前端必须二次确认(2026-12-03 深查 P2)。
        for rel in [
            ".ssh",
            ".gnupg",
            ".aws",
            ".kube",
            ".docker",
            ".config/gh",
            ".claude",
            ".codex",
            ".gradle",
            ".android",
            ".cargo",
            ".config/git",
            ".config/systemd/user",
            ".config/autostart",
            "Library/Keychains",
            "Library/LaunchAgents",
            "Library/LaunchDaemons",
            "Library/Application Support/Google/Chrome",
            "Library/Application Support/Firefox",
            // 通讯/邮件/iPhone 备份/密钥环(Linux)与 Windows 浏览器凭据目录:
            // 共享即整体开放读写删, 需二次确认(第三轮深检)
            "Library/Messages",
            "Library/Mail",
            "Library/Application Support/MobileSync",
            ".local/share/keyrings",
            "AppData/Local/Google/Chrome",
            "AppData/Local/Microsoft/Edge",
            "AppData/Roaming/Mozilla",
        ] {
            if canon.starts_with(home_path.join(rel)) {
                return true;
            }
        }
    }
    // 系统配置/启动目录: 共享这些位置同样等于把机器交出。
    let low = canon.to_string_lossy().to_ascii_lowercase();
    for prefix in [
        "/etc",
        "/private/etc",
        "/var",
        "/private/var",
        "/system",
        "/library",
        "c:\\windows",
        "c:\\program files",
        "c:\\program files (x86)",
        "c:\\programdata",
    ] {
        if low == prefix
            || low.starts_with(&format!("{prefix}/"))
            || low.starts_with(&format!("{prefix}\\"))
        {
            return true;
        }
    }
    // 应用自身配置目录/凭据文件: 共享后聊天历史/剪贴板/云密钥/访问码会被局域网
    // 任意设备读取, 必须二次确认(第二轮深检 P2)
    if low.contains("/.ccflash-")
        || low.contains("/com.ccflash.app")
        || low.contains("\\com.ccflash.app")
        || low.contains("/library/safari")
        || low.contains("/library/containers/com.apple.safari")
    {
        return true;
    }
    // 文件系统根(parent 为 None, 如 "/")
    canon.parent().is_none()
}

#[tauri::command]
pub fn set_share_dir_cmd(path: String, force: Option<bool>) -> serde_json::Value {
    if mobile_client_only() {
        return serde_json::json!({ "ok": false, "error": "移动端为客户端模式，不能托管共享目录" });
    }
    // 与 start/stop 共用生命周期锁: 否则 start 已读取旧目录、running 仍为 false 时,
    // 这里会放行改目录 —— 路由继续服务旧目录, 而票据/状态用新目录, 造成跨目录授权错位。
    // 用 try_lock 避免 UI 线程在启动清理(网络盘 read_dir)时被长时间卡住。
    let _lifecycle = match lifecycle_lock().try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            return serde_json::json!({ "ok": false, "error": "服务正在启动或停止，请稍后再更改共享目录" });
        }
    };
    // 运行中拒绝: 服务持的是启动时的目录快照, 热改只会造成"UI 显示与实际共享不一致";
    // 也堵住"注入脚本趁服务运行改目录、下次启动静默共享别处"的路径(纵深防御)
    if is_running() {
        return serde_json::json!({ "ok": false, "error": "服务运行中不可更改共享目录，请先停止服务" });
    }
    // 规范化后再判断/落盘: `..`、符号链接、Windows 大小写都会在这里被展开,
    // 避免高风险目录确认被绕过
    let Ok(canon) = std::fs::canonicalize(&path) else {
        return serde_json::json!({ "ok": false, "error": "目录不存在或不可访问" });
    };
    if !canon.is_dir() {
        return serde_json::json!({ "ok": false, "error": "目录不存在" });
    }
    if !force.unwrap_or(false) && is_dangerous_share_dir(&canon) {
        return serde_json::json!({ "ok": false, "dangerous": true, "error": "高风险目录" });
    }
    let Some(shown) = canon.to_str().map(str::to_owned) else {
        return serde_json::json!({ "ok": false, "error": "目录路径不是有效的 UTF-8" });
    };
    if let Err(e) = set_share_dir(canon) {
        return serde_json::json!({ "ok": false, "error": format!("共享目录偏好保存失败: {e}") });
    }
    if force.unwrap_or(false) {
        push_log_warn(format!(
            "共享目录已切换为 {shown}（高风险目录，用户已二次确认）"
        ));
    } else {
        push_log(format!("共享目录已切换为 {shown}（下次启动生效）"));
    }
    serde_json::json!({ "ok": true })
}

/// 可执行/脚本/快捷方式不交给系统默认程序打开: LAN 上传的文件可能来自任意设备,
/// 用户点一次"打开"就可能在宿主执行代码。只允许在文件夹中显示。
pub(crate) fn is_executable_name(name: &str) -> bool {
    let ext = Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "exe"
            | "com"
            | "bat"
            | "cmd"
            | "msi"
            | "scr"
            | "cpl"
            | "msc"
            | "ps1"
            | "vbs"
            | "vbe"
            | "js"
            | "jse"
            | "wsf"
            | "wsh"
            | "hta"
            | "lnk"
            | "url"
            | "reg"
            | "command"
            | "app"
            | "workflow"
            | "scpt"
            | "osascript"
            | "terminal"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "py"
            | "pyw"
            | "pl"
            | "rb"
            | "jar"
            | "pkg"
            | "mpkg"
            | "dmg"
            | "appx"
            | "msix"
            | "deb"
            | "rpm"
            | "desktop"
            | "appimage"
            | "run"
            | "bin"
            // 非"可执行"但本机打开即有风险: html/svg/xml 以 file:// 打开可跑脚本,
            // webloc/mhtml 直接跳转任意地址 —— 与"上传来源不可信"立场一致(B2-19)
            | "html"
            | "htm"
            | "shtml"
            | "svg"
            | "xml"
            | "webloc"
            | "mhtml"
            | "mht"
            // 宏文档/镜像/帮助文件同样会在双击时交给系统默认程序执行:
            // Office 宏(docm/xlsm/pptm…)、ISO/VHD 挂载、CHM、RTF 漏洞、
            // Windows 的 settingcontent-ms/appref-ms/diagcab 等(B2-19 扩展)
            | "docm"
            | "dotm"
            | "xlsm"
            | "xltm"
            | "xlam"
            | "pptm"
            | "potm"
            | "ppam"
            | "sldm"
            | "iso"
            | "vhd"
            | "vhdx"
            | "img"
            | "chm"
            | "rtf"
            | "settingcontent-ms"
            | "appref-ms"
            | "diagcab"
            | "inf"
            | "scf"
            | "jnlp"
    )
}

/// 是否拦截"用系统默认程序打开"。目录的 x 位(0o111)是可遍历权限、几乎每个文件夹都带,
/// 不能当可执行判定 —— 否则「打开共享目录」传入目录本身会被误拒(2026-11-27 实测回归)。
/// 打开目录只是进文件夹显示、不执行代码; "目录型可执行"(.app/.workflow 等 bundle)
/// 仍由扩展名黑名单拦截。
pub(crate) fn open_blocked(name: &str, is_dir: bool, has_exec_bit: bool) -> bool {
    is_executable_name(name) || (has_exec_bit && !is_dir)
}

#[tauri::command]
pub fn open_path_cmd(path: String) -> serde_json::Value {
    // 只允许打开共享目录内的路径: 否则命令本身就成了"任意程序执行"入口
    let share = share_dir();
    let Ok(canon) = std::fs::canonicalize(&path) else {
        return serde_json::json!({ "ok": false, "error": "路径不存在或不可访问" });
    };
    let share_canon = std::fs::canonicalize(&share).unwrap_or(share);
    if !canon.starts_with(&share_canon) {
        return serde_json::json!({ "ok": false, "error": "仅允许打开共享目录内的文件" });
    }
    let name = canon.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let is_dir = std::fs::metadata(&canon)
        .map(|m| m.is_dir())
        .unwrap_or(false);
    #[cfg(unix)]
    let has_exec_bit = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(&canon)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    };
    #[cfg(not(unix))]
    let has_exec_bit = false;
    if open_blocked(name, is_dir, has_exec_bit) {
        return serde_json::json!({ "ok": false, "error": "可执行文件/脚本不在应用内打开，请使用「在文件夹中显示」" });
    }
    let Some(path) = canon.to_str() else {
        return serde_json::json!({ "ok": false, "error": "路径不是有效的 UTF-8" });
    };
    match open_path(path) {
        Ok(()) => serde_json::json!({ "ok": true }),
        Err(e) => serde_json::json!({ "ok": false, "error": e }),
    }
}

#[tauri::command]
pub fn reveal_path_cmd(path: String) -> serde_json::Value {
    let share = share_dir();
    let Ok(canon) = std::fs::canonicalize(&path) else {
        return serde_json::json!({ "ok": false, "error": "路径不存在或不可访问" });
    };
    let share_canon = std::fs::canonicalize(&share).unwrap_or(share);
    if !canon.starts_with(&share_canon) {
        return serde_json::json!({ "ok": false, "error": "仅允许显示共享目录内的文件" });
    }
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open")
        .arg("-R")
        .arg(&canon)
        .status();
    #[cfg(target_os = "windows")]
    let result = std::process::Command::new("explorer")
        .arg({
            // explorer /select 对 \\?\ verbatim 形态兼容性差: 校验已由 canonical 完成,
            // 交给资源管理器前剥掉前缀(与 copy_file_blocking / open_with_system 一致, 审查 S7)
            let shown = strip_verbatim(&canon.to_string_lossy());
            let mut arg = std::ffi::OsString::from("/select,");
            arg.push(&shown);
            arg
        })
        .status();
    #[cfg(target_os = "android")]
    let result: std::io::Result<std::process::ExitStatus> = {
        let _ = &canon;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Android 不支持在文件夹中显示",
        ))
    };
    #[cfg(not(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "android",
        target_os = "ios"
    )))]
    let result = {
        let parent = canon.parent().unwrap_or(&share_canon);
        std::process::Command::new("xdg-open").arg(parent).status()
    };
    // iOS 没有 xdg-open 也没有 Finder 定位能力: 显式报不支持, 不要 spawn 必败进程(审查 P3)
    #[cfg(target_os = "ios")]
    let result: std::io::Result<std::process::ExitStatus> = {
        let _ = &canon;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "iOS 不支持在文件夹中显示",
        ))
    };
    match result {
        // explorer.exe /select 正常执行也常返回 1: Windows 上只要进程成功启动
        // (status() 返回 Ok) 就视为已定位; 进程根本拉不起来(Err)仍要如实报错,
        // 旧写法 `|| cfg!(windows)` 把 Err 也吞成 ok(审查 S7)
        Ok(_) if cfg!(windows) => serde_json::json!({ "ok": true }),
        Ok(s) if s.success() => serde_json::json!({ "ok": true }),
        Ok(_) => serde_json::json!({ "ok": false, "error": "系统文件管理器启动失败" }),
        Err(e) => serde_json::json!({ "ok": false, "error": e.to_string() }),
    }
}

#[tauri::command]
pub fn open_url_cmd(app: tauri::AppHandle, url: String) -> serde_json::Value {
    // 诊断页需要直接打开系统网络/防火墙设置; 除此之外只放行 http(s)。
    // 不走 cmd/shell, 全部是固定参数直传。
    let allowed = url.starts_with("http://")
        || url.starts_with("https://")
        || url.starts_with("x-apple.systempreferences:")
        || url.starts_with("ms-settings:");
    if !allowed {
        return serde_json::json!({ "ok": false, "error": "仅允许 http/https 或系统设置链接" });
    }
    // Android: 普通应用域被 SELinux 禁止执行 /system/bin/am(shell 脚本)，
    // 旧实现会把所有下载/预览/外链退化成"复制链接"。改用官方 opener 的
    // 原生 ACTION_VIEW Intent; 桌面仍走 open/rundll32/xdg-open。
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_opener::OpenerExt;
        return match app.opener().open_url(&url, None::<&str>) {
            Ok(()) => serde_json::json!({ "ok": true }),
            Err(e) => serde_json::json!({ "ok": false, "error": e.to_string() }),
        };
    }
    #[cfg(not(target_os = "android"))]
    let _ = &app;
    #[cfg(not(target_os = "android"))]
    match open_with_system(&url) {
        Ok(()) => serde_json::json!({ "ok": true }),
        Err(e) => serde_json::json!({ "ok": false, "error": e }),
    }
}

/// 复制文件本体到系统剪贴板(访达/资源管理器可直接粘贴)。
/// macOS: osascript POSIX file · Windows: PowerShell Set-Clipboard · Linux: 暂不支持
#[tauri::command]
pub async fn copy_file_cmd(name: String) -> serde_json::Value {
    // 复制会同步等待 osascript/PowerShell 输出, 不能阻塞 UI 主线程
    tauri::async_runtime::spawn_blocking(move || copy_file_blocking(name))
        .await
        .unwrap_or_else(|_| serde_json::json!({ "ok": false, "error": "复制失败" }))
}

pub(crate) fn copy_file_blocking(name: String) -> serde_json::Value {
    let Some(name) = safe_rel_path(&name, false) else {
        return serde_json::json!({ "ok": false, "error": "非法的文件名" });
    };
    // 读路径放行了 Windows 非法字符(既有 Unix 合法文件也要能复制), 盘符形态
    // `share.join("C:x")` 在 Windows 会整体替换基准目录 —— 必须 canonical + 前缀校验
    let share = share_dir();
    let Some(path) = safe_join_existing(&share, &name) else {
        return serde_json::json!({ "ok": false, "error": "文件不存在或路径越界" });
    };
    if !path.is_file() {
        return serde_json::json!({ "ok": false, "error": "文件不存在" });
    }
    let Some(p) = path.to_str().map(str::to_owned) else {
        return serde_json::json!({ "ok": false, "error": "路径不是有效的 UTF-8" });
    };
    // 移动端/Linux 没有系统剪贴板文件复制能力(下面直接返回 Unsupported), 仅消除未用警告
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = &p;
    // Windows canonicalize 返回 \\?\verbatim 形态, 资源管理器 CF_HDROP 粘贴对
    // verbatim 路径兼容性差(可能粘出无效项) —— 校验已由 canonical 完成, 这里只剥展示形态
    #[cfg(windows)]
    let p = {
        if let Some(rest) = p.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = p.strip_prefix(r"\\?\") {
            rest.to_string()
        } else {
            p
        }
    };
    // macOS: 路径经 ARGV 传参而非拼进 AppleScript 源码 —— 共享目录路径本身可含 \" 组合
    // (macOS 均为合法文件名字符), 字符串转义在 AppleScript 里不可靠, 拼接可导致代码注入
    // macOS 图片文件: 剪贴板写「位图(TIFF)+文件引用」双风味 —— 只写文件引用时,
    // 微信/QQ/办公等期望位图的应用粘贴不出图片("聊天图片复制大概率失败"的主因);
    // 只写位图时 Finder 又粘不出文件。双风味让 Finder 粘文件、应用粘图片, 两端通吃。
    // sips 负责格式归一(含 heic), 转换失败回退文件引用(原行为)。
    #[cfg(target_os = "macos")]
    let res = {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        let is_image = matches!(
            ext.as_deref(),
            Some("png")
                | Some("jpg")
                | Some("jpeg")
                | Some("heic")
                | Some("webp")
                | Some("gif")
                | Some("bmp")
                | Some("tif")
                | Some("tiff")
        );
        if is_image {
            // 图片走双风味(实测验证): ① NSImage TIFF 写入 NSPasteboardItem → 微信/
            // QQ/办公等期望位图的应用可粘贴出图片; ② 再追加 NSURL → 自动生成
            // public.file-url + NSFilenamesPboardType, 访达/邮件附件可粘贴文件。
            // 只写其一时另一类应用粘贴失败("聊天图片复制大概率失败"根因)。
            let script = "use framework \"AppKit\"\n\
                use scripting additions\n\
                on run argv\n\
                  set img to current application's NSImage's alloc()'s initWithContentsOfFile:(item 1 of argv)\n\
                  if img is missing value then error \"无法读取图片\"\n\
                  set item1 to current application's NSPasteboardItem's alloc()'s init()\n\
                  item1's setData:(img's TIFFRepresentation()) forType:(current application's NSPasteboardTypeTIFF)\n\
                  set fileURL to current application's NSURL's fileURLWithPath:(item 1 of argv)\n\
                  set pb to current application's NSPasteboard's generalPasteboard()\n\
                  pb's clearContents()\n\
                  pb's writeObjects:(current application's NSArray's arrayWithObject:item1)\n\
                  pb's writeObjects:(current application's NSArray's arrayWithObject:fileURL)\n\
                end run";
            std::process::Command::new("osascript")
                .args(["-e", script, &p])
                .output()
        } else {
            std::process::Command::new("osascript")
                .args([
                    "-e",
                    "on run argv",
                    "-e",
                    "set the clipboard to POSIX file (item 1 of argv)",
                    "-e",
                    "end run",
                    "--",
                    &p,
                ])
                .output()
        }
    };
    // Windows: Set-Clipboard 没有 -LiteralPath 参数(只有 -Value, 放进去的是路径文本);
    // 要"资源管理器直接粘贴出文件"必须写 CF_HDROP 文件丢弃列表 → SetFileDropList。
    // STA 是 Clipboard 调用的线程模型要求
    #[cfg(target_os = "windows")]
    let res = {
        let ps = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $c = New-Object System.Collections.Specialized.StringCollection; \
             $c.Add('{}') | Out-Null; \
             [System.Windows.Forms.Clipboard]::SetFileDropList($c)",
            p.replace('\'', "''")
        );
        let mut cmd = std::process::Command::new("powershell");
        cmd.args(["-STA", "-NoProfile", "-Command", &ps]);
        // CREATE_NO_WINDOW: 否则每点一次"复制"都闪一个 PowerShell 黑窗(像流氓软件)
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        cmd.output()
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let res: Result<std::process::Output, std::io::Error> = Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "Linux/Android 暂不支持复制文件到剪贴板",
    ));
    match res {
        Ok(out) if out.status.success() => {
            serde_json::json!({ "ok": true })
        }
        Ok(out) => serde_json::json!({
            "ok": false,
            "error": String::from_utf8_lossy(&out.stderr).trim().to_string()
        }),
        Err(e) => serde_json::json!({ "ok": false, "error": e.to_string() }),
    }
}

/// HTTP 控制端点不能在 async handler 里 block_on(start/stop 内部用了 block_on,
/// 在 tokio runtime 中会 panic "Cannot start a runtime from within a runtime"):
/// 挪到独立线程执行, 带超时回收。
pub(crate) fn run_blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(std::time::Duration::from_secs(10)).ok()
}

pub(crate) async fn ctrl_start() -> Response {
    match run_blocking(|| start(last_preferred_port())) {
        Some(Ok(port)) => Json(serde_json::json!({ "ok": true, "port": port })).into_response(),
        Some(Err(e)) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
        None => err(StatusCode::GATEWAY_TIMEOUT, "启动超时"),
    }
}

pub(crate) async fn ctrl_stop() -> Response {
    match run_blocking(stop) {
        Some(ok) => Json(serde_json::json!({ "ok": ok })).into_response(),
        None => err(StatusCode::GATEWAY_TIMEOUT, "停止超时"),
    }
}

pub(crate) async fn ctrl_logs() -> Response {
    let logs = req_log()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .snapshot();
    Json(serde_json::json!({ "logs": logs })).into_response()
}

pub(crate) async fn ctrl_logs_clear() -> Response {
    clear_logs();
    Json(serde_json::json!({ "ok": true })).into_response()
}
