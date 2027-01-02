//! 启停管理: 端口绑定(IPv6 双栈)/服务生命周期/地址推导
//! 从 server.rs 拆出(P0 结构手术); 经 `use super::*` 回接 server 作用域,
//! crate 内路径 `crate::server::<item>` 由 server.rs 的 `pub use` 重导出保持不变。

use super::*;

// ---------------------------------------------------------------- //
// 启停管理
// ---------------------------------------------------------------- //

/// 绑定端口: 优先 IPv6 双栈([::], 默认同时接收 v4-mapped 连接), 并自检 v4 连通后采用;
/// 无 IPv6 / bindv6only=1 / 地址被占时回落纯 IPv4(0.0.0.0) —— 老环境行为不变, 不缺 v4。
pub(crate) async fn bind_dualstack(p: u16) -> Option<tokio::net::TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    // Windows 的 IPV6_V6ONLY 默认 1, tokio bind("[::]") 不会关掉, 自检 127.0.0.1
    // 必然失败并回落纯 IPv4 —— 显式 set_only_v6(false) 才能拿到 v4-mapped 双栈。
    let make_dual = || -> std::io::Result<tokio::net::TcpListener> {
        let sock = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
        sock.set_only_v6(false)?;
        sock.bind(&std::net::SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, p)).into())?;
        sock.listen(1024)?;
        sock.set_nonblocking(true)?;
        tokio::net::TcpListener::from_std(sock.into())
    };
    if let Ok(l) = make_dual() {
        // 少数系统 net.ipv6.bindv6only=1: [::] 绑上但 v4 不通, 此时必须放弃回落,
        // 否则局域网里绝大多数 IPv4 设备全部失联。
        // 不能只凭 connect 成功判定: 本机可能已有别的进程监听 127.0.0.1:p
        // (开发服务/代理), 旧实现会连到它并误判双栈可用。这里用同一个 listener
        // accept 一次, 校验连入端口等于探针本地端口, 才认可 v4-mapped。
        if let Ok(probe) = tokio::net::TcpStream::connect(("127.0.0.1", p)).await {
            let expect = probe.local_addr().ok().map(|a| a.port());
            // 重启窗口内真实客户端(手机 WS 3s 重连/页面 2.5s 轮询)可能抢在探针前连入:
            // 旧实现只 accept 一次, 端口对不上就误判 v4 不通回落纯 IPv4(审查 P3)。
            // 改为在 300ms 内循环等探针; 抢先的真实连接仍只能 drop(服务尚未接管, 该次
            // 请求由前端重试), 但不再因此放弃双栈。
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(300);
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match tokio::time::timeout(remaining, l.accept()).await {
                    Ok(Ok((incoming, peer))) => {
                        // v4-mapped 回环连接在 accept 里是 ::ffff:127.0.0.1,
                        // Ipv6Addr::is_loopback() 只认 ::1 —— 不折回 v4 会把
                        // 正常的双栈自检误判为失败并回退纯 IPv4。
                        let peer_ip = match peer.ip() {
                            std::net::IpAddr::V6(v6) => v6
                                .to_ipv4_mapped()
                                .map(std::net::IpAddr::V4)
                                .unwrap_or(std::net::IpAddr::V6(v6)),
                            other => other,
                        };
                        let is_probe = peer_ip.is_loopback() && expect == Some(peer.port());
                        drop(incoming);
                        if is_probe {
                            push_log(format!(
                                "服务已就绪：端口 {p}（同时支持 IPv4/IPv6 局域网访问）"
                            ));
                            return Some(l);
                        }
                    }
                    _ => break,
                }
            }
        }
        drop(l);
    }
    match tokio::net::TcpListener::bind(("0.0.0.0", p)).await {
        Ok(l) => {
            push_log(format!(
                "监听 0.0.0.0:{p}（仅 IPv4 —— 本机无 IPv6 或 bindv6only=1）"
            ));
            Some(l)
        }
        Err(_) => None,
    }
}

/// 启动服务(优先尝试指定端口, 被占用自动顺延);返回实际端口。
/// 注意:tokio 的 socket 操作必须在 runtime 上下文内,故整体包进 block_on。
/// 用户最近一次指定的首选端口(0=未指定): 托盘"启动"/应用重启时回放,
/// 防止重启后端口静默漂移回默认值、用户早先复制给手机的地址/二维码失效
/// 停服生命周期与运行期标志的单点聚合(批次一: 仅聚合, 不改线程拓扑)。
/// 字段私有、访问走本模块访问器 —— 调用面与存储解耦, 后续批次把 PEER_CONN/PORT/
/// running 槽位也收进来, 最终以 Arc<ServerState> 注入各模块解锁并行测试。
struct LifecycleState {
    #[cfg(desktop)]
    app_exiting: std::sync::atomic::AtomicBool,
    stopping: std::sync::atomic::AtomicBool,
    stop_in_flight: std::sync::atomic::AtomicBool,
    pending_stop: std::sync::atomic::AtomicBool,
    starting: std::sync::atomic::AtomicBool,
    stop_generation: std::sync::atomic::AtomicU64,
    pending_listener: Mutex<Option<tokio::net::TcpListener>>,
    accept_stop: Mutex<Option<std::sync::Arc<tokio::sync::Notify>>>,
    last_preferred_port: std::sync::atomic::AtomicU16,
    port: std::sync::atomic::AtomicU16, // 本机服务当前监听端口(0=未启动), 原 ws.rs 散件收拢
}
impl LifecycleState {
    const fn new() -> Self {
        Self {
            #[cfg(desktop)]
            app_exiting: std::sync::atomic::AtomicBool::new(false),
            stopping: std::sync::atomic::AtomicBool::new(false),
            stop_in_flight: std::sync::atomic::AtomicBool::new(false),
            pending_stop: std::sync::atomic::AtomicBool::new(false),
            starting: std::sync::atomic::AtomicBool::new(false),
            stop_generation: std::sync::atomic::AtomicU64::new(0),
            pending_listener: Mutex::new(None),
            accept_stop: Mutex::new(None),
            last_preferred_port: std::sync::atomic::AtomicU16::new(0),
            port: std::sync::atomic::AtomicU16::new(0),
        }
    }

