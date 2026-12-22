use super::events::{emit_status, update_and_emit, update_status, MirrorEventSink};
use super::input::ControlCapabilities;
use super::model::{MirrorDevice, MirrorInventory, Quality, RuntimeStatus};
use super::process::{decode_zstd, terminate_child};
use super::provider::{
    mark_waiting_keyframe, service_keyframe_request, CaptureGuard, CaptureRuntime, InputSlot,
    MirrorProvider, PreparedMirror, StopMode,
};
use crate::media::h264::contains_idr;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(feature = "mirror-airplay")]
const AIRPLAY_RECEIVER_ZST: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/airplay-receiver.zst"));
#[cfg(feature = "mirror-airplay")]
const AIRPLAY_VIDEO_BRIDGE_ZST: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/airplay-video-bridge.zst"));
#[cfg(feature = "mirror-airplay")]
static AIRPLAY_RECEIVER: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| {
    decode_zstd(AIRPLAY_RECEIVER_ZST).expect("AirPlay 接收器内嵌资源损坏")
});
#[cfg(feature = "mirror-airplay")]
static AIRPLAY_VIDEO_BRIDGE: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| {
    decode_zstd(AIRPLAY_VIDEO_BRIDGE_ZST).expect("AirPlay 视频桥内嵌资源损坏")
});

const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

pub(crate) struct AirPlayProvider {
    data_dir: PathBuf,
}

impl AirPlayProvider {
    // 接收组件仅有 Apple Silicon 二进制: 按 cfg 拆成两个实现,
    // 避免"x86_64 分支 return 后余下代码不可达"的死代码形态(2026-12-15 深检 A10)
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn new(_data_dir: &Path) -> Result<Self, String> {
        Err("当前 AirPlay 接收组件仅提供 Apple Silicon 版本".into())
    }

    #[cfg(not(target_arch = "x86_64"))]
    pub(crate) fn new(data_dir: &Path) -> Result<Self, String> {
        let major = macos_major_version()?;
        if major < 15 {
            return Err("iPhone 无线投屏需要 macOS 15 或更高版本".into());
        }
        Ok(Self {
            data_dir: data_dir.to_path_buf(),
        })
    }

