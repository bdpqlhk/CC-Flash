use super::events::{update_and_emit, update_status};
use super::input::ControlCapabilities;
use super::iphone_control::ArcflowIphoneControl;
use super::model::{MirrorDevice, MirrorInventory, Quality, RuntimeStatus};
use super::process::{decode_zstd, run_with_timeout, terminate_child, terminate_child_slot};
use super::provider::{
    mark_waiting_keyframe, service_keyframe_request, CaptureGuard, CaptureRuntime, InputSlot,
    MirrorProvider, PreparedMirror, StopMode,
};
use crate::media::h264::contains_idr;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

static IPHONE_CAPTURE: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| {
    decode_zstd(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/iphone-capture.zst"
    )))
    .expect("iPhone 采集器内嵌资源损坏")
});
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const IPHONE_RESTART_COOLDOWN: Duration = Duration::from_secs(5);
const IPHONE_GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_secs(8);
static LAST_IPHONE_STOP: std::sync::OnceLock<Mutex<Option<Instant>>> = std::sync::OnceLock::new();

pub(crate) fn mark_capture_stopped() {
    let last = LAST_IPHONE_STOP.get_or_init(|| Mutex::new(None));
    *last.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Instant::now());
}

fn restart_cooldown_remaining(last_stopped: Option<Instant>, now: Instant) -> Duration {
    last_stopped
        .and_then(|stopped| {
            IPHONE_RESTART_COOLDOWN.checked_sub(now.saturating_duration_since(stopped))
        })
        .unwrap_or_default()
}

fn wait_for_restart_cooldown() {
    let last = LAST_IPHONE_STOP.get_or_init(|| Mutex::new(None));
    let stopped = *last.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let remaining = restart_cooldown_remaining(stopped, Instant::now());
    if !remaining.is_zero() {
        thread::sleep(remaining);
    }
}

pub(crate) struct IphoneProvider {
    data_dir: PathBuf,
}

impl IphoneProvider {
    pub(crate) fn new(data_dir: &Path) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
        }
    }

    fn executable(&self) -> Result<PathBuf, String> {
        let dir = self.data_dir.join("phone-mirror");
        std::fs::create_dir_all(&dir)
            .map_err(|error| format!("创建 iPhone 采集目录失败: {error}"))?;
        let path = dir.join("iphone-capture");
        if std::fs::read(&path).unwrap_or_default() != *IPHONE_CAPTURE {
            let temp = dir.join(format!(".iphone-capture-{}.tmp", std::process::id()));
            std::fs::write(&temp, IPHONE_CAPTURE.as_slice())
                .map_err(|error| format!("写入 iPhone 采集器失败: {error}"))?;
            std::fs::rename(&temp, &path).map_err(|error| {
                let _ = std::fs::remove_file(&temp);
                format!("发布 iPhone 采集器失败: {error}")
            })?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
                .map_err(|error| format!("设置 iPhone 采集器权限失败: {error}"))?;
        }
        Ok(path)
    }

    fn list(&self) -> Result<Vec<MirrorDevice>, String> {
        let executable = self.executable()?;
        let mut command = Command::new(executable);
        command
            .arg("--list")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // CoreMediaIO can take noticeably longer than the helper's own 1.5s
        // discovery window on the first system initialization or under load.
        let output = run_with_timeout(command, Duration::from_secs(15), "iPhone 设备检测超时")?;
        if !output.success {
            return Err(classify(&output.stderr));
        }
        let list: Vec<Value> =
            serde_json::from_str(&output.stdout).map_err(|_| "iPhone 设备清单格式无效")?;
        Ok(list
            .into_iter()
            .filter_map(|value| {
                let serial = value["id"].as_str()?.trim();
                if serial.is_empty() || serial.len() > 256 {
                    return None;
                }
                let fallback_name = value["name"]
                    .as_str()
                    .and_then(clean_device_field)
                    .unwrap_or_else(|| "iPhone".to_string());
                let fallback_model = value["model"]
                    .as_str()
                    .and_then(clean_device_field)
                    .unwrap_or_default();
                let embedded_version = value["systemVersion"].as_str().and_then(clean_device_field);
                let model_known = !fallback_model.is_empty()
                    && !fallback_model.eq_ignore_ascii_case("iOS Device");
                let facts = if !model_known || embedded_version.is_none() {
                    idevice_facts(serial)
                } else {
                    (None, None, None)
                };
                let name = facts.0.unwrap_or(fallback_name);
                let raw_model = facts.1.unwrap_or_else(|| fallback_model.to_string());
                let model = iphone_marketing_name(&raw_model)
                    .map(str::to_string)
                    .unwrap_or(raw_model);
                let system_version = facts
                    .2
                    .or(embedded_version)
                    .map(format_ios_system_version);
                Some(MirrorDevice {
                    serial: serial.to_string(),
                    name,
                    model,
                    system_version,
                    platform: "ios".into(),
                    transport: "usb".into(),
                    status: "ready".into(),
                    detail: None,
                })
            })
            .collect())
    }
}

