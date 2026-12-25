//! iPhone 零安装操控（ESP32 硬件桥：蓝牙 HID 键鼠，v5 回退决策选型）。
//!
//! 架构：CC Flash 经 USB 串口把输入指令发给 ESP32 开发板，ESP32 以标准蓝牙 HID
//! 键鼠身份广播（appearance 可声明——这是 v5 P0 实证的纯软件路线短板），iPhone
//! 配对一次即系统级接收。交互模型沿用指针直通（HID 为相对位移设备）。
//!
//! 通道：USB 串口 115200 8N1，行协议（与 firmware/esp32-hid/esp32_hid.ino 对齐）：
//!   发送 p 握手 / m dx dy b wheel 鼠标 / k usage down mods 键盘 / r 全释放
//!   接收 p 应答（紧跟一行当前状态）/ s connected|disconnected（BLE 连接状态 → 能力位）。
//!   固件在状态跳变时立即上报，并每秒心跳重发同一状态行；读线程按能力位去重，只有变化才往下推。
//!   固件未连接时会自动重新拉起广播（库的 onDisconnect 不开广播，Bluedroid 断开不自动恢复）。
//!
//! 生命周期（监督式）：会话一开始就建好输入通道，监督线程按 DISCOVER_INTERVAL 轮询串口——
//!   板子已在场立即附加；后插进来插上即接管；拔线/断流后读线程收尾、监督线程自动重连。
//!   整个会话只有一条 InputHandle：dispatch 在断线期间丢弃事件并返回 Ok（返回 Err 会让输入
//!   线程退出并永久置 failed，之后再插上也无法恢复）。能力位同时写 RuntimeStatus（前端显示）
//!   和 handle 内部（manager::input 门禁 / snapshot 读的是它，不是 RuntimeStatus）。
//!
//! 失败模型：监督线程启动失败 → 会话回退仅观看；单次开链失败 → 降级提示后下一轮重试。

use super::input::{
    CapabilitiesPublisher, ControlCapabilities, InputEvent, InputHandle,
};
use serialport::SerialPort;
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const BAUD_RATE: u32 = 115_200;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);
const SCAN_TIMEOUT_PER_PORT: Duration = Duration::from_millis(800);
/// 板子未接入时监督线程轮询串口的周期
const DISCOVER_INTERVAL: Duration = Duration::from_secs(2);
/// 握手失败端口的冷却期：开串口会拉 DTR，可能复位别家开发板，不能每轮都去敲无关设备；
/// 设备一旦从系统消失即解除冷却（同名重插必须重探）
const FAILED_PORT_COOLDOWN: Duration = Duration::from_secs(5);
/// 读线程单次阻塞上限：到点即检查收尾标志。serialport 超时是 Err(TimedOut)，Ok(0) 是真 EOF，可区分
const READ_TIMEOUT: Duration = Duration::from_millis(300);
/// 监督线程守候「链路死亡 / 会话结束」的轮询上限
const SUPERVISE_POLL: Duration = Duration::from_millis(500);
/// 等输入线程完成初始化：它初始化后会写一次 handle 能力位，必须先于监督线程的任何发布
const WORKER_READY_TIMEOUT: Duration = Duration::from_secs(3);

const CONNECTING_TEXT: &str = "正在连接 ESP32 蓝牙键鼠…";
const WAITING_TEXT: &str =
    "等待插入 ESP32 开发板：插上即自动接管（iPhone 需在 设置→蓝牙 配对「CC Flash 指针」）";
const LINK_LOST_TEXT: &str = "ESP32 已断开：重新插入后自动接管";

fn pairing_text() -> String {
    "iPhone 无线操控（ESP32 蓝牙键鼠）尚未连接：请确认 ESP32 板已通电插在 Mac 上，且 iPhone 已在 设置→蓝牙 配对「CC Flash 指针」".into()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ── HID 映射（自 v5 iphone_hid.rs 迁移，逻辑不变） ──

/// Android KeyEvent code → HID usage code（键盘子集；未命中返回 None 并安全忽略）。
/// 前端 `keyCodes`（PhoneMirror.vue）产出 Android keycode 语义，与 scrcpy 注入同源。
fn hid_usage(android_code: u32) -> Option<u8> {
    match android_code {
        // a-z
        29..=54 => Some(0x04 + (android_code - 29) as u8),
        // 0-9
        7..=16 => Some(0x1E + (android_code - 7) as u8),
        66 => Some(0x28),  // Enter
        111 => Some(0x29), // Escape
        67 => Some(0x2A),  // Backspace
        61 => Some(0x2B),  // Tab
        62 => Some(0x2C),  // Space
        19 => Some(0x52),  // DPAD Up
        20 => Some(0x51),  // DPAD Down
        21 => Some(0x50),  // DPAD Left
        22 => Some(0x4F),  // DPAD Right
        112 => Some(0x4C), // Forward Delete
        _ => None,
    }
}

/// 前端 meta 位（4096=Ctrl/Meta 组合，1=Shift）→ HID modifier 键值掩码。
/// Ctrl/Meta 组合同时按 Ctrl(0xE0) 与 Cmd(0xE3)：iOS 外接键盘语义为 Cmd，双置最稳。
fn hid_modifier_keys(meta: u32) -> &'static [u8] {
    match meta {
        m if m & 4096 != 0 => &[0xE0, 0xE3],
        m if m & 1 != 0 => &[0xE1],
        _ => &[],
    }
}

