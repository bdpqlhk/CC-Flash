#![cfg_attr(target_os = "linux", allow(dead_code))] // Linux 目标: Graceful 仅 airplay/harmony 构造(2026-12-21 CI)
use super::adb::AdbRuntime;
#[cfg(all(feature = "phone-mirror", target_os = "macos", target_arch = "aarch64"))]
use super::airplay::AirPlayProvider;
use super::events::{update_and_emit, MirrorEventSink};
#[cfg(all(feature = "phone-mirror", target_os = "macos"))]
use super::harmony::HarmonyProvider;
use super::input::{ControlCapabilities, InputHandle};
#[cfg(target_os = "macos")]
use super::iphone::IphoneProvider;
use super::model::{
    validate_private_address, MirrorDevice, MirrorInventory, Quality, RuntimeStatus,
};
use super::scrcpy::{prepare as prepare_scrcpy, run_capture};
use crate::media::webrtc_video::VideoWriter;
use serde_json::Value;
use std::net::TcpStream;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

pub(crate) struct PreparedMirror {
    pub(crate) device_name: String,
    pub(crate) child: Arc<Mutex<Option<Child>>>,
    pub(crate) extra_children: Vec<Arc<Mutex<Option<Child>>>>,
    pub(crate) capture_thread: JoinHandle<()>,
    pub(crate) stop_mode: StopMode,
    pub(crate) input: Option<InputHandle>,
    pub(crate) control: ControlCapabilities,
    pub(crate) capture_stop: Option<TcpStream>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StopMode {
    Immediate,
    Graceful(Duration),
}

pub(crate) struct CaptureRuntime {
    pub(crate) writer: VideoWriter,
    pub(crate) status: Arc<Mutex<RuntimeStatus>>,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) events: Arc<dyn MirrorEventSink>,
    pub(crate) session_id: String,
}

pub(crate) struct CaptureGuard {
    events: Arc<dyn MirrorEventSink>,
    session_id: String,
    serial: String,
    status: Arc<Mutex<RuntimeStatus>>,
    stop: Arc<AtomicBool>,
}

impl CaptureGuard {
    pub(crate) fn new(capture: &CaptureRuntime, serial: &str) -> Self {
        Self::from_parts(
            Arc::clone(&capture.events),
            capture.session_id.clone(),
            serial.to_string(),
            Arc::clone(&capture.status),
            Arc::clone(&capture.stop),
        )
    }

    fn from_parts(
        events: Arc<dyn MirrorEventSink>,
        session_id: String,
        serial: String,
        status: Arc<Mutex<RuntimeStatus>>,
        stop: Arc<AtomicBool>,
    ) -> Self {
        Self {
            events,
            session_id,
            serial,
            status,
            stop,
        }
    }

    pub(crate) fn run(self, work: impl FnOnce()) {
        if catch_unwind(AssertUnwindSafe(work)).is_err() && !self.stop.load(Ordering::Acquire) {
            update_and_emit(
                &self.events,
                &self.session_id,
                &self.serial,
                &self.status,
                |state| {
                    state.state = "failed".into();
                    state.error = Some("手机采集线程异常退出，请重新开始投屏".into());
                },
            );
        }
    }
}

pub(crate) trait MirrorProvider: Send + Sync {
    fn platform(&self) -> &'static str;
    fn scan(&self) -> MirrorInventory;
    fn pair(
        &self,
        address: &str,
        code: &str,
        connect_address: Option<&str>,
    ) -> Result<Value, String>;
    fn connect(&self, address: &str) -> Result<MirrorDevice, String>;
    fn disconnect(&self, address: &str) -> Result<(), String>;
    fn prepare(
        &self,
        serial: &str,
        quality: Quality,
        capture: CaptureRuntime,
    ) -> Result<PreparedMirror, String>;
    fn diagnostics(&self) -> Value;
    fn shutdown(&self);
}

pub(crate) struct AndroidProvider {
    adb: AdbRuntime,
    data_dir: PathBuf,
}

impl AndroidProvider {
    pub(crate) fn new(data_dir: &Path) -> Result<Self, String> {
        Ok(Self {
            adb: AdbRuntime::discover(data_dir)?,
            data_dir: data_dir.to_path_buf(),
        })
    }
}