/// Apple ProductType 标识符 → 营销名。libimobiledevice/AVFoundation 只暴露
/// 内部标识符(iPhone15,3 这类), 用户看到的是无意义代号; 已知型号映射为营销名,
/// 未收录的新机型保留原标识符(可在上线后补录)。
fn iphone_marketing_name(product_type: &str) -> Option<&'static str> {
    const KNOWN: &[(&str, &str)] = &[
        ("iPhone11,2", "iPhone XS"),
        ("iPhone11,4", "iPhone XS Max"),
        ("iPhone11,6", "iPhone XS Max"),
        ("iPhone11,8", "iPhone XR"),
        ("iPhone12,1", "iPhone 11"),
        ("iPhone12,3", "iPhone 11 Pro"),
        ("iPhone12,5", "iPhone 11 Pro Max"),
        ("iPhone12,8", "iPhone SE (2nd)"),
        ("iPhone13,1", "iPhone 12 mini"),
        ("iPhone13,2", "iPhone 12"),
        ("iPhone13,3", "iPhone 12 Pro"),
        ("iPhone13,4", "iPhone 12 Pro Max"),
        ("iPhone14,2", "iPhone 13 Pro"),
        ("iPhone14,3", "iPhone 13 Pro Max"),
        ("iPhone14,4", "iPhone 13 mini"),
        ("iPhone14,5", "iPhone 13"),
        ("iPhone14,6", "iPhone SE (3rd)"),
        ("iPhone14,7", "iPhone 14"),
        ("iPhone14,8", "iPhone 14 Plus"),
        ("iPhone15,2", "iPhone 14 Pro"),
        ("iPhone15,3", "iPhone 14 Pro Max"),
        ("iPhone15,4", "iPhone 15"),
        ("iPhone15,5", "iPhone 15 Plus"),
        ("iPhone16,1", "iPhone 15 Pro"),
        ("iPhone16,2", "iPhone 15 Pro Max"),
        ("iPhone17,1", "iPhone 16 Pro"),
        ("iPhone17,2", "iPhone 16 Pro Max"),
        ("iPhone17,3", "iPhone 16"),
        ("iPhone17,4", "iPhone 16 Plus"),
        ("iPhone17,5", "iPhone 16e"),
        // 18,x = 2025 代(17 系): allocation 与 16 系(17,1 Pro/17,2 Pro Max/17,3 基础)同构
        ("iPhone18,1", "iPhone 17 Pro"),
        ("iPhone18,2", "iPhone 17 Pro Max"),
        ("iPhone18,3", "iPhone 17"),
        ("iPhone18,4", "iPhone Air"),
    ];
    KNOWN
        .iter()
        .find(|(id, _)| *id == product_type)
        .map(|(_, name)| *name)
}