/// ASCII → (HID usage, needs_shift)。非 ASCII 返回 None（中文等经 iPhone 输入法）。
fn ascii_to_usage(ch: char) -> Option<(u8, bool)> {
    let c = ch as u32;
    match ch {
        'a'..='z' => Some((0x04 + (c - 'a' as u32) as u8, false)),
        'A'..='Z' => Some((0x04 + (c - 'A' as u32) as u8, true)),
        '0'..='9' => Some((0x1E + (c - '0' as u32) as u8, false)),
        ' ' => Some((0x2C, false)),
        '\n' | '\r' => Some((0x28, false)),
        '\t' => Some((0x2B, false)),
        '!' => Some((0x1E, true)),
        '@' => Some((0x1F, true)),
        '#' => Some((0x20, true)),
        '$' => Some((0x21, true)),
        '%' => Some((0x22, true)),
        '^' => Some((0x23, true)),
        '&' => Some((0x24, true)),
        '*' => Some((0x25, true)),
        '(' => Some((0x26, true)),
        ')' => Some((0x27, true)),
        '-' => Some((0x2D, false)),
        '_' => Some((0x2D, true)),
        '=' => Some((0x2E, false)),
        '+' => Some((0x2E, true)),
        '[' => Some((0x2F, false)),
        '{' => Some((0x2F, true)),
        ']' => Some((0x30, false)),
        '}' => Some((0x30, true)),
        '\\' => Some((0x31, false)),
        '|' => Some((0x31, true)),
        ';' => Some((0x33, false)),
        ':' => Some((0x33, true)),
        '\'' => Some((0x34, false)),
        '"' => Some((0x34, true)),
        '`' => Some((0x35, false)),
        '~' => Some((0x35, true)),
        ',' => Some((0x36, false)),
        '<' => Some((0x36, true)),
        '.' => Some((0x37, false)),
        '>' => Some((0x37, true)),
        '/' => Some((0x38, false)),
        '?' => Some((0x38, true)),
        _ => None,
    }
}

/// 单行串口事件 → 能力位（读线程直推）。
/// text=true(2026-12-21 放开): send_text 已改为跳过非 ASCII 而非 Err(旧行为一次中文
/// 就会以"链路死亡"收场, 因此当年只能把能力位关掉), ASCII 文本注入可用, 物理键盘照常。
/// 中文仍无法经 HID 键盘直输, send_text 会跳过并留日志。
fn state_capabilities(line: &str) -> Option<ControlCapabilities> {
    match line.trim() {
        "s connected" => Some(ControlCapabilities::pointer_relative(true, true)),
        "s disconnected" => Some(ControlCapabilities::unavailable(pairing_text())),
        _ => None,
    }
}

/// 边沿触发的能力位发布：固件 1s 心跳、监督线程重试都会产生重复状态，
/// 只有变化才推到下层（下层每次都会向前端 emit 一个状态事件）。
struct EdgeNotifier {
    last: Mutex<Option<ControlCapabilities>>,
    inner: Box<dyn Fn(ControlCapabilities) + Send + Sync>,
}

impl EdgeNotifier {
    fn new(inner: impl Fn(ControlCapabilities) + Send + Sync + 'static) -> Self {
        Self {
            last: Mutex::new(None),
            inner: Box::new(inner),
        }
    }

    fn notify(&self, capabilities: ControlCapabilities) {
        let mut last = lock(&self.last);
        if last.as_ref() == Some(&capabilities) {
            return;
        }
        *last = Some(capabilities.clone());
        drop(last);
        (self.inner)(capabilities);
    }
}

/// 会话结束守卫：随 dispatch 闭包存活于输入线程；闭包 drop（输入线程退出）即发信号（容量 1，不阻塞）。
struct HaltGuard(Option<SyncSender<()>>);

impl Drop for HaltGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
    }
}

pub(crate) struct Esp32HidControl {
    port_path: PathBuf,
}