    fn teardown_in_progress(&self) -> bool {
        self.stopping.load(Ordering::SeqCst) || self.stop_in_flight.load(Ordering::SeqCst)
    }

    fn finish_stop(&self, flush: impl FnOnce()) {
        flush();
        self.stopping.store(false, Ordering::SeqCst);
        self.stop_in_flight.store(false, Ordering::SeqCst);
    }

    #[cfg(desktop)]
    fn begin_app_exit(&self) -> bool {
        !self.app_exiting.swap(true, Ordering::SeqCst)
    }

    #[cfg(desktop)]
    fn abort_app_exit(&self) {
        self.app_exiting.store(false, Ordering::SeqCst);
    }

    #[cfg(any(desktop, test))]
    async fn wait_for_stop_completion(&self) {
        while self.stop_in_flight.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

static LIFECYCLE: LifecycleState = LifecycleState::new();
pub(crate) fn service_port() -> &'static std::sync::atomic::AtomicU16 {
    &LIFECYCLE.port
}
pub(crate) fn stopping() -> &'static std::sync::atomic::AtomicBool {
    &LIFECYCLE.stopping
}

pub(crate) fn stop_generation() -> u64 {
    LIFECYCLE.stop_generation.load(Ordering::SeqCst)
}

fn startup_cancelled(generation: u64) -> bool {
    app_exiting() || generation != stop_generation()
}

fn app_exiting() -> bool {
    #[cfg(desktop)]
    return LIFECYCLE.app_exiting.load(Ordering::SeqCst);
    #[cfg(not(desktop))]
    false
}

#[cfg(desktop)]
pub(crate) fn begin_app_exit() -> bool {
    LIFECYCLE.begin_app_exit()
}

/// 退出清理失败(如收尾线程 panic)时放行重试: 否则 app_exiting 恒为 true,
/// 后续所有退出请求被 begin_app_exit 静默拒绝且 ExitRequested 被 prevent_exit,
/// 应用将彻底无法退出(2026-12-24 深检 P2)。
#[cfg(desktop)]
pub(crate) fn abort_app_exit() {
    LIFECYCLE.abort_app_exit();
}

#[cfg(desktop)]
pub(crate) async fn wait_for_stop_completion() {
    LIFECYCLE.wait_for_stop_completion().await;
}

#[cfg(all(feature = "share-desktop", not(target_os = "android")))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ShareAdmission(u64);

#[cfg(all(feature = "share-desktop", not(target_os = "android")))]
impl ShareAdmission {
    pub(crate) fn capture() -> Option<Self> {
        let slot = running_slot().lock().unwrap_or_else(|e| e.into_inner());
        let admission = Self(stop_generation());
        (slot.is_some() && admission.is_current()).then_some(admission)
    }

    pub(crate) fn is_current(self) -> bool {
        !app_exiting()
            && !stopping().load(Ordering::SeqCst)
            && !stop_in_flight().load(Ordering::SeqCst)
            && self.0 == stop_generation()
    }

    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self(stop_generation())
    }

    #[cfg(test)]
    pub(crate) fn stale_for_test() -> Self {
        Self(stop_generation().wrapping_sub(1))
    }
}
/// Remains set through listener shutdown, upload drain and the final flush.
pub(crate) fn stop_in_flight() -> &'static std::sync::atomic::AtomicBool {
    &LIFECYCLE.stop_in_flight
}
/// A bounded Stop can hand off teardown to the startup holding the lifecycle lock.
pub(crate) fn pending_stop() -> &'static std::sync::atomic::AtomicBool {
    &LIFECYCLE.pending_stop
}

/// 端口偏好持久化文件(与目录偏好同目录; Android 放 app 专属目录)
pub(crate) fn port_pref_file() -> PathBuf {
    // 测试进程端口偏好写 temp, 不动用户 ~/.ccflash-port(N2-1)
    if cfg!(test) {
        return std::env::temp_dir().join(format!("ccflash-test-port-{}", std::process::id()));
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    if let Some(d) = platform_default_dir() {
        return Path::new(d).join(PORT_PREF_FILE);
    }
    #[cfg(target_os = "windows")]
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:".into());
    #[cfg(not(target_os = "windows"))]
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    Path::new(&home).join(PORT_PREF_FILE)
}

pub fn last_preferred_port() -> Option<u16> {
    match LIFECYCLE.last_preferred_port.load(Ordering::Relaxed) {
        // 进程内未指定过 → 回放磁盘偏好: 重启应用后端口不漂移回默认,
        // 用户早先复制给手机的地址/二维码保持有效
        0 => std::fs::read_to_string(port_pref_file())
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok())
            .filter(|p| *p > 0),
        p => Some(p),
    }
}

pub fn start(preferred: Option<u16>) -> Result<u16, String> {
    start_at_generation(preferred, stop_generation())
}

