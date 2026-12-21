// 日志子系统(2026-12-04 从 server.rs 拆出, 审查 P1-1 首块):
// 结构化环形日志(warn/普通双 FIFO)、写入家族、来源限流与清空。
// 上层(server.rs)仅保留 rate_key 包装与调用点。
use crate::config::{LOG_LINE_MAX, REQ_LOG_MAX, WARN_LOG_RESERVE};
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn now_ts() -> String {
    #[cfg(unix)]
    {
        let dur = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let now = dur.as_secs() as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        // localtime_r 是线程安全的; 失败时退回 UTC 秒级格式化
        if unsafe { libc::localtime_r(&now, &mut tm) }.is_null() {
            return format!("{now}");
        }
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec,
            dur.subsec_millis()
        )
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { GetLocalTime(&mut st) };
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
        )
    }
    #[cfg(not(any(unix, windows)))]
    {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        format!("{secs}")
    }
}

/// 结构化日志条目(loguru 风格): 全量时间戳 + 级别 + 来源位置 + 消息
#[derive(serde::Serialize, Clone)]
pub(crate) struct LogEntry {
    /// 本地时间 YYYY-MM-DD HH:MM:SS.mmm(托盘常驻应用跨天运行, 日期必须带)
    pub(crate) ts: String,
    /// info→INFO / ok→SUCCESS / warn→WARNING / err→ERROR(前端映射展示)
    pub(crate) level: String,
    /// 来源位置 `文件名:行号`(loguru <location> 的对应物, track_caller 捕获调用点)
    pub(crate) loc: String,
    pub(crate) msg: String,
}

impl LogEntry {
    pub(crate) fn lvl_upper(&self) -> String {
        self.level.to_uppercase()
    }
}

/// 日志环: warn(安全/审计事件)与普通(info/ok/err)分开两条 FIFO ——
/// ① 淘汰都是 O(1) pop_front, 不再有 VecDeque::remove 的 O(n) 移位;
/// ② warn 预留区由 WARN_CAP 独立保证, 普通日志刷满也挤不掉安全事件;
/// ③ 读取用 snapshot() 按 ts 归并, 消费方(日志面板/诊断包)格式不变。
/// (2026-12-04 审查 P1: 旧单队列实现是全部请求的串行点, 且淘汰在线性扫描)
#[derive(Default)]
pub(crate) struct LogQ {
    pub(crate) warn: VecDeque<LogEntry>,
    pub(crate) routine: VecDeque<LogEntry>,
    /// 因环满被淘汰的普通日志总数(可观测: 丢弃量大说明日志速率过高)
    pub(crate) dropped: u64,
}

const WARN_CAP: usize = WARN_LOG_RESERVE;
const ROUTINE_CAP: usize = REQ_LOG_MAX.saturating_sub(WARN_CAP);

impl LogQ {
    fn push(&mut self, level: &str, entry: LogEntry) {
        if level == "warn" {
            self.warn.push_back(entry);
            while self.warn.len() > WARN_CAP {
                self.warn.pop_front();
            }
        } else {
            self.routine.push_back(entry);
            while self.routine.len() > ROUTINE_CAP {
                self.routine.pop_front();
                self.dropped += 1;
            }
        }
    }

    /// 按 ts 归并双队列(各自时间单调), 供日志面板/诊断包消费
    pub(crate) fn snapshot(&self) -> Vec<LogEntry> {
        let mut out = Vec::with_capacity(self.warn.len() + self.routine.len());
        out.extend(self.warn.iter().cloned());
        out.extend(self.routine.iter().cloned());
        out.sort_by(|a, b| a.ts.cmp(&b.ts));
        out
    }
}

pub(crate) fn req_log() -> &'static Mutex<LogQ> {
    static LOGS: OnceLock<Mutex<LogQ>> = OnceLock::new();
    LOGS.get_or_init(|| Mutex::new(LogQ::default()))
}

/// track_caller 链式透传: push_log_* 又是 track_caller, Location::caller()
/// 拿到的是**最原始调用点**的 文件名:行号
#[track_caller]
pub(crate) fn push_log_lvl(level: &str, line: String) {
    let at = std::panic::Location::caller();
    let file = at.file().rsplit(['/', '\\']).next().unwrap_or(at.file());
    // 统一消毒: ① 剥 CR/LF 防日志注入(?nick=%0A 伪造条目/嫁祸 IP);
    // ② 整行硬截断——hyper 允许数百 KB 的 URL, 不截断可把内存推高数百 MB
    let clean: String = line
        .replace(['\r', '\n'], " ")
        .chars()
        .take(LOG_LINE_MAX)
        .collect();
    let entry = LogEntry {
        ts: now_ts(),
        level: level.to_string(),
        loc: format!("{file}:{}", at.line()),
        msg: clean,
    };
    req_log()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(level, entry); // 锁内仅 push/pop_front, O(1)
}

#[track_caller]
pub(crate) fn push_log(line: String) {
    push_log_lvl("info", line);
}
/// 常用级别便捷封装: 成功 / 失败 / 可疑——调用点直接表意, 桌面面板按级着色
#[track_caller]
pub(crate) fn push_log_ok(line: String) {
    push_log_lvl("ok", line);
}
#[track_caller]
pub(crate) fn push_log_err(line: String) {
    push_log_lvl("err", line);
}
#[track_caller]
pub(crate) fn push_log_warn(line: String) {
    push_log_lvl("warn", line);
}