/// 一条已建立链路的写端：放在共享槽里供 dispatch 使用；读线程独立持有 dup 出来的读端。
/// `dead` 是本条链路专属的死亡信号发送端（每条链路一个通道，旧链路的迟到信号不会误杀新链路）。
struct LinkWriter {
    port: Box<dyn SerialPort>,
    dead: SyncSender<()>,
}

/// 位移常数(总灵敏度): 1 手机逻辑点 ≈ 多少 HID 位移计数。增量直通模式下
/// 该值 = 跟手灵敏度(2026-12-21 用户调参: 1.0 慢 → 1.6 快 → 1.3 仍慢 → 定 1.5);
/// 再调只动这一个数: 偏慢加大, 偏快减小。
const CURSOR_COUNTS_PER_POINT: f64 = 1.5;
/// 单报文位移上限(细步): 大步长落在 iOS 指针加速度放大区, 位移被非线性缩放;
/// 16 counts + 2ms 间隔为吞吐与线性的折中(2026-12-21 灵敏度用户反馈"太低"后上调)。
const CURSOR_MAX_STEP_COUNTS: i32 = 16;
/// 单次增量的块数上限(wall-clock 封顶: 200×16 ≈ 3200 counts, 约 0.4s)。
const CURSOR_MAX_CHUNKS: usize = 200;
/// 分块报文间隔: 对齐 BLE 连接间隔, 灌太快会被协议栈丢包。
const CURSOR_CHUNK_DELAY: std::time::Duration = std::time::Duration::from_millis(2);

/// 位移增量规划(纯函数, 单测断言守恒): 总增量 counts → 分块序列, 各块之和恒等于总增量。
fn plan_delta_counts(dx: f64, dy: f64) -> Vec<(i32, i32)> {
    let tx = (dx * CURSOR_COUNTS_PER_POINT).round() as i32;
    let ty = (dy * CURSOR_COUNTS_PER_POINT).round() as i32;
    if tx == 0 && ty == 0 {
        return Vec::new();
    }
    let steps =
        ((tx.abs().max(ty.abs()) as f64 / CURSOR_MAX_STEP_COUNTS as f64).ceil() as usize)
            .clamp(1, CURSOR_MAX_CHUNKS);
    (1..=steps)
        .map(|i| {
            let px = (tx as f64 * i as f64 / steps as f64).round() as i32;
            let py = (ty as f64 * i as f64 / steps as f64).round() as i32;
            let qx = (tx as f64 * (i - 1) as f64 / steps as f64).round() as i32;
            let qy = (ty as f64 * (i - 1) as f64 / steps as f64).round() as i32;
            (px - qx, py - qy)
        })
        .collect()
}

/// 指针位移增量下发: 分块发送, 报文间隔防 BLE 丢包。无模型无偏差——圆点即光标。
fn send_pointer_delta(port: &mut Box<dyn SerialPort>, dx: f64, dy: f64) -> Result<(), String> {
    let chunks = plan_delta_counts(dx, dy);
    let mut send_line = |line: String| {
        writeln!(port, "{line}")
            .and_then(|_| port.flush())
            .map_err(|error| format!("发送 ESP32 操控指令失败：{error}"))
    };
    for (ddx, ddy) in chunks {
        send_line(format!("m {ddx} {ddy} 0 0"))?;
        thread::sleep(CURSOR_CHUNK_DELAY);
    }
    Ok(())
}

type LinkSlot = Arc<Mutex<Option<LinkWriter>>>;

struct Link {
    reader: JoinHandle<()>,
    stop: Arc<AtomicBool>,
    dead: Receiver<()>,
}

impl Esp32HidControl {
    /// 一次扫描（会话开始时决定装配优先级用；无冷却）。
    pub(crate) fn discover() -> Option<Self> {
        Self::discover_cooldown(&mut HashMap::new())
    }

    /// 扫描候选串口并做 ESP32 握手；握手失败的端口在冷却期内跳过，设备消失即解除。
    fn discover_cooldown(cooldown: &mut HashMap<PathBuf, Instant>) -> Option<Self> {
        let now = Instant::now();
        let candidates = Self::candidate_ports();
        cooldown.retain(|path, _| candidates.contains(path));
        for path in candidates {
            if cooldown.get(&path).is_some_and(|until| now < *until) {
                continue;
            }
            if Self::handshake(&path) {
                cooldown.remove(&path);
                return Some(Self { port_path: path });
            }
            cooldown.insert(path, now + FAILED_PORT_COOLDOWN);
        }
        None
    }