fn start_at_generation(preferred: Option<u16>, generation: u64) -> Result<u16, String> {
    const CANCELLED: &str = "启动已取消：收到停止请求";
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let guard = loop {
        if startup_cancelled(generation) {
            return Err(CANCELLED.into());
        }
        if std::time::Instant::now() >= deadline {
            return Err(
                "启动超时：上一次启停操作仍在进行（共享目录可能暂不可达），请稍后重试".into(),
            );
        }
        let lifecycle = match lifecycle_lock().try_lock() {
            Ok(g) => Some(g),
            Err(std::sync::TryLockError::Poisoned(p)) => Some(p.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        };
        if let Some(g) = lifecycle {
            if pending_stop().load(Ordering::SeqCst) {
                drop(g);
                stop();
                continue;
            }
            let slot = running_slot().lock().unwrap_or_else(|e| e.into_inner());
            if startup_cancelled(generation) {
                return Err(CANCELLED.into());
            }
            if !LIFECYCLE.teardown_in_progress() {
                LIFECYCLE.starting.store(slot.is_none(), Ordering::SeqCst);
                break g;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let result = start_locked(preferred, generation);
    LIFECYCLE.starting.store(false, Ordering::SeqCst);
    drop(guard);
    // A Stop that timed out on this startup must not need another user action.
    if pending_stop().load(Ordering::SeqCst) {
        stop();
    }
    if startup_cancelled(generation) {
        Err(CANCELLED.into())
    } else {
        result
    }
}

fn start_locked(preferred: Option<u16>, generation: u64) -> Result<u16, String> {
    let check = || {
        if startup_cancelled(generation) {
            Err("启动已取消：收到停止请求".to_string())
        } else {
            Ok(())
        }
    };
    if let Some(p) = preferred {
        LIFECYCLE.last_preferred_port.store(p, Ordering::Relaxed);
        // 磁盘偏好延迟到**实际绑定成功**后落盘(见 picked 之后): 全端口占用启动失败时,
        // 不能把死端口写进偏好文件, 否则下次自启先撞一次死端口再顺延
    }
    {
        let lock = running_slot().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = lock.as_ref() {
            return Ok(h.port);
        }
    }
    let share = share_dir();
    std::fs::create_dir_all(&share).map_err(|e| format!("共享目录不可用: {e}"))?;
    check()?;
    if is_dangerous_share_dir(&share) {
        push_log_warn(
            "警告: 当前共享目录是家目录/其上级或磁盘根，整个目录会对局域网开放".to_string(),
        );
    }
    tauri::async_runtime::block_on(async move {
        // Do not recover legacy uploads or expire staging files under an active writer.
        {
            let _op = file_op_lock().lock().await;
            check()?;
            // Also protect stages belonging to local operations, not just the previous run.
            if active_uploads()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
            {
                clean_incomplete_uploads(&share);
                // 崩溃恢复自检(P5): 运行标记残留 = 上次未正常退出(崩溃/被杀/断电)
                if running_mark_file().exists() {
                    push_log_warn(
                        "上次可能未正常退出；直接上传、本地导入或录制导出的暂存文件可能残留，无法确认归属的文件不会自动清理"
                            .into(),
                    );
                }
                clean_stale_parts(&share);
            } else {
                push_log_warn("仍有在途上传，本次启动跳过残留清理".into());
            }
        }
        let want_lan = open_lan();
        if want_lan {
            restore_cached_devices();
        }
        // Prewarm persistence before binding, so slow disk reads don't hold a port.
        let _ = crate::server::chat::chat_log();
        let _ = crate::server::chat::file_events();
        let _ = crate::server::clipboard::shared_clip();
        let _ = crate::server::discovery::upload_results();
        let _ = crate::server::discovery::favorites();
        let n = std::fs::read_dir(&share).map(|it| it.count()).unwrap_or(0);
        let ip = lan_ip();
        check()?;

        let mut candidates: Vec<u16> = Vec::new();
        if let Some(p0) = preferred {
            candidates.push(p0);
            // u32 算术防 u16 溢出(p0 接近 65535 时 p0+1 在 debug 构建 panic)
            candidates.extend(
                (u32::from(p0) + 1..u32::from(p0) + 1 + u32::from(PORT_PROBE_EXTRA))
                    .filter_map(|p| u16::try_from(p).ok()),
            );
        }
        candidates.extend(DEFAULT_PORT..PORT_RANGE_END);
        let mut picked: Option<(tokio::net::TcpListener, u16)> = None;
        let mut tried = std::collections::HashSet::new();
        // 本次启动的监听意图固定下来: 绑定期间用户拨动开关只影响下次启动。
        for p in candidates {
            check()?;
            if !tried.insert(p) {
                continue;
            }
            if want_lan {
                // 双栈 + v4 自检 + 无 IPv6/bindv6only=1 回落 0.0.0.0 ——
                // 此前只裸 bind("[::]"): 禁 IPv6 的主机全部端口启动失败,
                // bindv6only=1 时 IPv4 设备全拒连(回落逻辑只存在于未编译的测试代码)
                match bind_dualstack(p).await {
                    Some(l) => {
                        picked = Some((l, p));
                        break;
                    }
                    None => continue,
                }
            } else {
                match tokio::net::TcpListener::bind(("127.0.0.1", p)).await {
                    Ok(l) => {
                        push_log(format!("服务已就绪：端口 {p}（仅本机可访问的安全模式）"));
                        picked = Some((l, p));
                        break;
                    }
                    Err(_) => continue,
                }
            }
        }
        let (listener, port) = match picked {
            Some(v) => v,
            None => {
                let e = format!("{DEFAULT_PORT}-{} 端口均被占用", PORT_RANGE_END - 1);
                push_log_err(format!("服务启动失败：{e}"));
                return Err(e);
            }
        };

        {
            let _slot = running_slot().lock().unwrap_or_else(|e| e.into_inner());
            check()?;
            // Stop can close the socket while startup finishes its disk writes.
            *LIFECYCLE
                .pending_listener
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(listener);
        }
        // 绑定成功才落盘偏好, 且写**实际生效端口**(含被占顺延): 重启后回放的就是
        // 手机上还能打开的那个地址, 而不是曾被占用过的首选值
        // 无条件落盘(首次运行也算): 首启 1688 被占顺延到 1689 时, 若只记忆"用户选过"
        // 的端口, 下次启动 1688 已释放会回到 1688, 之前分享给手机的 1689 链接全部
        // 失效(第二轮深检 P3)。原子写防半截端口。
        if let Err(e) = write_secret_atomic(&port_pref_file(), port.to_string().as_bytes()) {
            // 写盘失败静默会让端口偏好丢失, 重启后地址漂移、手机上旧地址全失效(遍4中低)
            push_log_warn(format!("端口偏好保存失败，重启后端口可能变化：{e}"));
        }
        // 运行标记落盘: 异常退出(崩溃/被杀)时残留, 下次启动据此告警。
        // 写失败静默会让崩溃自检永久失效(残留半截文件只靠 7 天 TTL 兜底), 必须留痕
        let mark = running_mark_file();
        if let Err(e) = std::fs::write(&mark, port.to_string().as_bytes()) {
            push_log_warn(format!("运行标记写入失败，异常退出自检将失效：{e}"));
        }

        let (tx, rx) = oneshot::channel::<()>();
        let shown_share = share.clone();
        let app = router(share).into_make_service_with_connect_info::<SocketAddr>();
        let mut slot = running_slot().lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = check() {
            drop(slot);
            // 取消时同步收走已插入的 pending listener: 否则端口被占至下一次生命周期
            // 操作, 重启一次性端口漂移(2026-12-25 深检 P3-1)
            if let Some(pending) = LIFECYCLE
                .pending_listener
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                drop(pending);
            }
            let _ = std::fs::remove_file(&mark);
            return Err(e);
        }
        let listener = LIFECYCLE
            .pending_listener
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .ok_or_else(|| {
                // stop 已接管监听: 与上方 check 失败同口径清理运行标记, 否则下一次
                // 启动会误报"上次可能未正常退出"(2026-12-24 深检复核)
                let _ = std::fs::remove_file(&mark);
                "启动监听已取消".to_string()
            })?;
        service_port().store(port, Ordering::Relaxed);
        LAN_ACTIVE.store(want_lan, Ordering::SeqCst);
        let accept_stop = std::sync::Arc::new(tokio::sync::Notify::new());
        *LIFECYCLE
            .accept_stop
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(accept_stop.clone());
        let task = tauri::async_runtime::spawn(async move {
            use hyper_util::rt::{TokioIo, TokioTimer};
            use hyper_util::service::TowerToHyperService;
            use tower::Service as _;
            // 连接数上限: axum::serve 不限连接, 空连接即可耗尽 fd; 128 条对局域网足够。
            let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(CONN_GLOBAL_MAX));
            // 单来源连接上限: 128 全局闸没有按 IP 细分, 一台设备每 9s 刷新即可
            // 占满全部槽位, 其余设备 accept 后立刻被断开(B2-6)。32/来源对浏览器
            // (keep-alive 数条)与批量脚本都够用, 超限直接关闭。
            static PEER_CONN: OnceLock<Mutex<HashMap<std::net::IpAddr, u32>>> = OnceLock::new();
            const PEER_CONN_MAX: u32 = 32;
            struct PeerConnGuard(std::net::IpAddr);
            impl Drop for PeerConnGuard {
                fn drop(&mut self) {
                    let slot = PEER_CONN.get_or_init(|| Mutex::new(HashMap::new()));
                    if let Ok(mut m) = slot.lock() {
                        if let Some(c) = m.get_mut(&self.0) {
                            *c = c.saturating_sub(1);
                            if *c == 0 {
                                m.remove(&self.0);
                            }
                        }
                    }
                }
            }
            let mut rx = rx;
            let mut conns = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    _ = &mut rx => break,
                    _ = accept_stop.notified() => break,
                    // Reap finished tasks even when the listener is continuously ready.
                    Some(_) = conns.join_next(), if !conns.is_empty() => {}
                    accepted = listener.accept() => {
                        let (stream, addr) = match accepted {
                            Ok(v) => v,
                            // fd 耗尽等 accept 错误: 短暂让出, 避免空转 100% CPU
                            Err(_) => { tokio::time::sleep(Duration::from_millis(20)).await; continue; }
                        };
                        let Ok(permit) = slots.clone().try_acquire_owned() else {
                            drop(stream);   // 连接已满: 直接关闭, 不再 spawn 任务
                            continue;
                        };
                        // 按 rate_key 聚合(IPv6 /64 视为同一来源): 否则轮换 /64 内地址
                        // 即可绕过 32/来源, 用极少主机占满 128 个全局连接槽
                        let peer_ip = rate_key(addr.ip());
                        {
                            let slot = PEER_CONN.get_or_init(|| Mutex::new(HashMap::new()));
                            let mut m = match slot.lock() { Ok(g) => g, Err(_) => { drop(stream); drop(permit); continue; } };
                            let c = m.entry(peer_ip).or_insert(0);
                            if *c >= PEER_CONN_MAX {
                                drop(stream);   // 单来源连接超限
                                drop(permit);
                                continue;
                            }
                            *c += 1;
                        }
                        let conn_guard = PeerConnGuard(peer_ip);
                        let mut app = app.clone();
                        conns.spawn(async move {
                            let svc = match app.call(addr).await {
                                Ok(s) => s,
                                Err(_) => return,
                            };
                            let svc = TowerToHyperService::new(svc);
                            // 只服务 HTTP/1.1(局域网明文 + WebSocket 升级): 不编译 h2 代码
                            let mut builder = hyper::server::conn::http1::Builder::new();
                            // 请求头 10s 内必须读完: 挡住"连上不发/发半截 header"的慢连接
                            builder
                                .timer(TokioTimer::new())
                                .header_read_timeout(Duration::from_secs(10));
                            let _ = builder
                                .serve_connection(TokioIo::new(stream), svc)
                                .with_upgrades()
                                .await;
                            drop(permit);
                            drop(conn_guard);
                        });
                    }
                }
            }
            drop(listener);
            // 关闭: 给在途请求 1s 收尾, 然后中止, 避免 stop() 后残留连接
            if !conns.is_empty() {
                let grace = tokio::time::sleep(Duration::from_secs(1));
                tokio::pin!(grace);
                loop {
                    tokio::select! {
                        _ = &mut grace => { conns.abort_all(); break; }
                        Some(_) = conns.join_next() => {}
                        else => break,
                    }
                }
                while conns.join_next().await.is_some() {}
            }
        });
        *slot = Some(ServerHandle {
            port,
            shutdown: tx,
            task,
        });
        drop(slot);
        if want_lan {
            ensure_discovery();
        }
        start_permit_watermark_watch();
        check()?;
        push_log_ok(format!("服务已启动 端口 {port} 目录 {}", shown_share.display()));
        audit_service_event("service-start", format!("端口 {port} · 目录 {}", shown_share.display()));
        if let Some(requested) = preferred.filter(|requested| *requested != port) {
            push_log_warn(format!("首选端口 {requested} 被占用，已顺延至 {port}"));
        }
        push_log(format!("共享目录当前 {n} 个文件 · 访问地址：http://{ip}:{port}"));
        broadcast_event("status:up");
        // 启动即三连发宣告 + 主动探测, 不等 3s 周期; 同网段已有设备会立即回包。
        // 1s 后零确认再自动扫网段(分级发现), 跨子网/组播被过滤时也能找到对方。
        announce_burst();
        send_discovery_probe();
        scan_if_silent(false);
        // 尾表达式不得门控(2026-12-22 android-check 实锤 E0308): share-device-id 关闭
        // 的构建(安卓精简)若剔除 Ok(port), async 块退化为 (), block_on 期望 Result 失配。
        // 服务器启动本身不依赖设备身份, 所有构建都返回 Ok(port)。
        Ok(port)
    })
}