/// AVFoundation only exposes the generic "iOS Device" model id. libimobiledevice
/// is an optional local tool, so every field falls back to the AVFoundation value
/// when it is missing, untrusted, or too slow.
fn idevice_facts(serial: &str) -> (Option<String>, Option<String>, Option<String>) {
    let Some(executable) = find_ideviceinfo() else {
        return (None, None, None);
    };
    let mut command = Command::new(executable);
    command
        .args(["-u", serial])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    match run_with_timeout(command, Duration::from_secs(3), "iPhone 设备信息查询超时") {
        Ok(output) if output.success => parse_ideviceinfo(&output.stdout),
        _ => (None, None, None),
    }
}

fn find_ideviceinfo() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(path) = std::env::var_os("CCFLASH_IDEVICEINFO") {
        candidates.push(PathBuf::from(path));
    }
    if let Some(paths) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&paths).map(|path| path.join("ideviceinfo")));
    }
    for directory in [
        "/opt/homebrew/bin",
        "/opt/homebrew/opt/libimobiledevice/bin",
        "/usr/local/bin",
        "/usr/local/opt/libimobiledevice/bin",
        "/usr/bin",
        "/opt/local/bin",
    ] {
        candidates.push(Path::new(directory).join("ideviceinfo"));
    }
    candidates.into_iter().find(|path| path.is_file())
}

fn parse_ideviceinfo(output: &str) -> (Option<String>, Option<String>, Option<String>) {
    let mut facts = (None, None, None);
    for line in output.lines().take(512) {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let Some(value) = clean_device_field(value) else {
            continue;
        };
        match key.trim() {
            "DeviceName" => facts.0 = Some(value),
            "ProductType" => facts.1 = Some(value),
            "ProductVersion" => facts.2 = Some(value),
            _ => {}
        }
    }
    facts
}

fn clean_device_field(value: &str) -> Option<String> {
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = collapsed
        .chars()
        .filter(|character| !character.is_control())
        .take(120)
        .collect::<String>();
    let cleaned = cleaned.trim();
    (!cleaned.is_empty()).then(|| cleaned.to_string())
}

fn format_ios_system_version(version: String) -> String {
    if version.to_ascii_lowercase().starts_with("ios ") {
        version
    } else {
        format!("iOS {version}")
    }
}