    fn candidate_ports() -> Vec<PathBuf> {
        serialport::available_ports()
            .ok()
            .map(|ports| {
                ports
                    .into_iter()
                    .map(|port| port.port_name)
                    .filter(|name| {
                        name.contains("usbserial")
                            || name.contains("usbmodem")
                            || name.contains("wchusbserial")
                    })
                    .map(PathBuf::from)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn open(path: &Path) -> Result<Box<dyn SerialPort>, String> {
        serialport::new(path.to_string_lossy(), BAUD_RATE)
            .timeout(HANDSHAKE_TIMEOUT)
            .open()
            .map_err(|error| format!("打开 ESP32 串口失败：{error}"))
    }

    /// 握手：发 p，期待 "p" 应答（超时/无应答 = 非 ESP32 设备）。
    fn handshake(path: &Path) -> bool {
        let Ok(mut port) = Self::open(path) else {
            return false;
        };
        let _ = port.write_all(b"p\n");
        let _ = port.flush();
        let deadline = Instant::now() + SCAN_TIMEOUT_PER_PORT;
        // try_clone 失败按"非 ESP32/串口不可用"处理，不能 panic：discover 跑在会话准备路径上
        let Ok(read_port) = port.try_clone() else {
            return false;
        };
        let mut reader = BufReader::new(read_port);
        loop {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            // set_timeout 失败按"串口不可用"处理：本函数跑在监督线程里, panic 会
            // 无声杀死监督线程, ESP32 永不接管且会话不报错(2026-12-24 深检 P2-7)
            if port
                .set_timeout(deadline.saturating_duration_since(now))
                .is_err()
            {
                return false;
            }
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => return false, // EOF
                Ok(_) if line.trim() == "p" => return true,
                Ok(_) => continue,
                Err(_) => return false,
            }
        }
    }

    /// 监督式附加：立刻返回 InputHandle（能力位 = 连接中 / 等待插入），发现、建链、守候、重连全在监督线程。
    /// `initial`：会话开始时已发现的控制器（省一次握手）；None 则从轮询开始。
    pub(crate) fn spawn_supervised(
        serial: String,
        initial: Option<Self>,
        notify: impl Fn(ControlCapabilities) + Send + Sync + 'static,
    ) -> Result<InputHandle, String> {
        let slot: LinkSlot = Arc::new(Mutex::new(None));
        // 能力位双写目标。handle 的发布器要等 handle 建好才拿得到，故延迟绑定：
        // 输入线程自己写初始能力位不经过这里，监督线程的首次发布则被 ready 屏障挡在它之后
        let publisher: Arc<OnceLock<CapabilitiesPublisher>> = Arc::new(OnceLock::new());
        let publisher_for_notify = Arc::clone(&publisher);
        let notifier = Arc::new(EdgeNotifier::new(move |capabilities| {
            if let Some(publisher) = publisher_for_notify.get() {
                publisher.publish(capabilities.clone());
            }
            notify(capabilities);
        }));
        let (halt_tx, halt_rx) = sync_channel::<()>(1);
        let (ready_tx, ready_rx) = sync_channel::<()>(1);
        let worker_notify = {
            let notifier = Arc::clone(&notifier);
            move |capabilities| {
                let _ = ready_tx.try_send(());
                notifier.notify(capabilities);
            }
        };
        let initial_control = ControlCapabilities::unavailable(if initial.is_some() {
            CONNECTING_TEXT
        } else {
            WAITING_TEXT
        });
        let dispatch_slot = Arc::clone(&slot);
        let dispatch_notifier = Arc::clone(&notifier);
        let thread_name = format!(
            "iphone-esp32-{}",
            serial.chars().take(12).collect::<String>()
        );
        let worker_control = initial_control.clone();
        let handle = InputHandle::spawn_deferred(
            thread_name,
            initial_control,
            move || {
                // 守卫随 dispatch 闭包存活：闭包 drop（会话结束）= 通知监督线程收尾
                let halt = HaltGuard(Some(halt_tx));
                let dispatch = move |event: InputEvent| {
                    let _ = &halt;
                    dispatch_supervised(&dispatch_slot, &dispatch_notifier, event)
                };
                Ok((
                    worker_control,
                    Box::new(dispatch) as Box<dyn FnMut(InputEvent) -> Result<(), String> + Send>,
                ))
            },
            worker_notify,
        )?;
        let _ = publisher.set(handle.capabilities_publisher());

        let supervisor_slot = Arc::clone(&slot);
        thread::Builder::new()
            .name("esp32-hid-supervisor".into())
            .spawn(move || supervise(supervisor_slot, notifier, initial, ready_rx, halt_rx))
            .map_err(|error| format!("启动 ESP32 监督线程失败：{error}"))?;
        Ok(handle)
    }
}

/// 输入线程的 dispatch：永不返回 Err（Err = 输入线程退出 + 永久 failed，之后插上板子也救不回来）。
fn dispatch_supervised(
    slot: &LinkSlot,
    notifier: &EdgeNotifier,
    event: InputEvent,
) -> Result<(), String> {
    let mut guard = lock(slot);
    let Some(link) = guard.as_mut() else {
        // 未接入 / 重连中：丢弃。此时能力位为 unavailable，前端本不会发事件；Reset 也无可释放
        return Ok(());
    };
    match dispatch_event(&mut link.port, event) {
        Ok(()) => Ok(()),
        Err(error) => {
            // 写失败 = 链路已死：收走写端（关 fd）、降级提示、唤醒监督线程重连。
            // 先释放槽锁再通知：notify 内部会拿 RuntimeStatus 锁，避免锁序交叉
            crate::logs::push_log_warn(format!("ESP32 操控链路中断：{error}，等待重新接入"));
            let dead = link.dead.clone();
            *guard = None;
            drop(guard);
            notifier.notify(ControlCapabilities::unavailable(LINK_LOST_TEXT));
            let _ = dead.try_send(());
            Ok(())
        }
    }
}

/// 开链：打开串口、握手 p（固件紧跟回当前状态）、把写端放进槽位、起读线程。
fn open_link(
    controller: Esp32HidControl,
    slot: &LinkSlot,
    notifier: &Arc<EdgeNotifier>,
) -> Result<Link, String> {
    let mut port = Esp32HidControl::open(&controller.port_path)?;
    let (dead_tx, dead_rx) = sync_channel(1);
    port.write_all(b"p\n")
        .and_then(|_| port.flush())
        .map_err(|error| format!("ESP32 握手发送失败：{error}"))?;
    let mut read_port = port
        .try_clone()
        .map_err(|error| format!("ESP32 串口读取克隆失败：{error}"))?;
    read_port
        .set_timeout(READ_TIMEOUT)
        .map_err(|error| format!("设置 ESP32 串口读超时失败：{error}"))?;
    // 先放写端再起读线程：读线程退出时会清空槽位，顺序反了会把死端口留在槽里
    *lock(slot) = Some(LinkWriter {
        port,
        dead: dead_tx.clone(),
    });
    let stop = Arc::new(AtomicBool::new(false));
    let reader = spawn_reader(
        read_port,
        Arc::clone(slot),
        Arc::clone(notifier),
        Arc::clone(&stop),
        dead_tx,
    )?;
    Ok(Link {
        reader,
        stop,
        dead: dead_rx,
    })
}

/// 读线程：解析状态行；EOF/设备错误 = 链路死亡 → 清空槽位、提示、唤醒监督线程。
/// 被监督线程要求收尾（stop）时静默退出，不报断开。
fn spawn_reader(
    read_port: Box<dyn SerialPort>,
    slot: LinkSlot,
    notifier: Arc<EdgeNotifier>,
    stop: Arc<AtomicBool>,
    dead: SyncSender<()>,
) -> Result<JoinHandle<()>, String> {
    thread::Builder::new()
        .name("esp32-hid-reader".into())
        .spawn(move || {
            let mut reader = BufReader::new(read_port);
            // 同一个 String 跨次复用：read_line 超时中断时半行留在里面，下次继续拼接
            let mut line = String::new();
            loop {
                match reader.read_line(&mut line) {
                    Ok(0) => break, // EOF：设备拔出
                    Ok(_) => {
                        let trimmed = line.trim().to_owned();
                        line.clear();
                        if let Some(capabilities) = state_capabilities(&trimmed) {
                            notifier.notify(capabilities);
                        }
                    }
                    Err(ref error) if error.kind() == io::ErrorKind::TimedOut => {
                        if stop.load(Ordering::Acquire) {
                            return;
                        }
                    }
                    Err(_) => break, // 设备消失 / 不可恢复错误
                }
            }
            // 与 dispatch 侧可能同时发现死亡：EdgeNotifier 去重，前端只会收到一次
            *lock(&slot) = None;
            notifier.notify(ControlCapabilities::unavailable(LINK_LOST_TEXT));
            let _ = dead.try_send(());
        })
        .map_err(|error| format!("启动 ESP32 读取线程失败：{error}"))
}

fn teardown(link: Link, slot: &LinkSlot) {
    link.stop.store(true, Ordering::Release);
    *lock(slot) = None; // 关写端
    let _ = link.reader.join(); // 读线程 ≤ READ_TIMEOUT 内退出
}

/// 监督线程主循环：发现 → 开链 → 守候（链路死亡 | 会话结束）→ 收尾 → 重试。
fn supervise(
    slot: LinkSlot,
    notifier: Arc<EdgeNotifier>,
    mut next: Option<Esp32HidControl>,
    ready_rx: Receiver<()>,
    halt_rx: Receiver<()>,
) {
    let _ = ready_rx.recv_timeout(WORKER_READY_TIMEOUT);
    let mut cooldown = HashMap::new();
    loop {
        let controller = match next.take() {
            Some(controller) => Some(controller),
            None => Esp32HidControl::discover_cooldown(&mut cooldown),
        };
        let Some(controller) = controller else {
            if halt_rx.recv_timeout(DISCOVER_INTERVAL).is_ok() {
                return;
            }
            continue;
        };
        match open_link(controller, &slot, &notifier) {
            Ok(link) => {
                let mut halted = false;
                loop {
                    match link.dead.recv_timeout(SUPERVISE_POLL) {
                        Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                        Err(RecvTimeoutError::Timeout) => {
                            if halt_rx.try_recv().is_ok() {
                                halted = true;
                                break;
                            }
                        }
                    }
                }
                teardown(link, &slot);
                if halted {
                    return;
                }
            }
            Err(error) => {
                notifier.notify(ControlCapabilities::unavailable(format!(
                    "ESP32 无线操控不可用：{error}"
                )));
            }
        }
        // 重连/重试前等一个周期，避免设备刚拔时的瞬间空转；期间会话结束则直接退出
        if halt_rx.recv_timeout(DISCOVER_INTERVAL).is_ok() {
            return;
        }
    }
}

/// 单行指令写入(独立函数: dispatch 各臂与 move_cursor 顺序短借 port, 避免闭包长借冲突)
fn send_line(port: &mut Box<dyn SerialPort>, line: String) -> Result<(), String> {
    writeln!(port, "{line}")
        .and_then(|_| port.flush())
        .map_err(|error| format!("发送 ESP32 操控指令失败：{error}"))
}

fn dispatch_event(port: &mut Box<dyn SerialPort>, event: InputEvent) -> Result<(), String> {
    match event {
        // 指针位移增量直通: 圆点跟随 Mac 鼠标手部移动, 无模型无绝对目标 → 无偏差,
        // AssistiveTouch 圆点与光标天然合一(点击即圆点当前位置按下)
        InputEvent::PointerDelta { dx, dy } => send_pointer_delta(port, dx, dy),
        InputEvent::PointerButton { down } => {
            let state = if down { "1" } else { "0" };
            send_line(port, format!("m 0 0 {state} 0"))
        }
        // 绝对 Touch 坐标在相对指针模式下前端不会发送, 安全忽略(枚举穷尽要求)
        InputEvent::Touch { .. } => Ok(()),
        InputEvent::Scroll { vertical, .. } => {
            // 前端 vertical 单位 = 1/16 格(与 scrcpy 同契约)。初版 /16 → 每格 ±1 tick,
            // iOS 上幅度小到不可感知(用户实测"滚轮不生效"); 一格按 12 个滚轮计数下发。
            let ticks = (vertical / 16.0 * 12.0).round().clamp(-15.0, 15.0) as i64;
            crate::logs::push_log(format!("esp32 scroll vertical={vertical:.2} ticks={ticks}"));
            send_line(port, format!("m 0 0 0 {ticks}"))
        }
        InputEvent::Key { code, down, meta } => {
            if code == 4 || code == 187 {
                return Ok(()); // Android BACK/APP_SWITCH：iOS 无对应键，安全忽略（对齐 Arcflow 过滤）
            }
            let Some(usage) = hid_usage(code) else {
                return Ok(()); // 未知键安全忽略，不中断会话
            };
            if down {
                send_line(port, format!("k {usage} 1 0"))?;
                for key in hid_modifier_keys(meta) {
                    send_line(port, format!("k {key} 1 0"))?;
                }
            } else {
                send_line(port, format!("k {usage} 0 0"))?;
                for key in hid_modifier_keys(meta) {
                    send_line(port, format!("k {key} 0 0"))?;
                }
            }
            Ok(())
        }
        InputEvent::Text { text } => send_text(
            &mut |line| send_line(port, line),
            &text,
        ),
        InputEvent::Reset => send_line(port, "r".into()),
    }
}

fn send_text(
    send_line: &mut impl FnMut(String) -> Result<(), String>,
    text: &str,
) -> Result<(), String> {
    // 非 ASCII(HID 键盘无法直输中文)跳过而不是 Err——旧实现 Err 会沿 dispatch_supervised
    // 被判成链路死亡, 整条操控通道被一次中文输入杀掉(2026-12-21 修正)。
    let mut skipped = 0usize;
    for ch in text.chars() {
        let Some((usage, shift)) = ascii_to_usage(ch) else {
            skipped += 1;
            continue;
        };
        let shift_usage = if shift { 0xE1 } else { 0 };
        send_line(format!("k {shift_usage} 1 0"))?;
        send_line(format!("k {usage} 1 0"))?;
        send_line(format!("k {usage} 0 0"))?;
        send_line(format!("k {shift_usage} 0 0"))?;
    }
    if skipped > 0 {
        crate::logs::push_log(format!(
            "esp32 text 跳过 {skipped} 个非 ASCII 字符(HID 键盘无法直输, 请用 iPhone 侧输入法)"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::phone_mirror::input::TouchPhase;
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn usage_map_covers_core_keys() {
        assert_eq!(hid_usage(29), Some(0x04)); // a
        assert_eq!(hid_usage(54), Some(0x1D)); // z
        assert_eq!(hid_usage(7), Some(0x1E)); // 0
        assert_eq!(hid_usage(66), Some(0x28)); // Enter
        assert_eq!(hid_usage(62), Some(0x2C)); // Space
        assert_eq!(hid_usage(19), Some(0x52)); // Up
        assert_eq!(hid_usage(4), None); // Android BACK：iOS 无对应
        assert_eq!(hid_usage(999), None);
    }

    #[test]
    fn modifier_keys_match_frontend_meta() {
        assert_eq!(hid_modifier_keys(4096), &[0xE0, 0xE3]); // Ctrl+Cmd 双置
        assert_eq!(hid_modifier_keys(1), &[0xE1]);
        assert!(hid_modifier_keys(0).is_empty());
    }

    #[test]
    fn ascii_map_matches_hid_table() {
        assert_eq!(ascii_to_usage('a'), Some((0x04, false)));
        assert_eq!(ascii_to_usage('A'), Some((0x04, true)));
        assert_eq!(ascii_to_usage('1'), Some((0x1F, false)));
        assert_eq!(ascii_to_usage('!'), Some((0x1E, true)));
        assert_eq!(ascii_to_usage('\n'), Some((0x28, false)));
        assert_eq!(ascii_to_usage('中'), None);
    }

    #[test]
    fn state_line_parsing_matches_firmware_protocol() {
        let connected = state_capabilities("s connected\r\n").expect("connected 行应产出能力位");
        assert!(connected.available && connected.pointer && connected.keyboard);
        // text=true(2026-12-21): send_text 已改为跳过非 ASCII 而非 Err, 文本注入框放开,
        // ASCII 可直输; 中文由 send_text 跳过并留日志, 不再杀链路
        assert!(connected.text);
        let disconnected =
            state_capabilities("  s disconnected  ").expect("disconnected 行应产出能力位");
        assert!(!disconnected.available && !disconnected.pointer);
        assert!(disconnected
            .detail
            .as_deref()
            .unwrap_or_default()
            .contains("CC Flash 指针"));
        // 握手应答 / 启动横幅 / tty 环形队列截断的残行等非状态行必须被忽略
        assert!(state_capabilities("p").is_none());
        assert!(state_capabilities("s boot").is_none());
        assert!(state_capabilities("nnected").is_none());
        assert!(state_capabilities("").is_none());
    }

    #[test]
    fn edge_notifier_publishes_only_on_change() {
        let (tx, rx) = mpsc::channel();
        let notifier = EdgeNotifier::new(move |capabilities| {
            let _ = tx.send(capabilities);
        });
        let connected = ControlCapabilities::pointer(true, false);
        notifier.notify(connected.clone());
        notifier.notify(connected.clone()); // 心跳重发：吞掉
        notifier.notify(ControlCapabilities::unavailable(LINK_LOST_TEXT));
        notifier.notify(ControlCapabilities::unavailable(LINK_LOST_TEXT)); // dispatch 与读线程同时发现：吞掉
        notifier.notify(connected); // 重连：同一文案再次出现必须放行
        let seen: Vec<_> = rx.try_iter().collect();
        assert_eq!(seen.len(), 3);
        assert!(seen[0].available);
        assert!(!seen[1].available);
        assert!(seen[2].available);
    }

    #[test]
    fn delta_plan_lands_exactly_and_chunks() {
        // 半屏增量(点): 必分块, 各块之和 = 总位移计数(含灵敏度增益), 单块不超步长上限(+1 舍入裕量)
        let tx = (441.0f64 * CURSOR_COUNTS_PER_POINT).round() as i32;
        let ty = (960.0f64 * CURSOR_COUNTS_PER_POINT).round() as i32;
        let plan = plan_delta_counts(441.0, 960.0);
        assert!(plan.len() > 1);
        let (sx, sy) = plan.iter().fold((0i32, 0i32), |(a, b), (dx, dy)| (a + dx, b + dy));
        assert_eq!((sx, sy), (tx, ty));
        for (dx, dy) in &plan {
            assert!(
                dx.abs() <= CURSOR_MAX_STEP_COUNTS + 1 && dy.abs() <= CURSOR_MAX_STEP_COUNTS + 1,
                "chunk ({dx},{dy}) 超步长"
            );
        }
        // 微小增量: 单块直达
        assert_eq!(plan_delta_counts(0.5, 0.0).len(), 1);
        // 零增量: 空计划(不发任何报文)
        assert!(plan_delta_counts(0.0, 0.0).is_empty());
        // 整屏极限: 块数不超上限
        assert!(
            plan_delta_counts(882.0, 1920.0).len() <= CURSOR_MAX_CHUNKS
        );
    }

    #[test]
    fn supervised_dispatch_drops_events_while_link_is_down() {
        // 槽位为空 = 未接入 / 重连中：必须 Ok（Err 会杀掉输入线程，之后再插上也无法恢复）
        let slot: LinkSlot = Arc::new(Mutex::new(None));
        let (tx, _rx) = mpsc::channel();
        let notifier = EdgeNotifier::new(move |capabilities| {
            let _ = tx.send(capabilities);
        });
        assert!(dispatch_supervised(&slot, &notifier, InputEvent::Reset).is_ok());
        assert!(dispatch_supervised(
            &slot,
            &notifier,
            InputEvent::Touch {
                phase: TouchPhase::Down,
                x: 0.5,
                y: 0.5,
                width: 100,
                height: 200,
            }
        )
        .is_ok());
    }

    #[test]
    fn halt_guard_signals_exactly_once_on_drop() {
        let (tx, rx) = sync_channel(1);
        let guard = HaltGuard(Some(tx));
        drop(guard);
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_ok());
        assert!(rx.try_recv().is_err());
    }

    /// 实机测试（需要 ESP32 已刷最新固件并接在 Mac 上；中途拔插一次验证重连）：
    /// `cargo test --manifest-path src-tauri/Cargo.toml --lib live_supervised -- --ignored --nocapture`
    /// 以 initial=None 启动 → 监督线程自行发现并附加（"板子后插进来"路径）→ 记录能力位时间线 →
    /// drop handle 后验证线程全部退出、串口释放。
    #[test]
    #[ignore]
    fn live_supervised_attach_reconnect_and_release() {
        let timeline: Arc<Mutex<Vec<(Duration, ControlCapabilities)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let started = Instant::now();
        let record = Arc::clone(&timeline);
        let handle =
            Esp32HidControl::spawn_supervised("live-test".into(), None, move |capabilities| {
                let mut log = lock(&record);
                let at = started.elapsed();
                let detail = capabilities
                    .detail
                    .clone()
                    .unwrap_or_else(|| "<available>".into());
                eprintln!(
                    "[live] +{:6.2}s  available={}  {}",
                    at.as_secs_f64(),
                    capabilities.available,
                    detail
                );
                log.push((at, capabilities));
            })
            .expect("spawn supervised");
        eprintln!("[live] 初始能力位: {:?}", handle.capabilities().detail);
        eprintln!("[live] 监督线程已启动，观察 30s；期间请拔掉 ESP32 USB，等 5 秒再插回");
        for _ in 0..6 {
            thread::sleep(Duration::from_secs(5));
            let (at, available) = lock(&timeline)
                .last()
                .map(|(at, caps)| (*at, caps.available))
                .unwrap_or((Duration::ZERO, false));
            eprintln!(
                "[live] ... +{:5.1}s 当前 available={available}",
                at.as_secs_f64()
            );
        }
        let log = lock(&timeline).clone();
        let first_available = log
            .iter()
            .find(|(_, caps)| caps.available)
            .map(|(at, _)| *at)
            .expect("监督线程必须在观察期内完成一次发现+附加");
        assert!(
            first_available < DISCOVER_INTERVAL + SCAN_TIMEOUT_PER_PORT + Duration::from_secs(3),
            "首次附加耗时 {first_available:?}，超出预算"
        );
        let transitions: Vec<String> = log
            .iter()
            .map(|(at, caps)| {
                format!(
                    "+{:.2}s {}",
                    at.as_secs_f64(),
                    caps.detail.clone().unwrap_or_else(|| "<available>".into())
                )
            })
            .collect();
        eprintln!(
            "[live] 能力位时间线（去重后 {} 次）：\n  {}",
            transitions.len(),
            transitions.join("\n  ")
        );

        // 会话结束：drop handle → 输入线程退出 → 守卫发 halt → 监督线程收尾、读线程退出 → 串口释放
        drop(handle);
        thread::sleep(Duration::from_millis(1500));
        // 只查端口列表不走握手：若还有线程占着串口，握手开口会失败、被误报成"板子不在线"
        let port = Esp32HidControl::candidate_ports()
            .into_iter()
            .next()
            .expect("板子应仍在线");
        match Esp32HidControl::open(&port) {
            Ok(_) => eprintln!("[live] 串口已释放（可重新打开）✓"),
            Err(error) => panic!("会话结束后串口仍被占用，线程未退出：{error}"),
        }
    }
}
