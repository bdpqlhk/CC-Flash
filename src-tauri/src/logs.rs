// 日志子系统(2026-12-04 从 server.rs 拆出, 审查 P1-1 首块):
// 结构化环形日志(warn/err/普通三条 FIFO)、写入家族、来源限流、引擎 stderr 采集
// 与滚动文件日志。上层(server.rs)仅保留 rate_key 包装与调用点。
use crate::config::{ERR_LOG_RESERVE, LOG_LINE_MAX, REQ_LOG_MAX, WARN_LOG_RESERVE};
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

/// 源文件名 → 功能模块中文名: 让用户一眼看出"这条日志属于哪个功能"。
/// 新增子模块文件时补一行; 未收录的文件回退"服务"。
fn module_of(file: &str) -> &'static str {
    let stem = file.rsplit(['/', '\\']).next().unwrap_or(file);
    match stem {
        "transfer.rs" | "paths.rs" => "文件传输",
        "discovery.rs" => "设备发现",
        "pin.rs" => "访问安全",
        "chat.rs" => "聊天",
        "clipboard.rs" => "剪贴板",
        "ws.rs" => "实时通道",
        "diagnostics.rs" => "诊断",
        "voice.rs" => "语音转写",
        "baidu_ocr.rs" => "文字识别",
        "esp32_hid.rs" | "input.rs" | "iphone_control.rs" => "手机操控",
        "harmony.rs" | "scrcpy.rs" | "adb.rs" | "airplay.rs" | "manager.rs"
        | "component_store.rs" | "webrtc_video.rs" => "手机投屏",
        "engine_pack.rs" => "投屏组件",
        "worker.rs" | "auto_reconnect.rs" | "api.rs" => "屏幕共享",
        "assets.rs" => "页面服务",
        "logs.rs" => "日志",
        // runtime/server/lib/config 等主干与未收录文件统一归"服务"
        _ => "服务",
    }
}

/// 结构化日志条目(loguru 风格): 全量时间戳 + 级别 + 模块 + 来源位置 + 消息
#[derive(serde::Serialize, Clone)]
pub(crate) struct LogEntry {
    /// 本地时间 YYYY-MM-DD HH:MM:SS.mmm(托盘常驻应用跨天运行, 日期必须带)
    pub(crate) ts: String,
    /// info→信息/INFO / ok→成功/SUCCESS / warn→警告/WARNING / err→错误/ERROR
    /// (面板中文、文件/导出英文, 映射见 level_en 与前端 LVL_NAMES)
    pub(crate) level: String,
    /// 功能模块中文名(面板按模块展示/筛选; 引擎行由调用方指定)
    pub(crate) module: String,
    /// 来源位置 `文件名:行号`(loguru <location> 的对应物, track_caller 捕获调用点;
    /// 引擎行放 "来源#pid" 标签, 悬浮提示与导出可见)
    pub(crate) loc: String,
    pub(crate) msg: String,
}

/// 级别的英文 tag(日志文件/导出用, loguru 命名): ok→SUCCESS / warn→WARNING /
/// err→ERROR, 其余原样大写。面板展示用中文名由前端映射, 两侧口径见 README。
pub(crate) fn level_en(level: &str) -> String {
    match level {
        "ok" => "SUCCESS".into(),
        "warn" => "WARNING".into(),
        "err" => "ERROR".into(),
        other => other.to_uppercase(),
    }
}

/// 日志环: warn(安全/审计事件)、err(失败事件)与普通(info/ok)各一条 FIFO ——
/// ① 淘汰都是 O(1) pop_front, 不再有 VecDeque::remove 的 O(n) 移位;
/// ② warn/err 各有独立预留区, 普通日志刷满既挤不掉安全事件也挤不掉失败事件,
///    且 4xx/5xx 请求日志(2026-12-31 起 err 级)再猛也威胁不到 warn 安全环;
/// ③ 读取用 snapshot() 按 ts 归并, 消费方(日志面板/诊断包)格式不变。
/// (2026-12-04 审查 P1: 旧单队列实现是全部请求的串行点, 且淘汰在线性扫描)
#[derive(Default)]
pub(crate) struct LogQ {
    pub(crate) warn: VecDeque<LogEntry>,
    pub(crate) err: VecDeque<LogEntry>,
    pub(crate) routine: VecDeque<LogEntry>,
    /// 因环满被淘汰的普通日志总数(可观测: 丢弃量大说明日志速率过高)
    pub(crate) dropped: u64,
}