    fn receiver_name() -> String {
        let computer = Command::new("scutil")
            .args(["--get", "ComputerName"])
            .stdin(Stdio::null())
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "这台 Mac".into());
        let computer = computer
            .chars()
            .filter(|character| !character.is_control())
            .take(80)
            .collect::<String>();
        format!("CC Flash - {computer}").chars().take(120).collect()
    }

    fn receiver_identity() -> String {
        let mut bytes = [0u8; 6];
        crate::server::fill_random(&mut bytes);
        bytes[0] = 0x02;
        format!(
            "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
        )
    }

    fn resources(&self) -> Result<(PathBuf, PathBuf), String> {
        // 组件按需：缺失时自动下载（进度经 capture events 透出的场景在 prepare 层；
        // 此处保持纯资源解析）

        let receiver_bytes = airplay_component_bytes(
            &self.data_dir,
            &super::component_store::AIRPLAY_RECEIVER,
            airplay_receiver_embedded(),
            "AirPlay 接收器",
        )
        .map_err(|error| error.to_string())?;
        let bridge_bytes = airplay_component_bytes(
            &self.data_dir,
            &super::component_store::AIRPLAY_VIDEO_BRIDGE,
            airplay_video_bridge_embedded(),
            "AirPlay 视频桥",
        )
        .map_err(|error| error.to_string())?;
        let dir = self.data_dir.join("phone-mirror").join("airplay");
        std::fs::create_dir_all(&dir)
            .map_err(|error| format!("创建 AirPlay 组件目录失败: {error}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        let receiver = write_resource(&dir, "arcflow-airplay-receiver", &receiver_bytes)?;
        let bridge = write_resource(&dir, "arcflow-video-bridge", &bridge_bytes)?;
        Ok((receiver, bridge))
    }
}

impl MirrorProvider for AirPlayProvider {
    fn platform(&self) -> &'static str {
        "airplay"
    }

    fn scan(&self) -> MirrorInventory {
        MirrorInventory {
            available: true,
            adb_path: None,
            adb_error: None,
            scrcpy_available: false,
            devices: Vec::new(),
            wireless_services: Vec::new(),
            providers: Vec::new(),
            scanning: false,
        }
    }

    fn pair(&self, _: &str, _: &str, _: Option<&str>) -> Result<Value, String> {
        Err("AirPlay 无线投屏不需要配对码".into())
    }

    fn connect(&self, _: &str) -> Result<MirrorDevice, String> {
        Err("请直接开启 iPhone 无线接收".into())
    }

    fn disconnect(&self, _: &str) -> Result<(), String> {
        Err("请关闭 AirPlay 无线接收".into())
    }

    fn prepare(
        &self,
        serial: &str,
        quality: Quality,
        capture: CaptureRuntime,
    ) -> Result<PreparedMirror, String> {
        if serial != "receiver" && serial != "airplay-receiver" {
            return Err("AirPlay 接收会话标识无效".into());
        }
        // 组件按需：缺失时自动下载（进度经 capture events 透出）
        let missing = super::component_store::missing_specs(
            &self.data_dir,
            &super::component_store::airplay_specs(),
        );
        if !missing.is_empty() {
            let events_for_download = Arc::clone(&capture.events);
            let status_for_download = Arc::clone(&capture.status);
            let session_for_download = capture.session_id.clone();
            let serial_for_download = serial.to_string();
            let stop_for_download = Arc::clone(&capture.stop);
            super::component_store::download_all(
                &self.data_dir,
                &missing,
                &|done, total| {
                    super::events::update_and_emit(
                        &events_for_download,
                        &session_for_download,
                        &serial_for_download,
                        &status_for_download,
                        |state| {
                            state.progress_text = Some(format!(
                                "正在下载 iPhone 无线投屏组件 {:.1}/{:.1} MiB",
                                done as f64 / 1048576.0,
                                total as f64 / 1048576.0,
                            ));
                        },
                    );
                },
                &|| stop_for_download.load(Ordering::Acquire),
            )
            .map_err(|error| format!("iPhone 无线投屏组件下载失败：{error}"))?;
        }
        let (receiver_path, bridge_path) = self.resources()?;
        let receiver_name = Self::receiver_name();
        let identity = Self::receiver_identity();
        let mut receiver = Command::new(receiver_path)
            .args([&receiver_name, &identity, "--persistent"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("启动 AirPlay 接收器失败: {error}"))?;
        let mut bridge = match Command::new(bridge_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(error) => {
                terminate_child(&mut receiver, StopMode::Immediate);
                return Err(format!("启动 AirPlay 视频桥失败: {error}"));
            }
        };
        let receiver_output = match receiver.stdout.take() {
            Some(output) => output,
            None => {
                terminate_child(&mut receiver, StopMode::Immediate);
                terminate_child(&mut bridge, StopMode::Immediate);
                return Err("AirPlay 接收器视频输出不可用".into());
            }
        };
        let receiver_stderr = receiver.stderr.take();
        let bridge_input = match bridge.stdin.take() {
            Some(input) => input,
            None => {
                terminate_child(&mut receiver, StopMode::Immediate);
                terminate_child(&mut bridge, StopMode::Immediate);
                return Err("AirPlay 视频桥输入不可用".into());
            }
        };
        let bridge_output = match bridge.stdout.take() {
            Some(output) => output,
            None => {
                terminate_child(&mut receiver, StopMode::Immediate);
                terminate_child(&mut bridge, StopMode::Immediate);
                return Err("AirPlay 视频桥输出不可用".into());
            }
        };
        let bridge_stderr = bridge.stderr.take();

        let guard = CaptureGuard::new(&capture, serial);
        let CaptureRuntime {
            writer,
            status,
            stop,
            events,
            session_id,
            control,
            input,
        } = capture;
        let (error_tx, error_rx) = mpsc::sync_channel(8);
        if let Some(stderr) = receiver_stderr {
            spawn_receiver_log_reader(
                stderr,
                Arc::clone(&status),
                Arc::clone(&events),
                session_id.clone(),
                serial.to_string(),
                error_tx.clone(),
            );
        }
        if let Some(stderr) = bridge_stderr {
            spawn_bridge_log_reader(stderr, error_tx);
        }

        let receiver_slot = Arc::new(Mutex::new(Some(receiver)));
        let bridge_slot = Arc::new(Mutex::new(Some(bridge)));
        let serial_for_thread = serial.to_string();
        let thread_name = format!(
            "airplay-mirror-{}",
            session_id.chars().take(8).collect::<String>()
        );
        let capture_thread = thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                guard.run(move || {
                    run_capture(
                        receiver_output,
                        bridge_input,
                        bridge_output,
                        CaptureRuntime {
                            writer,
                            status,
                            stop,
                            events,
                            session_id,
                            control,
                            input,
                        },
                        serial_for_thread,
                        error_rx,
                        quality,
                    );
                });
            })
            .map_err(|error| {
                if let Some(mut child) = receiver_slot.lock().ok().and_then(|mut slot| slot.take())
                {
                    terminate_child(&mut child, StopMode::Immediate);
                }
                if let Some(mut child) = bridge_slot.lock().ok().and_then(|mut slot| slot.take()) {
                    terminate_child(&mut child, StopMode::Immediate);
                }
                format!("启动 AirPlay 采集线程失败: {error}")
            })?;
        let input_slot: InputSlot = Arc::new(Mutex::new(None));
        Ok(PreparedMirror {
            device_name: receiver_name,
            child: Arc::clone(&receiver_slot),
            extra_children: vec![bridge_slot],
            capture_thread,
            stop_mode: StopMode::Immediate,
            input: input_slot,
            fallback_control: ControlCapabilities::unavailable(
                "AirPlay 无线投屏当前仅支持观看，不支持电脑操控",
            ),
            capture_stop: None,
        })
    }

    fn diagnostics(&self) -> Value {
        json!({
            "platform": "airplay",
            "receiver": "UxPlay 1.73.6",
            "transport": "airplay",
            "video": "H.264 + VideoToolbox"
        })
    }

    fn shutdown(&self) {}
}