/// 服务启动时清理**过期**的上传断点文件(*.ccpart 及其 .meta, 超过 UPLOAD_PART_TTL_SECS)。
/// 期内保留: 服务重启后客户端重选同一文件, 会话指纹命中即可续传
/// (Android 退后台被杀/电脑重启不再无声归零); 只有过期垃圾才回收磁盘。
/// 不跟随符号链接: 否则会删到共享目录之外(或把外部目录列进文件表)。
/// 启动清理预算: 共享目录可能很大/在网络盘上, setup 线程不能无限递归。
pub(crate) const CLEAN_MAX_ENTRIES: usize = 20_000;
pub(crate) const CLEAN_MAX_DEPTH: usize = 32;
pub(crate) const CLEAN_BUDGET_MS: u128 = 1_500;
pub(crate) struct CleanBudget {
    deadline: std::time::Instant,
    seen: usize,
    capped: bool,
}
impl CleanBudget {
    fn new() -> Self {
        Self {
            deadline: std::time::Instant::now()
                + std::time::Duration::from_millis(CLEAN_BUDGET_MS as u64),
            seen: 0,
            capped: false,
        }
    }
    fn tick(&mut self) -> bool {
        self.seen += 1;
        if self.seen > CLEAN_MAX_ENTRIES || std::time::Instant::now() > self.deadline {
            self.capped = true;
            return false;
        }
        true
    }
}