impl MirrorProvider for IphoneProvider {
    fn platform(&self) -> &'static str {
        "ios"
    }

    fn scan(&self) -> MirrorInventory {
        match self.list() {
            Ok(devices) => MirrorInventory {
                available: true,
                adb_path: None,
                adb_error: None,
                scrcpy_available: false,
                devices,
                wireless_services: Vec::new(),
                providers: Vec::new(),
                scanning: false,
            },
            Err(error) => MirrorInventory {
                available: false,
                adb_path: None,
                adb_error: Some(error),
                scrcpy_available: false,
                devices: Vec::new(),
                wireless_services: Vec::new(),
                providers: Vec::new(),
                scanning: false,
            },
        }
    }

    fn pair(&self, _: &str, _: &str, _: Option<&str>) -> Result<Value, String> {
        Err("iPhone USB 投屏不支持配对码".into())
    }

    fn connect(&self, _: &str) -> Result<MirrorDevice, String> {
        Err("iPhone 投屏当前仅支持 USB 连接".into())
    }

    fn disconnect(&self, _: &str) -> Result<(), String> {
        Err("iPhone USB 设备请直接断开数据线".into())
    }

    fn prepare(
        &self,
        serial: &str,
        quality: Quality,
        capture: CaptureRuntime,
    ) -> Result<PreparedMirror, String> {
        wait_for_restart_cooldown();
        let control_serial = serial.to_string();
        let executable = self.executable()?;
        let mut command = Command::new(executable);
        command
            .args([
                "--capture",
                serial,
                match quality {
                    Quality::Speed => "speed",
                    Quality::Balanced => "balanced",
                    Quality::Sharp => "high",
                },
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| format!("启动 iPhone 画面采集失败: {error}"))?;
        let stderr = child.stderr.take();
        let stdout = match child.stdout.take() {
            Some(stdout) => stdout,
            None => {
                terminate_child(&mut child, StopMode::Graceful(IPHONE_GRACEFUL_STOP_TIMEOUT));
                return Err("无法读取 iPhone 视频".into());
            }
        };
        let child = Arc::new(Mutex::new(Some(child)));
        let (error_tx, error_rx) = mpsc::sync_channel(4);
        if let Some(stderr) = stderr {
            spawn_log_reader(stderr, error_tx);
        }
        let control_status = Arc::clone(&capture.status);
        let control_events = Arc::clone(&capture.events);
        let control_session = capture.session_id.clone();
        let guard = CaptureGuard::new(&capture, serial);
        let CaptureRuntime {
            writer,
            status,
            stop,
            events,
            session_id,
            control: capture_control,
            input: _input_slot,
        } = capture;
        let serial = serial.to_string();
        let thread_name = format!(
            "iphone-mirror-{}",
            session_id.chars().take(8).collect::<String>()
        );
        let capture_thread = thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                guard.run(move || {
                    run_capture(
                        stdout,
                        CaptureRuntime {
                            writer,
                            status,
                            stop,
                            events,
                            session_id,
                            control: capture_control,
                            input: _input_slot,
                        },
                        serial,
                        error_rx,
                    );
                });
            })
            .map_err(|error| {
                terminate_child_slot(&child, StopMode::Graceful(IPHONE_GRACEFUL_STOP_TIMEOUT));
                format!("启动 iPhone 采集线程失败: {error}")
            })?;
        let control_slot = Arc::new(Mutex::new(None));
        let initial_control =
            ControlCapabilities::unavailable("正在初始化 iPhone 操控通道，可先观看与录屏");
        // 装配优先级（ESP32 硬件桥路线）：ESP32 串口 HID（监督式：在场立即附加，不在场插上即接管、
        // 拔掉自动重连）→ Arcflow 回退（仅当 ESP32 不在场且 Arcflow 在场）→ 仅观看
        let esp32_now = super::esp32_hid::Esp32HidControl::discover();
        let arcflow_now = ArcflowIphoneControl::discover();
        let (input, control, extra_children) = if esp32_now.is_some() || arcflow_now.is_none() {
            let notify_events = Arc::clone(&control_events);
            let notify_status = Arc::clone(&control_status);
            let notify_session = control_session.clone();
            let notify_serial = control_serial.clone();
            let notify = move |capabilities| {
                update_and_emit(
                    &notify_events,
                    &notify_session,
                    &notify_serial,
                    &notify_status,
                    |state| state.control = Some(capabilities),
                );
            };
            match super::esp32_hid::Esp32HidControl::spawn_supervised(
                control_serial,
                esp32_now,
                notify,
            ) {
                Ok(input) => (Some(input.clone()), input.capabilities(), Vec::new()),
                Err(error) => (
                    None,
                    ControlCapabilities::unavailable(format!("iPhone 无线操控启动失败：{error}")),
                    Vec::new(),
                ),
            }
        } else if let Some(controller) = arcflow_now {
            let notify_events = Arc::clone(&control_events);
            let notify_status = Arc::clone(&control_status);
            let notify_session = control_session.clone();
            let notify_serial = control_serial.clone();
            let notify = move |capabilities| {
                update_and_emit(
                    &notify_events,
                    &notify_session,
                    &notify_serial,
                    &notify_status,
                    |state| state.control = Some(capabilities),
                );
            };
            match controller.attach_deferred(
                control_serial,
                Arc::clone(&control_slot),
                initial_control.clone(),
                notify,
            ) {
                Ok(input) => (Some(input), initial_control, vec![control_slot]),
                Err(error) => (
                    None,
                    ControlCapabilities::unavailable(format!(
                        "iPhone 操控线程启动失败：{error}"
                    )),
                    Vec::new(),
                ),
            }
        } else {
            (
                None,
                ControlCapabilities::unavailable(
                    "iPhone 电脑操控未就绪：推荐使用 CC Flash 蓝牙键鼠（ESP32 硬件桥）——开发板刷入固件后插在 Mac 上即自动接管，刷写与使用见帮助文档。当前仍可投屏与录屏",
                ),
                Vec::new(),
            )
        };
        let input: InputSlot = Arc::new(Mutex::new(input));
        Ok(PreparedMirror {
            device_name: "iPhone".into(),
            child,
            extra_children,
            capture_thread,
            stop_mode: StopMode::Graceful(IPHONE_GRACEFUL_STOP_TIMEOUT),
            input,
            fallback_control: control,
            capture_stop: None,
        })
    }

    fn diagnostics(&self) -> Value {
        json!({
            "platform": "ios",
            "capture": {
                "protocol": "AVFoundation/CoreMediaIO",
                "transport": "usb"
            }
        })
    }

    fn shutdown(&self) {}
}