fn macos_major_version() -> Result<u32, String> {
    let output = Command::new("sw_vers")
        .arg("-productVersion")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("读取 macOS 版本失败: {error}"))?;
    if !output.status.success() {
        return Err("读取 macOS 版本失败".into());
    }
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .split('.')
        .next()
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| "macOS 版本格式无效".into())
}

fn airplay_receiver_embedded() -> Option<&'static [u8]> {
    #[cfg(feature = "mirror-airplay")]
    {
        Some(AIRPLAY_RECEIVER.as_slice())
    }
    #[cfg(not(feature = "mirror-airplay"))]
    None
}

fn airplay_video_bridge_embedded() -> Option<&'static [u8]> {
    #[cfg(feature = "mirror-airplay")]
    {
        Some(AIRPLAY_VIDEO_BRIDGE.as_slice())
    }
    #[cfg(not(feature = "mirror-airplay"))]
    None
}

/// AirPlay 组件双源解析：内嵌（dist-full）优先，否则组件目录。
/// Missing → 上层触发自动下载（对齐鸿蒙链路）。
fn airplay_component_bytes(
    data_dir: &Path,
    spec: &super::component_store::ComponentSpec,
    embedded: Option<&'static [u8]>,
    label: &str,
) -> Result<Vec<u8>, AirplayComponentError> {
    if let Some(bytes) = embedded {
        // 内嵌字节已在 AIRPLAY_RECEIVER/AIRPLAY_VIDEO_BRIDGE LazyLock 中解压完成,
        // 直接使用; 旧实现再套一层 decode_zstd = 双重解压, 对 Mach-O 原文
        // 报 "Unknown frame descriptor"(2026-12-21 dist-full 实锤修复)。
        return Ok(bytes.to_vec());
    }
    let path = super::component_store::component_path(data_dir, spec);
    match std::fs::read(&path) {
        Ok(bytes) => decode_zstd(&bytes).map_err(|error| {
            AirplayComponentError::Decode(format!("{label} 组件解码失败: {error}"))
        }),
        Err(_) => Err(AirplayComponentError::Missing(
            format!("{label}需首次联网下载"),
            spec.size,
        )),
    }
}