impl MirrorProvider for AndroidProvider {
    fn platform(&self) -> &'static str {
        "android"
    }

    fn scan(&self) -> MirrorInventory {
        self.adb.inventory()
    }

    fn pair(
        &self,
        address: &str,
        code: &str,
        connect_address: Option<&str>,
    ) -> Result<Value, String> {
        let paired = validate_private_address(address)?;
        self.adb.start_server()?;
        self.adb.pair(address, code)?;
        let requested_connect = connect_address
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let mut candidates = Vec::new();
        if let Some(value) = requested_connect {
            let socket = validate_private_address(value)?;
            if socket.ip() != paired.ip() {
                return Err("配对地址与连接地址必须属于同一台手机".into());
            }
            candidates.push(value.to_string());
        } else {
            candidates.extend(
                self.adb
                    .inventory()
                    .wireless_services
                    .into_iter()
                    .filter(|service| service.kind == "connect")
                    .filter(|service| {
                        validate_private_address(&service.address)
                            .is_ok_and(|socket| socket.ip() == paired.ip())
                    })
                    .map(|service| service.address),
            );
        }
        let mut connected_serial = None;
        let mut last_error = None;
        for candidate in candidates {
            match self.adb.connect(&candidate) {
                Ok(serial) => {
                    connected_serial = Some(serial);
                    break;
                }
                Err(error) => last_error = Some(error),
            }
        }
        Ok(serde_json::json!({
            "ok": true,
            "paired": true,
            "connected": connected_serial.is_some(),
            "serial": connected_serial,
            "message": if connected_serial.is_some() {
                "无线配对和连接已完成".to_string()
            } else {
                last_error.unwrap_or_else(|| "已完成配对，请填写连接地址后继续".into())
            }
        }))
    }

    fn connect(&self, address: &str) -> Result<MirrorDevice, String> {
        let serial = self.adb.connect(address)?;
        self.adb
            .inventory()
            .devices
            .into_iter()
            .find(|device| device.serial == serial || device.serial == address)
            .ok_or_else(|| "设备已连接，但未能读取设备信息".to_string())
    }

    fn disconnect(&self, address: &str) -> Result<(), String> {
        self.adb.disconnect(address)
    }

    fn prepare(
        &self,
        serial: &str,
        quality: Quality,
        capture: CaptureRuntime,
    ) -> Result<PreparedMirror, String> {
        let mut prepared = prepare_scrcpy(&self.data_dir, &self.adb, serial, quality)?;
        let capture_stop = prepared.shutdown_handle()?;
        let input = prepared.take_input()?;
        let control = input
            .as_ref()
            .map(InputHandle::capabilities)
            .unwrap_or_else(|| ControlCapabilities::unavailable("Android 输入通道不可用"));
        let device_name = prepared.device_name.clone();
        let child = Arc::clone(&prepared.child);
        let guard = CaptureGuard::new(&capture, serial);
        let serial = serial.to_string();
        let CaptureRuntime {
            writer,
            status,
            stop,
            events,
            session_id,
        } = capture;
        let capture_thread = std::thread::Builder::new()
            .name(format!(
                "phone-mirror-{}",
                session_id.chars().take(8).collect::<String>()
            ))
            .spawn(move || {
                guard.run(move || {
                    run_capture(prepared, writer, status, stop, events, session_id, serial);
                });
            })
            .map_err(|error| format!("启动手机投屏采集线程失败: {error}"))?;
        Ok(PreparedMirror {
            device_name,
            child,
            extra_children: Vec::new(),
            capture_thread,
            stop_mode: StopMode::Immediate,
            input,
            control,
            capture_stop: Some(capture_stop),
        })
    }

    fn shutdown(&self) {
        self.adb.stop_server();
    }

    fn diagnostics(&self) -> Value {
        serde_json::json!({
            "platform": "android",
            "adbPath": self.adb.path().display().to_string(),
            "managedPort": self.adb.port(),
            "scrcpy": {
                "version": "4.0",
                "bundled": true
            }
        })
    }
}

pub(crate) fn provider_for_platform(
    platform: &str,
    data_dir: &Path,
) -> Result<Arc<dyn MirrorProvider>, String> {
    match platform {
        "android" => Ok(Arc::new(AndroidProvider::new(data_dir)?)),
        "ios" => {
            #[cfg(target_os = "macos")]
            {
                Ok(Arc::new(IphoneProvider::new(data_dir)))
            }
            #[cfg(not(target_os = "macos"))]
            {
                Err("iPhone 投屏仅在 macOS 可用".into())
            }
        }
        "harmony" => {
            #[cfg(all(feature = "phone-mirror", target_os = "macos"))]
            {
                // 组件按需：HarmonyProvider 无条件编译，运行时资源缺失时自动下载
                Ok(Arc::new(HarmonyProvider::new(data_dir)?))
            }
            #[cfg(not(all(feature = "phone-mirror", target_os = "macos")))]
            {
                Err("鸿蒙投屏当前仅在 macOS 可用".into())
            }
        }
        "airplay" => {
            #[cfg(all(feature = "phone-mirror", target_os = "macos", target_arch = "aarch64"))]
            {
                // 组件按需：非内嵌形态首次使用自动下载 AirPlay 接收组件
                Ok(Arc::new(AirPlayProvider::new(data_dir)?))
            }
            #[cfg(not(all(
                feature = "phone-mirror",
                target_os = "macos",
                target_arch = "aarch64"
            )))]
            {
                Err(if !cfg!(target_arch = "aarch64") {
                    "当前 AirPlay 接收组件仅提供 Apple Silicon 版本".into()
                } else if cfg!(target_os = "macos") {
                    "AirPlay 接收组件仅提供 Apple Silicon 版本".into()
                } else {
                    "iPhone 无线投屏当前仅在 macOS 可用".into()
                })
            }
        }
        _ => Err("未知的手机平台".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    struct RecordingSink(Arc<Mutex<Vec<Value>>>);

    impl MirrorEventSink for RecordingSink {
        fn emit_status(&self, payload: Value) {
            self.0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(payload);
        }
    }

    #[test]
    fn capture_panic_is_reported_as_failure() {
        let status = Arc::new(Mutex::new(RuntimeStatus::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let emitted = Arc::new(Mutex::new(Vec::new()));
        let guard = CaptureGuard::from_parts(
            Arc::new(RecordingSink(Arc::clone(&emitted))),
            "session".into(),
            "device".into(),
            Arc::clone(&status),
            stop,
        );
        guard.run(|| panic!("capture panic"));
        assert_eq!(status.lock().expect("status").state, "failed");
        assert!(emitted.lock().expect("events")[0]["error"]
            .as_str()
            .is_some_and(|message| message.contains("异常退出")));
    }
}