const WARN_CAP: usize = WARN_LOG_RESERVE;
const ERR_CAP: usize = ERR_LOG_RESERVE;
const ROUTINE_CAP: usize = REQ_LOG_MAX.saturating_sub(WARN_CAP).saturating_sub(ERR_CAP);

impl LogQ {
    fn push(&mut self, entry: LogEntry) {
        match entry.level.as_str() {
            "warn" => {
                push_capped(&mut self.warn, entry, WARN_CAP);
            }
            "err" => {
                push_capped(&mut self.err, entry, ERR_CAP);
            }
            // dropped 只计普通日志: 预留区有界溢出属设计内, 不算"丢日志"
            _ => self.dropped += push_capped(&mut self.routine, entry, ROUTINE_CAP) as u64,
        }
    }

    /// 按 ts 归并三队列(各自时间单调), 供日志面板/诊断包消费
    pub(crate) fn snapshot(&self) -> Vec<LogEntry> {
        let mut out = Vec::with_capacity(self.warn.len() + self.err.len() + self.routine.len());
        out.extend(self.warn.iter().cloned());
        out.extend(self.err.iter().cloned());
        out.extend(self.routine.iter().cloned());
        out.sort_by(|a, b| a.ts.cmp(&b.ts));
        out
    }
}

fn push_capped(q: &mut VecDeque<LogEntry>, entry: LogEntry, cap: usize) -> usize {
    q.push_back(entry);
    let mut evicted = 0;
    while q.len() > cap {
        q.pop_front();
        evicted += 1;
    }
    evicted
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
    push_log_lvl_mod(module_of(file), level, line);
}

/// 显式指定模块的写入(track_caller 透传原始调用点): 供请求日志中间件用 ——
/// 请求行的模块按请求类别归(下载→文件传输), 而不是中间件所在文件。
#[track_caller]
pub(crate) fn push_log_lvl_mod(module: &'static str, level: &str, line: String) {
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
        module: module.to_string(),
        loc: format!("{file}:{}", at.line()),
        msg: clean,
    };
    commit_entry(&entry);
}