fn run_capture(
    mut stdout: impl Read,
    capture: CaptureRuntime,
    serial: String,
    errors: Receiver<String>,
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
    let result = (|| -> Result<(), String> {
        let mut previous = None::<u64>;
        let mut waiting_keyframe = true;
        let mut last_emit = Instant::now();
        while !stop.load(Ordering::Acquire) {
            if service_keyframe_request(
                &control,
                &events,
                &session_id,
                &serial,
                &status,
            ) {
                waiting_keyframe = true;
            }
            let mut length = [0u8; 4];
            stdout
                .read_exact(&mut length)
                .map_err(|error| format!("读取 iPhone 视频长度失败: {error}"))?;
            let length = u32::from_be_bytes(length);
            if length == 0 {
                let mut geometry = [0u8; 8];
                stdout
                    .read_exact(&mut geometry)
                    .map_err(|error| format!("读取 iPhone 画面尺寸失败: {error}"))?;
                let width = u32::from_be_bytes(
                    geometry[..4]
                        .try_into()
                        .map_err(|_| "iPhone 画面宽度无效".to_string())?,
                );
                let height = u32::from_be_bytes(
                    geometry[4..]
                        .try_into()
                        .map_err(|_| "iPhone 画面高度无效".to_string())?,
                );
                if width == 0 || height == 0 || width > 8192 || height > 8192 {
                    return Err("iPhone 画面尺寸超出范围".into());
                }
                update_and_emit(&events, &session_id, &serial, &status, |state| {
                    state.width = width;
                    state.height = height;
                });
                continue;
            }
            if length as usize > MAX_FRAME_BYTES {
                return Err("iPhone 视频帧超过大小限制".into());
            }
            let mut timestamp = [0u8; 8];
            stdout
                .read_exact(&mut timestamp)
                .map_err(|error| format!("读取 iPhone 视频时间戳失败: {error}"))?;
            let timestamp = u64::from_be_bytes(timestamp);
            let mut data = vec![0u8; length as usize];
            stdout
                .read_exact(&mut data)
                .map_err(|error| format!("读取 iPhone 视频帧失败: {error}"))?;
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
                super::events::emit_status(&events, &session_id, &serial, &status);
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

fn spawn_log_reader(mut stderr: impl Read + Send + 'static, errors: SyncSender<String>) {
    thread::spawn(move || {
        let mut reader = BufReader::new(&mut stderr);
        let mut line = String::new();
        while reader.read_line(&mut line).is_ok_and(|count| count > 0) {
            if let Some(message) = parse_capture_error(&line) {
                let _ = errors.send(message);
            }
            line.clear();
        }
    });
}

fn parse_capture_error(line: &str) -> Option<String> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    if value["event"] != "captureError" {
        return None;
    }
    let message = value["error"].as_str()?.trim();
    if message.is_empty() {
        return None;
    }
    Some(message.chars().take(1024).collect())
}

fn classify(stderr: &str) -> String {
    if stderr.contains("macOS 14") {
        "iPhone 投屏需要 macOS 14 或更高版本".into()
    } else if stderr.contains("未获得相机权限") {
        "未获得 iPhone 画面采集权限，请在系统设置中允许 CC Flash 使用相机权限".into()
    } else if stderr.contains("未提供画面") || stderr.contains("信任") {
        "iPhone 未提供画面，请解锁、信任电脑并重新连接".into()
    } else {
        "iPhone 设备检测失败，请检查 USB 连接和系统权限".into()
    }
}


#[cfg(test)]
mod tests {
#[test]
fn iphone_marketing_name_maps_known_identifiers() {
    assert_eq!(iphone_marketing_name("iPhone18,3"), Some("iPhone 17"));
    assert_eq!(iphone_marketing_name("iPhone15,3"), Some("iPhone 14 Pro Max"));
    assert_eq!(iphone_marketing_name("iPhone17,5"), Some("iPhone 16e"));
    assert_eq!(iphone_marketing_name("iPhone99,9"), None);
}

    use super::*;

    #[test]
    fn embedded_iphone_helper_is_a_macho_binary() {
        assert!(IPHONE_CAPTURE.len() > 64 * 1024);
        assert!(
            IPHONE_CAPTURE.starts_with(&[0xcf, 0xfa, 0xed, 0xfe])
                || IPHONE_CAPTURE.starts_with(&[0xca, 0xfe, 0xba, 0xbe])
        );
    }

    #[test]
    fn capture_errors_are_extracted_from_the_helper_protocol() {
        assert_eq!(
            parse_capture_error(
                r#"{"event":"captureError","error":"未获得相机权限，无法读取 iPhone 屏幕"}"#
            )
            .as_deref(),
            Some("未获得相机权限，无法读取 iPhone 屏幕")
        );
        assert!(parse_capture_error("Harmony video bridge: diagnostic").is_none());
        assert!(parse_capture_error(r#"{"event":"captureReady"}"#).is_none());
    }

    #[test]
    fn ideviceinfo_fields_are_parsed_without_trusting_other_lines() {
        let facts = parse_ideviceinfo(
            "DeviceName: iPhone 17 Hank\nProductType: iPhone18,3\nProductVersion: 26.1\nModelNumber: MG704\n",
        );
        assert_eq!(facts.0.as_deref(), Some("iPhone 17 Hank"));
        assert_eq!(facts.1.as_deref(), Some("iPhone18,3"));
        assert_eq!(facts.2.as_deref(), Some("26.1"));
        assert_eq!(parse_ideviceinfo(""), (None, None, None));
        assert_eq!(
            parse_ideviceinfo("ProductType: \nProductVersion: 26.1").1,
            None
        );
        assert_eq!(format_ios_system_version("26.1".into()), "iOS 26.1");
        assert_eq!(format_ios_system_version("iOS 18.7".into()), "iOS 18.7");
        assert_eq!(
            clean_device_field("  iPhone \n 17  ").as_deref(),
            Some("iPhone 17")
        );
    }

    #[test]
    fn restart_cooldown_tracks_the_last_stop() {
        let now = Instant::now();
        assert!(restart_cooldown_remaining(None, now).is_zero());
        assert_eq!(
            restart_cooldown_remaining(Some(now - Duration::from_secs(2)), now),
            Duration::from_secs(3)
        );
        assert!(restart_cooldown_remaining(
            Some(now - IPHONE_RESTART_COOLDOWN - Duration::from_secs(1)),
            now
        )
        .is_zero());
    }
}