#[derive(Debug)]
pub(crate) enum AirplayComponentError {
    Missing(String, u64),
    Decode(String),
}

impl std::fmt::Display for AirplayComponentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(text, size) => write!(f, "{text}（{}）", super::component_store::format_bytes(*size)),
            Self::Decode(message) => write!(f, "{message}"),
        }
    }
}

impl From<String> for AirplayComponentError {
    fn from(message: String) -> Self {
        Self::Decode(message)
    }
}

fn write_resource(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let path = dir.join(name);
    if std::fs::read(&path).unwrap_or_default() != bytes {
        let temp = dir.join(format!(".{name}-{}.tmp", std::process::id()));
        // tmp 已建后的失败路径必须清理残留(遍3缓办): fs::write 半途失败会留下半截 tmp
        if let Err(error) = std::fs::write(&temp, bytes) {
            let _ = std::fs::remove_file(&temp);
            return Err(format!("写入 AirPlay 组件 {name} 失败: {error}"));
        }
        std::fs::rename(&temp, &path).map_err(|error| {
            let _ = std::fs::remove_file(&temp);
            format!("发布 AirPlay 组件 {name} 失败: {error}")
        })?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("设置 AirPlay 组件权限失败: {error}"))?;
    }
    Ok(path)
}

fn spawn_receiver_log_reader(
    mut stderr: impl Read + Send + 'static,
    status: Arc<Mutex<RuntimeStatus>>,
    events: Arc<dyn MirrorEventSink>,
    session_id: String,
    serial: String,
    errors: SyncSender<String>,
) {
    thread::spawn(move || {
        let mut reader = BufReader::new(&mut stderr);
        let mut line = String::new();
        while reader.read_line(&mut line).is_ok_and(|count| count > 0) {
            let trimmed = line.trim();
            if let Some(pin) = trimmed.strip_prefix("ARCFLOW_AIRPLAY_PIN:") {
                let pin = pin.trim();
                if pin.len() == 4 && pin.bytes().all(|byte| byte.is_ascii_digit()) {
                    update_and_emit(&events, &session_id, &serial, &status, |state| {
                        state.airplay_pin = Some(pin.to_string());
                    });
                }
            } else if trimmed.contains("Address already in use")
                || trimmed.contains("failed to register")
            {
                let _ = errors.send("AirPlay 接收端口被占用或 Bonjour 注册失败".into());
            }
            line.clear();
        }
    });
}

fn spawn_bridge_log_reader(mut stderr: impl Read + Send + 'static, errors: SyncSender<String>) {
    thread::spawn(move || {
        let mut reader = BufReader::new(&mut stderr);
        let mut line = String::new();
        while reader.read_line(&mut line).is_ok_and(|count| count > 0) {
            let trimmed = line.trim();
            if let Some(message) = trimmed.strip_prefix("AirPlay video bridge:") {
                let _ = errors.send(message.trim().chars().take(1024).collect());
            }
            line.clear();
        }
    });
}