/// 审计日志准入: 每个来源 IPv4/IPv6-/64 每分钟最多记 60 条失败请求。
/// 未认证的局域网设备可以用 2000+ 次 404 把 PIN 锁定、删除、上传完成等安全事件
/// 挤出环形队列(审计规避); 限流后只保留有代表性的失败行。安全事件(锁定告警等)
/// 走 push_log_warn 直接入队, 不经此准入。
const LOG_FAILS_PER_MIN: u32 = 60;
fn log_rate() -> &'static Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>> {
    static RATE: OnceLock<Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>>> =
        OnceLock::new();
    RATE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn log_admit_key(key: std::net::IpAddr) -> bool {
    let now = std::time::Instant::now();
    let mut m = log_rate().lock().unwrap_or_else(|e| e.into_inner());
    if m.len() > 1024 {
        m.retain(|_, (_, t)| now.duration_since(*t).as_secs() < 60);
    }
    let e = m.entry(key).or_insert((0, now));
    if now.duration_since(e.1).as_secs() >= 60 {
        *e = (0, now);
    }
    if e.0 >= LOG_FAILS_PER_MIN {
        return false;
    }
    e.0 = e.0.saturating_add(1);
    true
}

#[cfg(test)]
mod log_ring_tests {
    use super::*;

    #[test]
    fn log_ring_keeps_warn_reserve_and_merges_in_ts_order() {
        let _g = crate::server::tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        clear_logs();
        // 普通日志刷满 ROUTINE_CAP: 最早的 info 被淘汰, 但 warn 全保留
        for i in 0..(ROUTINE_CAP + 50) {
            push_log_lvl("info", format!("filler {i}"));
        }
        push_log_warn("安全事件: PIN 锁定".into());
        let snap = req_log()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot();
        let warns: Vec<&LogEntry> = snap.iter().filter(|e| e.level == "warn").collect();
        assert!(
            warns.iter().any(|w| w.msg.contains("PIN 锁定")),
            "warn 预留区被普通日志挤占"
        );
        assert!(snap.iter().filter(|e| e.level != "warn").count() <= ROUTINE_CAP);
        // 归并输出按 ts 单调(容许并列)
        for w in snap.windows(2) {
            assert!(
                w[0].ts <= w[1].ts,
                "snapshot 顺序错乱: {} > {}",
                w[0].ts,
                w[1].ts
            );
        }
        clear_logs();
    }

    #[test]
    fn log_ring_warn_cap_bounded_and_clear_empties_both() {
        let _g = crate::server::tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        clear_logs();
        for i in 0..(WARN_CAP + 30) {
            push_log_lvl("warn", format!("w {i}"));
        }
        push_log_lvl("info", "info-only".into());
        let q = req_log().lock().unwrap_or_else(|e| e.into_inner());
        assert!(q.warn.len() <= WARN_CAP, "warn 超上限: {}", q.warn.len());
        // 并行测试可能往共享环写别的条目: 只断言我们的 info 在场, 不断言精确长度
        assert!(q.routine.iter().any(|e| e.msg == "info-only"));
        drop(q);
        clear_logs();
        let snap = req_log()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot();
        // clear 已清双队列(自身补一条标记); 并行噪声条目不做精确计数
        assert!(snap.iter().any(|e| e.msg.contains("日志已清空")));
        assert!(snap.iter().all(|e| !e.msg.contains("info-only")));
    }
}

#[cfg(test)]
mod log_ring_bench {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    #[test]
    fn log_ring_bench_multi_thread_throughput() {
        let _serial = crate::server::tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        clear_logs();
        let done = Arc::new(AtomicUsize::new(0));
        let start = std::time::Instant::now();
        let mut handles = Vec::new();
        for t in 0..8u64 {
            let done = done.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..10_000u64 {
                    push_log_lvl("info", format!("bench t{t} i{i}"));
                }
                done.fetch_add(1, Ordering::Relaxed);
            }));
        }
        for h in handles {
            let _ = h.join();
        }
        let elapsed = start.elapsed();
        let total = 8u64 * 10_000;
        println!(
            "[bench] log_ring: {} tasks x 10k = {} 条, {:?} ({:.0} 条/秒)",
            8,
            total,
            elapsed,
            total as f64 / elapsed.as_secs_f64()
        );
        clear_logs();
        // 健全性: 8 并发线程全部完成, 环容量受控
        assert_eq!(done.load(Ordering::Relaxed), 8);
        let q = req_log().lock().unwrap_or_else(|e| e.into_inner());
        assert!(q.routine.len() <= ROUTINE_CAP);
        assert!(elapsed < std::time::Duration::from_secs(60));
    }
}

/// 清空服务日志(保留一条标记, 便于确认清空动作已生效)。
pub(crate) fn clear_logs() {
    let dropped = {
        let mut q = req_log().lock().unwrap_or_else(|e| e.into_inner());
        q.warn.clear();
        q.routine.clear();
        q.dropped
    };
    push_log(format!("日志已清空(累计丢弃 {} 条)", dropped));
}