/// 统一出口: 进内存环 + 落盘(桌面)。push 按值消费条目(锁内仅 push/pop_front, O(1));
/// 落盘失败内部静默禁用, 不递归记日志。
fn commit_entry(entry: &LogEntry) {
    req_log()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(entry.clone());
    #[cfg(desktop)]
    file_log::write_entry(entry);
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

/// 上传回执持久化失败的统一文案(clipboard.rs 停服直写 / discovery.rs 常规保存共用):
/// 单一事实来源, 改文案只改这里。
#[track_caller]
pub(crate) fn push_receipt_persist_fail() {
    push_log_warn("上传回执保存失败：极端情况下丢失响应的重试可能产生重复文件".into());
}

/// ---- 引擎子进程(ccflash-engine)stderr 采集 ----
/// webrtc_video(投屏)与 share worker(桌面共享)共用: 引擎侧故障此前只写自己的
/// stderr, 打包后无处可看, 用户报"投屏失败"时无据可查。
/// 上限在记录侧(每来源 120 行), 读取侧必须排空到 EOF —— 提前关闭读端会 EPIPE 吞错。
/// 级别 err: 引擎 stderr 只输出异常/拒绝, 进 err 预留环, 不占 warn 安全预留环。
const ENGINE_LINE_CAP: u32 = 120;
fn engine_line_rate() -> &'static Mutex<HashMap<String, u32>> {
    static RATE: OnceLock<Mutex<HashMap<String, u32>>> = OnceLock::new();
    RATE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// source 带 pid/会话号(如 "video-host#1234"), 会话结束自然不再写入。
pub(crate) fn push_engine_line(module: &'static str, source: &str, line: &str) {
    let mut counts = engine_line_rate().lock().unwrap_or_else(|e| e.into_inner());
    // 键随 pid 增长, 上限兜底防长寿命进程内存泄漏(清空后仅重置省流计数, 无害)
    if counts.len() > 64 {
        counts.clear();
    }
    let n = counts.entry(source.to_string()).or_insert(0);
    if *n >= ENGINE_LINE_CAP {
        return;
    }
    *n += 1;
    if *n == ENGINE_LINE_CAP {
        commit_entry(&LogEntry {
            ts: now_ts(),
            level: "err".into(),
            module: module.to_string(),
            loc: source.to_string(),
            msg: format!("[{source}] 后续输出已省略（达到 {ENGINE_LINE_CAP} 行上限）"),
        });
        return;
    }
    // 引擎行剥控制字符(CR/LF/\\0 等), 长度截断与 push_log_lvl 同口径
    let clean: String = line.chars().filter(|c| !c.is_control()).take(500).collect();
    commit_entry(&LogEntry {
        ts: now_ts(),
        level: "err".into(),
        module: module.to_string(),
        loc: source.to_string(),
        msg: format!("[{source}] {clean}"),
    });
}

/// ---- 滚动文件日志(desktop) ----
/// 内存环 2000 条重启即失忆; 文件保留跨次启动现场(崩溃/传输失败回查),
/// 路径 <data_dir>/logs/, 1MB 双世代轮转, 磁盘占用可忽略。
#[cfg(desktop)]
mod file_log {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};

    /// 单文件上限: 约 3000 行(行均 <400 字符), 与内存环量级一致
    pub(crate) const FILE_CAP: u64 = 1024 * 1024;
    const FILE_NAME: &str = "ccflash.log";
    const FILE_OLD_NAME: &str = "ccflash.old.log";

    struct FileLog {
        dir: PathBuf,
        file: File,
        written: u64,
    }

    static FILE_STATE: OnceLock<Mutex<Option<FileLog>>> = OnceLock::new();
    /// 任何一次写失败(磁盘满/权限)即静默禁用到进程结束: 不递归记日志, 不反复撞 IO
    static FAILED: AtomicBool = AtomicBool::new(false);
    #[cfg(test)]
    static TEST_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

    fn log_dir() -> Option<PathBuf> {
        #[cfg(test)]
        {
            // 测试构建只写显式注入的目录, 避免把测试日志写进真实数据目录
            return TEST_DIR.lock().unwrap_or_else(|e| e.into_inner()).clone();
        }
        #[cfg(not(test))]
        crate::engine_pack::resolved_data_dir()
            .ok()
            .map(|p| p.join("logs"))
    }

    /// 打开日志文件, 超限先轮转(当前→.old, 更旧的 .old 删除)。失败由调用方禁用。
    fn open_with_rotation(dir: &Path) -> std::io::Result<(File, u64)> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(FILE_NAME);
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if size >= FILE_CAP {
            let old = dir.join(FILE_OLD_NAME);
            let _ = std::fs::remove_file(&old);
            std::fs::rename(&path, &old)?;
            Ok((File::create(&path)?, 0))
        } else {
            let file = OpenOptions::new().create(true).append(true).open(&path)?;
            Ok((file, size))
        }
    }

    /// 每条日志落一行(与前端导出同款格式, 含模块名)。逐条 flush 换取崩溃现场
    /// 完整; FILE_STATE 锁内做 append+flush, 日志是用户事件级低频量, 可接受 ——
    /// 磁盘持续卡顿时首次写失败即 FAILED 禁用, 不会长期占锁。
    pub(crate) fn write_entry(entry: &super::LogEntry) {
        if FAILED.load(Ordering::Relaxed) {
            return;
        }
        let state = FILE_STATE.get_or_init(|| Mutex::new(None));
        // try_lock: 拿不到锁说明上一条正在写且可能挂起(网络盘场景) —— 丢弃本条
        // 不排队, 避免"一条挂起拖死所有记日志的线程"(2027-01-01 深检 P2)
        let mut guard = match state.try_lock() {
            Ok(guard) => guard,
            Err(_) => return,
        };
        if guard.is_none() {
            let Some(dir) = log_dir() else {
                return; // data_dir 未就绪: 不禁用, 下条日志再试
            };
            match open_with_rotation(&dir) {
                Ok((file, written)) => {
                    *guard = Some(FileLog { dir, file, written });
                }
                Err(_) => {
                    FAILED.store(true, Ordering::Relaxed);
                    return;
                }
            }
        }
        let line = format!(
            "{} [{}] [{}] {} - {}\n",
            entry.ts,
            super::level_en(&entry.level),
            entry.module,
            entry.loc,
            entry.msg
        );
        let Some(fl) = guard.as_mut() else {
            return;
        };
        if fl.file.write_all(line.as_bytes()).and_then(|_| fl.file.flush()).is_err() {
            FAILED.store(true, Ordering::Relaxed);
            *guard = None;
            return;
        }
        fl.written += line.len() as u64;
        if fl.written >= FILE_CAP {
            // 立即轮转: 下一条日志从新文件开始, .old 恒为最近一份完整历史。
            // Windows 对打开中的文件 rename 会 ACCESS_DENIED: 必须先释放句柄,
            // 所以整体取出重建, 而不是原地替换 file 字段。
            let FileLog { dir, file, .. } = guard.take().unwrap();
            drop(file);
            match open_with_rotation(&dir) {
                Ok((file, written)) => {
                    *guard = Some(FileLog { dir, file, written });
                }
                Err(_) => {
                    FAILED.store(true, Ordering::Relaxed);
                    // guard 已是 None: FAILED 禁用后不再重试
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn set_dir_for_tests(dir: Option<PathBuf>) {
        *TEST_DIR.lock().unwrap_or_else(|e| e.into_inner()) = dir;
    }

    #[cfg(test)]
    pub(crate) fn reset_for_tests() {
        FAILED.store(false, Ordering::Relaxed);
        *FILE_STATE
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// 轮转/常量仅供测试: 生产路径走 write_entry, 不暴露句柄
    #[cfg(test)]
    pub(crate) mod test_hooks {
        pub(crate) fn open_with_rotation(
            dir: &std::path::Path,
        ) -> std::io::Result<(std::fs::File, u64)> {
            super::open_with_rotation(dir)
        }
        pub(crate) fn file_cap() -> u64 {
            super::FILE_CAP
        }
        pub(crate) fn file_names() -> (&'static str, &'static str) {
            (super::FILE_NAME, super::FILE_OLD_NAME)
        }
    }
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
        // clear 已清三队列(自身补一条标记); 并行噪声条目不做精确计数
        assert!(snap.iter().any(|e| e.msg.contains("日志已清空")));
        assert!(snap.iter().all(|e| !e.msg.contains("info-only")));
    }

    #[test]
    fn log_ring_err_reserve_keeps_failures_and_warn_separate() {
        let _g = crate::server::tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        clear_logs();
        // err 刷满预留区: err 有界、warn 完全不受影响(4xx/5xx 洪水挤不掉安全事件)
        for i in 0..(ERR_CAP + 30) {
            push_log_lvl("err", format!("failure {i}"));
        }
        push_log_warn("安全事件: PIN 锁定".into());
        let q = req_log().lock().unwrap_or_else(|e| e.into_inner());
        assert!(q.err.len() <= ERR_CAP, "err 超上限: {}", q.err.len());
        let snap = q.snapshot();
        let warns: Vec<&LogEntry> = snap.iter().filter(|e| e.level == "warn").collect();
        assert!(
            warns.iter().any(|w| w.msg.contains("PIN 锁定")),
            "warn 预留区被 err 挤占"
        );
        assert!(snap.iter().filter(|e| e.level == "err").count() <= ERR_CAP);
        drop(q);
        clear_logs();
    }

    #[test]
    fn level_en_maps_all_four_levels() {
        assert_eq!(level_en("info"), "INFO");
        assert_eq!(level_en("ok"), "SUCCESS");
        assert_eq!(level_en("warn"), "WARNING");
        assert_eq!(level_en("err"), "ERROR");
        assert_eq!(level_en("custom"), "CUSTOM");
    }
}

#[cfg(all(test, desktop))]
mod file_log_tests {
    use super::file_log;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ccflash-logfile-test-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn log_file_rotation_renames_and_truncates() {
        let _g = crate::server::tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("rotate");
        let cap = file_log::test_hooks::file_cap();
        let (name, old) = file_log::test_hooks::file_names();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(old), "stale").unwrap();
        std::fs::write(dir.join(name), vec![b'a'; cap as usize]).unwrap();
        // 超限打开: 旧文件被顶到 .old, 新文件从零开始
        let (file, written) = file_log::test_hooks::open_with_rotation(&dir).unwrap();
        assert_eq!(written, 0);
        drop(file);
        assert_eq!(
            std::fs::metadata(dir.join(name)).unwrap().len(),
            0,
            "轮转后新文件应为空"
        );
        assert_eq!(
            std::fs::metadata(dir.join(&old)).unwrap().len(),
            cap,
            "旧内容应完整顶入 .old"
        );
        // 未超限打开: 追加模式, 保留既有内容
        std::fs::write(dir.join(name), b"keep").unwrap();
        let (file, written) = file_log::test_hooks::open_with_rotation(&dir).unwrap();
        drop(file);
        assert_eq!(written, 4);
        assert_eq!(std::fs::read(dir.join(name)).unwrap(), b"keep");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_file_write_entry_lands_level_en_line() {
        let _g = crate::server::tests::SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("write");
        file_log::set_dir_for_tests(Some(dir.clone()));
        file_log::reset_for_tests();
        let mk = |level: &str, module: &str, loc: &str, msg: &str| super::LogEntry {
            ts: String::new(),
            level: level.into(),
            module: module.into(),
            loc: loc.into(),
            msg: msg.into(),
        };
        let mut ok = mk("ok", "文件传输", "t.rs:1", "写入成功");
        ok.ts = "2026-12-31 10:00:00.000".into();
        let mut err = mk("err", "手机投屏", "video-host#1", "编码失败");
        err.ts = "2026-12-31 10:00:01.000".into();
        file_log::write_entry(&ok);
        file_log::write_entry(&err);
        let text = std::fs::read_to_string(dir.join("ccflash.log")).unwrap();
        assert_eq!(
            text,
            "2026-12-31 10:00:00.000 [SUCCESS] [文件传输] t.rs:1 - 写入成功\n\
             2026-12-31 10:00:01.000 [ERROR] [手机投屏] video-host#1 - 编码失败\n"
        );
        file_log::reset_for_tests();
        // 还原: 后续日志不再落测试目录
        file_log::set_dir_for_tests(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn module_of_maps_known_sources() {
        use super::module_of;
        assert_eq!(module_of("transfer.rs"), "文件传输");
        assert_eq!(module_of("discovery.rs"), "设备发现");
        assert_eq!(module_of("pin.rs"), "访问安全");
        assert_eq!(module_of("esp32_hid.rs"), "手机操控");
        assert_eq!(module_of("webrtc_video.rs"), "手机投屏");
        assert_eq!(module_of("worker.rs"), "屏幕共享");
        assert_eq!(module_of("voice.rs"), "语音转写");
        assert_eq!(module_of("unknown_file.rs"), "服务");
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
        q.err.clear();
        q.routine.clear();
        q.dropped
    };
    push_log(format!("日志已清空（此前环满丢弃 {dropped} 条普通日志）"));
}