/// 启动清理预算用尽的统一文案(clean_stale_parts / clean_incomplete_uploads 共用):
/// 单一事实来源, 改文案只改这里。
#[track_caller]
fn push_cleanup_budget_warn() {
    push_log_warn("启动清理量较大，本次只处理了一部分，剩余部分下次启动继续".into());
}

pub(crate) fn clean_stale_parts(share: &Path) {
    fn expired(md: &std::fs::Metadata) -> bool {
        // 比较"距今的年龄": now - mtime。曾误写成 mtime - UNIX_EPOCH(mtime 的 epoch
        // 秒值 ~1.79e9 恒 ≥ TTL), 所有文件都被判过期, 7 天保留成空实现
        match md.modified() {
            // 未来 mtime(系统时钟被改过)按未过期保留: 宁多留 7 天也不误删进行中断点
            Ok(t) => SystemTime::now()
                .duration_since(t)
                .map(|d| d.as_secs() >= UPLOAD_PART_TTL_SECS)
                .unwrap_or(false),
            Err(_) => false,
        }
    }
    fn walk(dir: &Path, n: &mut usize, depth: usize, budget: &mut CleanBudget) {
        if depth > CLEAN_MAX_DEPTH {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            if !budget.tick() {
                return;
            }
            let p = e.path();
            let Ok(md) = e.metadata() else { continue }; // DirEntry::metadata 不跟随符号链接
            if md.is_dir() {
                walk(&p, n, depth + 1, budget);
            } else if md.is_file()
                && expired(&md)
                && p.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|name| {
                        let low = name.to_ascii_lowercase();
                        // Keep the ownership record until the corresponding part is gone,
                        // independent of directory iteration order and its own age.
                        if let Some(part) = low.strip_suffix(UPLOAD_PART_META_SUFFIX) {
                            if part.ends_with(UPLOAD_PART_SUFFIX)
                                && require_absent(&dir.join(&name[..part.len()])).is_err()
                            {
                                return false;
                            }
                        }
                        // Direct upload, local import and capture export stages can
                        // survive a crash; neither their name nor age proves ownership.
                        // Capture destinations may also be outside this startup scan.
                        // Only session artifacts with matching metadata can expire.
                        session_part_meta_matches(&p, &low)
                    })
                && std::fs::remove_file(&p).is_ok()
            {
                *n += 1;
            }
        }
    }
    let mut n = 0;
    let mut budget = CleanBudget::new();
    walk(share, &mut n, 0, &mut budget);
    if n > 0 {
        push_log(format!(
            "已清理 {n} 个过期的上传断点文件（超过 {}s）",
            UPLOAD_PART_TTL_SECS
        ));
    }
    if budget.capped {
        push_cleanup_budget_warn();
    }
}