fn run_capture(
    mut receiver_output: impl Read + Send + 'static,
    mut bridge_input: impl Write + Send + 'static,
    mut bridge_output: impl Read,
    capture: CaptureRuntime,
    serial: String,
    errors: Receiver<String>,
    quality: Quality,
) {
    let CaptureRuntime {
        writer,
        status,
        stop,
        events,
        session_id,
        control,
        input: _input_slot,
    } = capture;
    update_and_emit(&events, &session_id, &serial, &status, |state| {
        state.state = "capturing".into();
    });
    let quality_code = match quality {
        Quality::Sharp => 1u64,
        Quality::Balanced => 0u64,
        Quality::Speed => 2u64,
    };
    if bridge_input
        .write_all(&0u32.to_be_bytes())
        .and_then(|_| bridge_input.write_all(&quality_code.to_be_bytes()))
        .and_then(|_| bridge_input.flush())
        .is_err()
    {
        update_and_emit(&events, &session_id, &serial, &status, |state| {
            state.state = "failed".into();
            state.error = Some("AirPlay 视频桥初始化失败".into());
        });
        return;
    }
    let _forwarder = thread::spawn(move || {
        let _ = std::io::copy(&mut receiver_output, &mut bridge_input);
        let _ = bridge_input.flush();
    });

    let mut previous = None::<u64>;
    let mut waiting_keyframe = true;
    let mut last_emit = Instant::now();
    let result = (|| -> Result<(), String> {
        while !stop.load(Ordering::Acquire) {
            if service_keyframe_request(&control, &events, &session_id, &serial, &status) {
                waiting_keyframe = true;
            }
            let mut length = [0u8; 4];
            bridge_output
                .read_exact(&mut length)
                .map_err(|error| format!("读取 AirPlay 视频长度失败: {error}"))?;
            let length = u32::from_be_bytes(length);
            if length == 0 || length as usize > MAX_FRAME_BYTES {
                return Err("AirPlay 视频帧长度无效".into());
            }
            let mut timestamp = [0u8; 8];
            bridge_output
                .read_exact(&mut timestamp)
                .map_err(|error| format!("读取 AirPlay 视频时间戳失败: {error}"))?;
            let timestamp = u64::from_be_bytes(timestamp);
            let mut data = vec![0u8; length as usize];
            bridge_output
                .read_exact(&mut data)
                .map_err(|error| format!("读取 AirPlay 视频帧失败: {error}"))?;
            let duration = previous
                .and_then(|value| timestamp.checked_sub(value))
                .map(|delta| Duration::from_micros(delta.clamp(1_000, 500_000)))
                .unwrap_or(Duration::from_millis(33));
            previous = Some(timestamp);
            let keyframe = contains_idr(&data);
            if waiting_keyframe && !keyframe {
                continue;
            }
            let outcome = writer.write_h264(data, duration);
            if !outcome.delivered || outcome.dropped {
                waiting_keyframe = true;
                mark_waiting_keyframe(&events, &session_id, &serial, &status);
                continue;
            }
            waiting_keyframe = false;
            // 逐帧点静默更新, 发射交给循环内 1s 节流(深检 P2-9)
            update_status(&status, RuntimeStatus::mark_frame);
            if last_emit.elapsed() >= Duration::from_secs(1) {
                emit_status(&events, &session_id, &serial, &status);
                last_emit = Instant::now();
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        if !stop.load(Ordering::Acquire) {
            let message = errors
                .try_recv()
                .ok()
                .or_else(|| errors.recv_timeout(Duration::from_millis(250)).ok())
                .unwrap_or(error);
            update_and_emit(&events, &session_id, &serial, &status, |state| {
                state.state = "failed".into();
                state.error = Some(message);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "mirror-airplay")]
    #[test]
    fn embedded_airplay_helpers_are_signed_macho_payloads() {
        assert!(AIRPLAY_RECEIVER.len() > 1024 * 1024);
        assert!(AIRPLAY_VIDEO_BRIDGE.len() > 64 * 1024);
        assert!(AIRPLAY_RECEIVER.starts_with(&[0xcf, 0xfa, 0xed, 0xfe]));
        assert!(AIRPLAY_VIDEO_BRIDGE.starts_with(&[0xcf, 0xfa, 0xed, 0xfe]));
    }

    #[test]
    fn receiver_identity_is_a_locally_administered_mac_address() {
        let identity = AirPlayProvider::receiver_identity();
        assert_eq!(identity.len(), 17);
        assert!(identity.starts_with("02:"));
    }
}