/// Move within one filesystem without replacing any directory entry (including dangling links).
pub(crate) fn rename_exclusive(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
    {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let from = CString::new(from.as_os_str().as_bytes())?;
        let to = CString::new(to.as_os_str().as_bytes())?;
        #[cfg(target_vendor = "apple")]
        let rc = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let rc = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        if rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
        }
        let wide = |p: &Path| -> std::io::Result<Vec<u16>> {
            let mut s: Vec<_> = p.as_os_str().encode_wide().collect();
            if s.contains(&0) {
                return Err(std::io::ErrorKind::InvalidInput.into());
            }
            s.push(0);
            Ok(s)
        };
        let (from, to) = (wide(from)?, wide(to)?);
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    #[cfg(any(
        target_vendor = "apple",
        target_os = "linux",
        target_os = "android",
        windows
    ))]
    return Ok(());
    #[cfg(not(any(
        target_vendor = "apple",
        target_os = "linux",
        target_os = "android",
        windows
    )))]
    Err(std::io::ErrorKind::Unsupported.into())
}

pub(crate) fn require_absent(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(std::io::ErrorKind::AlreadyExists.into()),
        Err(e) => Err(e),
    }
}

pub(crate) fn require_free_marker(dest: &Path) -> std::io::Result<()> {
    let base = dest
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(std::io::ErrorKind::InvalidInput)?;
    require_absent(&dest.with_file_name(format!(".{base}.ccup")))
}

pub(crate) fn recover_incomplete(
    path: &Path,
    name: &str,
    candidates: usize,
) -> std::io::Result<()> {
    for i in 0..candidates {
        let suffix = if i == 0 {
            String::new()
        } else {
            format!("-{i}")
        };
        let alt = path.with_file_name(format!("{name}.incomplete{suffix}"));
        match require_free_marker(&alt).and_then(|()| rename_exclusive(path, &alt)) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            result => return result,
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// Recover old direct-write uploads without overwriting existing files.
pub(crate) fn clean_incomplete_uploads(share: &Path) {
    fn walk(dir: &Path, n: &mut usize, depth: usize, budget: &mut CleanBudget) {
        if depth > CLEAN_MAX_DEPTH {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            if !budget.tick() {
                return;
            }
            let p = e.path();
            let Ok(md) = e.metadata() else { continue };
            if md.is_dir() {
                walk(&p, n, depth + 1, budget);
                continue;
            }
            if !md.is_file() {
                continue;
            }
            let Some(fname) = p.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            // 用 strip 而不是字节切片: 名为 ".ccup" 的文件会让 fname[1..0] 越界 panic
            let Some(final_name) = fname
                .strip_prefix('.')
                .and_then(|s| s.strip_suffix(".ccup"))
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let final_path = dir.join(final_name);
            // Only a namespaced record authorizes recovery. Neither "ok" nor a bare
            // hex string establishes ownership, even if a sibling has the stated size.
            let Some(content) = read_ccup_prefix(&p, 256) else {
                continue;
            };
            let mut lines = content.lines();
            let token = lines.next().unwrap_or("").trim();
            let declared = lines.next().and_then(|s| s.trim().parse::<u64>().ok());
            if !is_upload_token(token)
                || safe_rel_path(final_name, true).as_deref() != Some(final_name)
            {
                continue;
            }
            match std::fs::symlink_metadata(&final_path) {
                Ok(md) if md.is_file() && declared != Some(md.len()) => {
                    if let Err(e) = recover_incomplete(&final_path, final_name, 1000) {
                        push_log_warn(format!("未能安全保留上传残留 {final_name}（{e}），已保留标记文件"));
                        continue;
                    }
                }
                Ok(md) if md.is_file() => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                _ => continue,
            }
            if std::fs::remove_file(&p).is_ok() {
                *n += 1;
            }
        }
    }
    let mut n = 0;
    let mut budget = CleanBudget::new();
    walk(share, &mut n, 0, &mut budget);
    if n > 0 {
        push_log(format!("已清理 {n} 个上次未传完的半截文件"));
    }
    if budget.capped {
        push_cleanup_budget_warn();
    }
}

/// WS 踢出通道: 停服时先让所有 WS handler 主动退出 —— 否则 hyper 的优雅关闭会
/// 等待挂着的 WebSocket(手机息屏不回包)直至超时, 停服在主线程上卡住数秒。
pub(crate) fn ws_kick() -> &'static broadcast::Sender<()> {
    static TX: OnceLock<broadcast::Sender<()>> = OnceLock::new();
    TX.get_or_init(|| broadcast::channel(4).0)
}

/// 停止服务(踢掉 WS 后等待优雅关闭, 带超时)。
/// 不等待的话紧接着 start() 会因旧监听端口未释放而顺延到别的端口, 用户刚复制的地址即失效。
/// start/stop 共用的生命周期锁(取代 start 内部局部 START_GUARD)
pub(crate) fn lifecycle_lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

/// 运行标记: 启动写、干净停服清 —— 进程重启后据此感知"上次未正常退出"。
/// (原 LAST_EXIT_CLEAN 内存态标志重启即复位, 永远感知不到, 死代码已移除)
fn running_mark_file() -> std::path::PathBuf {
    // Android/iOS 壳: HOME 语义无效, 用 lib.rs 注入的平台数据目录 ——
    // 否则崩溃自检标记写入失败被吞, "上次未正常退出"告警永不触发(终审第 3 遍 P3)
    #[cfg(any(target_os = "android", target_os = "ios"))]
    if let Some(d) = crate::server::ws::platform_default_dir() {
        return std::path::Path::new(d).join(".ccflash-running-mark");
    }
    #[cfg(target_os = "windows")]
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:".into());
    #[cfg(not(target_os = "windows"))]
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    std::path::Path::new(&home).join(".ccflash-running-mark")
}

async fn wait_for_uploads(uploads: &Mutex<HashMap<PathBuf, usize>>) {
    while !uploads.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn finish_stop_after_uploads(
    state: &'static LifecycleState,
    uploads: &'static Mutex<HashMap<PathBuf, usize>>,
    grace: Duration,
    flush: impl FnOnce() + Send + 'static,
) -> bool {
    let drained = tauri::async_runtime::block_on(async {
        tokio::time::timeout(grace, wait_for_uploads(uploads))
            .await
            .is_ok()
    });
    if drained {
        state.finish_stop(flush);
        return true;
    }
    // Blocking publications can outlive their request. Keep this Stop in charge
    // of teardown until they finish bookkeeping; don't let a retry or Start
    // bypass the final flush. 上限 300s: 正常上传/发布秒级完成, 只有网络盘写挂死
    // 之类的病态场景才会触顶 —— 触顶后照常收尾退出, 不让应用退出/重启被单个
    // 卡死的磁盘 IO 无限拖延(2026-12-24 深检 P2)。
    const TEARDOWN_TAIL_CAP: Duration = Duration::from_secs(300);
    tauri::async_runtime::spawn(async move {
        if tokio::time::timeout(TEARDOWN_TAIL_CAP, wait_for_uploads(uploads))
            .await
            .is_err()
        {
            push_log_warn("上传收尾超过 300s 仍未完成，继续执行停止收尾".into());
        }
        let _ = tauri::async_runtime::spawn_blocking(move || state.finish_stop(flush)).await;
    });
    false
}

pub fn stop() -> bool {
    stop_inner(false)
}

#[cfg(desktop)]
pub(crate) fn stop_for_app_exit() {
    let _ = stop_inner(true);
}

fn stop_inner(for_app_exit: bool) -> bool {
    // end_for_service_stop 已移至 lifecycle 锁成功获取之后(遍4中2):
    // 原先入口处先拆共享桌面, 若随后锁 10s 超时返回 false("停止失败, 服务继续跑"),
    // 正在进行的共享会话已被强制结束——一次"失败"的停止造成不可恢复副作用。
    // 并发 stop: 第二个直接返回, 绝不把 STOPPING 置回 false —— 否则 start 会在
    // 第一个 stop 仍在关闭时拿到锁启动, 出现"已停止但仍运行/端口漂移"
    let slot = running_slot().lock().unwrap_or_else(|e| e.into_inner());
    // Keep serving an existing Stop handoff, but don't start another teardown
    // after the exit coordinator has observed completion.
    if app_exiting() && !for_app_exit && !pending_stop().load(Ordering::SeqCst) {
        return false;
    }
    if stop_in_flight().swap(true, Ordering::SeqCst) {
        // 已有停止在途。挂起中的停止(上次锁超时返回)允许重试 —— 否则用户再点
        // "停止"会被静默吞掉; 普通并发 stop 仍直接拒绝, 绝不把 stopping 提前清掉。
        if !pending_stop().swap(false, Ordering::SeqCst) {
            return false;
        }
    } else {
        // 本次 stop 即将真实执行, 挂起标志作废
        pending_stop().store(false, Ordering::SeqCst);
        LIFECYCLE.stop_generation.fetch_add(1, Ordering::SeqCst);
    }
    // 入口即置位: 必须先于抢生命周期锁 —— 否则 start 在"检查通过后、stop 开始前"
    // 的空档拿到锁直接 bind, 仍会与在途优雅关闭抢端口(地址漂移窗口没关死)
    stopping().store(true, Ordering::SeqCst);
    let cancelled_start = LIFECYCLE.starting.load(Ordering::SeqCst);
    LIFECYCLE
        .pending_listener
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(accept_stop) = LIFECYCLE
        .accept_stop
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        accept_stop.notify_one();
    }
    drop(slot);
    // 生命周期锁与 start 互斥; running_slot 锁只保护 handle 的接管。
    // start 会在持锁期间扫描共享目录, 网络盘/休眠外接盘上一次 read_dir 可阻塞很久 ——
    // 这里用带超时的 try_lock, 避免托盘/HTTP 控制面跟着永久挂起。
    let lifecycle = {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match lifecycle_lock().try_lock() {
                Ok(g) => break g,
                Err(std::sync::TryLockError::Poisoned(p)) => break p.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {
                    if std::time::Instant::now() >= deadline {
                        push_log_warn(
                            "停止服务超时：启动清理仍在等待共享目录响应（可能是已断开的网络盘），停止请求已挂起，稍后自动执行"
                                .into(),
                        );
                        pending_stop().store(true, Ordering::SeqCst);
                        // Pair with the startup's post-unlock check: either it sees pending,
                        // or the timed-out Stop observes that the lock has already freed.
                        if let Ok(g) = lifecycle_lock().try_lock() {
                            if pending_stop().swap(false, Ordering::SeqCst) {
                                break g;
                            }
                        }
                        return false;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }
    };
    crate::server::discovery::stop_discovery_threads();
    #[cfg(all(feature = "share-desktop", desktop))]
    crate::share::end_for_service_stop();
    let handle = running_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    let was_running = handle.is_some();
    drop(lifecycle);
    if let Some(h) = handle {
        // 正常停止时发 bye, 对端立刻移除; 异常断电仍由设备列表 TTL(DEVICE_TTL_SECS=60s) 兜底。
        let _ = ws_kick().send(());
        let _ = h.shutdown.send(());
        send_discovery_bye();
        broadcast_event("status:down");
        audit_service_event("service-stop", "服务已停止".into());
        let task = h.task;
        tauri::async_runtime::block_on(async move {
            let mut task = task;
            if tokio::time::timeout(std::time::Duration::from_secs(2), &mut task)
                .await
                .is_err()
            {
                task.abort(); // 超时必须显式中止: 直接 drop JoinHandle 是 detach 不是取消,
                              // 反复启停会在后台累积僵尸 serve 任务/连接
                              // abort 后短等任务真正退出: 否则紧接的 start() 可能因旧 listener
                              // 尚未释放而不必要地顺延端口(网页端表现为地址漂移失联)
                let _ =
                    tokio::time::timeout(std::time::Duration::from_millis(300), &mut task).await;
            }
        });
    }
    let completed = finish_stop_after_uploads(
        &LIFECYCLE,
        active_uploads(),
        Duration::from_secs(3),
        move || {
            flush_persistents();
            if was_running {
                let _ = std::fs::remove_file(running_mark_file());
                push_log("服务已停止".into());
            }
        },
    );
    if !completed {
        push_log_warn("停止服务超时：仍有上传在收尾，完成后将自动结束停止操作".into());
    }
    completed && (was_running || cancelled_start)
}

/// 应用启动时自动拉起(失败仅打日志, 不阻断 GUI)。
/// 回放上次指定的端口: 重启应用后地址不漂移
pub(crate) fn autostart_at_generation(generation: u64) -> Result<u16, String> {
    start_at_generation(last_preferred_port(), generation)
}

#[cfg(test)]
#[test]
fn delayed_autostart_cannot_override_stop() {
    let generation = stop_generation();
    let _ = stop();
    assert!(start_at_generation(None, generation).unwrap_err().contains("已取消"));
    assert!(!is_running());
}

#[cfg(test)]
#[test]
fn stop_timeout_keeps_start_blocked_until_publication_and_flush_finish() {
    static STATE: LifecycleState = LifecycleState::new();
    static UPLOADS: OnceLock<Mutex<HashMap<PathBuf, usize>>> = OnceLock::new();
    let uploads = UPLOADS.get_or_init(|| Mutex::new(HashMap::from([(PathBuf::from("stage"), 1)])));
    STATE.stopping.store(true, Ordering::SeqCst);
    STATE.stop_in_flight.store(true, Ordering::SeqCst);
    let (flushing, flush_started) = std::sync::mpsc::channel();
    let (release_flush, released) = std::sync::mpsc::channel();
    let watchdog = Duration::from_secs(5);

    assert!(!finish_stop_after_uploads(
        &STATE,
        uploads,
        Duration::ZERO,
        move || {
            assert!(uploads.lock().unwrap().is_empty());
            flushing.send(()).unwrap();
            released.recv_timeout(watchdog).unwrap();
        },
    ));
    assert!(STATE.teardown_in_progress());
    assert!(STATE.stop_in_flight.load(Ordering::SeqCst));
    assert!(!STATE.pending_stop.load(Ordering::SeqCst));
    assert_eq!(
        flush_started.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    );
    #[cfg(desktop)]
    {
        assert!(STATE.begin_app_exit());
        assert!(!STATE.begin_app_exit());
    }

    uploads.lock().unwrap().clear(); // The blocking publication has finished bookkeeping.
    flush_started.recv_timeout(watchdog).unwrap();
    assert!(STATE.teardown_in_progress());
    assert!(STATE.stop_in_flight.load(Ordering::SeqCst));
    tauri::async_runtime::block_on(async {
        assert!(tokio::time::timeout(Duration::ZERO, STATE.wait_for_stop_completion())
            .await
            .is_err());
    });
    release_flush.send(()).unwrap();
    tauri::async_runtime::block_on(async {
        tokio::time::timeout(watchdog, STATE.wait_for_stop_completion())
            .await
            .expect("Stop should finish once the flush returns");
    });
}

#[cfg(test)]
#[test]
fn stop_with_empty_upload_registry_flushes_before_success() {
    static STATE: LifecycleState = LifecycleState::new();
    static UPLOADS: OnceLock<Mutex<HashMap<PathBuf, usize>>> = OnceLock::new();
    let uploads = UPLOADS.get_or_init(Default::default);
    STATE.stopping.store(true, Ordering::SeqCst);
    STATE.stop_in_flight.store(true, Ordering::SeqCst);
    let (flushed, flush_done) = std::sync::mpsc::channel();
    assert!(finish_stop_after_uploads(
        &STATE,
        uploads,
        Duration::ZERO,
        move || {
            assert!(STATE.teardown_in_progress());
            flushed.send(()).unwrap();
        },
    ));
    assert_eq!(flush_done.try_recv(), Ok(()));
    assert!(!STATE.teardown_in_progress());
}

pub(crate) fn desktop_lan_pref(saved: std::io::Result<String>) -> bool {
    match saved {
        Ok(text) => text.trim() == "1",
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

pub(crate) fn lan_pref_file() -> PathBuf {
    port_pref_file().with_file_name("open_lan_pref")
}

pub(crate) fn lan_pref_slot() -> &'static Mutex<bool> {
    static PREF: OnceLock<Mutex<bool>> = OnceLock::new();
    PREF.get_or_init(|| {
        Mutex::new(!cfg!(desktop) || desktop_lan_pref(std::fs::read_to_string(lan_pref_file())))
    })
}

pub(crate) fn open_lan() -> bool {
    *lan_pref_slot().lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn set_open_lan(open: bool) -> Result<(), String> {
    if !open {
        return Err("不支持通过此命令关闭局域网访问".into());
    }
    let mut live = lan_pref_slot().lock().unwrap_or_else(|e| e.into_inner());
    if !*live {
        persist_then_set(&mut *live, true, |_| {
            write_secret_atomic(&lan_pref_file(), b"1")
        })
        .map_err(|e| format!("局域网访问偏好保存失败: {e}"))?;
    }
    Ok(())
}

/// 服务状态的唯一快照来源。`running` 只反映 handle 是否仍存在,
/// `phase` 额外表达优雅停服过程, 供 HTTP/IPC 使用同一口径。
pub(crate) fn service_snapshot() -> ServiceSnapshot {
    let running = running_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some();
    ServiceSnapshot::from_state(
        running,
        service_port().load(Ordering::Relaxed),
        lan_ip(),
        stopping().load(Ordering::SeqCst),
    )
}

pub fn status() -> (bool, u16, String) {
    let snapshot = service_snapshot();
    (snapshot.running, snapshot.port, snapshot.ip)
}

/// 托盘/外部打开网页用的地址: 安全模式只监听回环时不能给局域网 IP(必然打不开)。
pub fn web_url() -> String {
    let (running, port, _) = status();
    if !running || port == 0 {
        return String::new();
    }
    let host = if LAN_ACTIVE.load(Ordering::Relaxed) {
        lan_ip()
    } else {
        "127.0.0.1".to_string()
    };
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host
    };
    format!("http://{host}:{port}")
}
