use super::events::{update_and_emit, update_status};
use super::input::{ControlCapabilities, InputEvent, InputHandle, TouchPhase};
use super::model::{
    validate_private_address, MirrorDevice, MirrorInventory, Quality, RuntimeStatus,
};
use super::process::{decode_zstd, run_with_timeout, terminate_child, terminate_child_slot};
use super::provider::{
    mark_waiting_keyframe, service_keyframe_request, CaptureGuard, CaptureRuntime, InputSlot,
    MirrorProvider, PreparedMirror, StopMode,
};
use crate::media::h264::contains_idr;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(feature = "mirror-harmony")]
#[cfg(feature = "mirror-harmony")]
const HOSCRCPY_PACK_ZST: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/hosscrcpy.pack.zst"));
const HOSCRCPY_JAR_SHA256: &str =
    "e0abf54ff271e219f380ac60ce22298da1efa1df3cf6280332b904f5762fb6f3";
#[cfg(all(feature = "mirror-harmony", target_arch = "aarch64"))]
const UNPACK200_ZST: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/unpack200-aarch64.zst"));
#[cfg(all(feature = "mirror-harmony", target_arch = "x86_64"))]
const UNPACK200_ZST: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/unpack200-x86_64.zst"));
#[cfg(feature = "mirror-harmony")]
const HARMONY_BRIDGE_JAR_ZST: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/harmony-bridge.jar.zst"));
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const HARMONY_STOP_MODE: StopMode = StopMode::Graceful(Duration::from_secs(5));
static HOSCRCPY_MATERIALIZE_LOCK: Mutex<()> = Mutex::new(());

/// 组件资源错误：Missing 需触发下载流程，其余为解码/读取失败。
#[derive(Debug)]
enum ComponentResourceError {
    Missing(&'static str, Vec<&'static str>),
    Decode(String),
}

impl From<String> for ComponentResourceError {
    fn from(message: String) -> Self {
        Self::Decode(message)
    }
}

impl std::fmt::Display for ComponentResourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(label, files) => write!(
                f,
                "{}需首次联网下载（文件：{}）",
                label,
                files.join("、")
            ),
            Self::Decode(message) => write!(f, "{message}"),
        }
    }
}

/// 组件资源双源解析：dist-full 优先内嵌；否则读组件目录（未落盘报 Missing）。
/// `embedded` 仅在 mirror-harmony feature 下传入，其他构建恒为 None。
fn component_bytes(
    data_dir: &Path,
    spec: &super::component_store::ComponentSpec,
    embedded: Option<&[u8]>,
) -> Result<Vec<u8>, ComponentResourceError> {
    if let Some(bytes) = embedded {
        return decode_zstd(bytes)
            .map_err(|error| ComponentResourceError::Decode(format!("内嵌组件解码失败: {error}")));
    }
    let path = super::component_store::component_path(data_dir, spec);
    match std::fs::read(&path) {
        Ok(bytes) => decode_zstd(&bytes).map_err(|error| {
            ComponentResourceError::Decode(format!("组件文件解码失败: {error}"))
        }),
        Err(_) => Err(ComponentResourceError::Missing(
            spec.label,
            vec![spec.file],
        )),
    }
}

#[allow(dead_code)]
fn component_missing(specs: &[&'static str]) -> ComponentResourceError {
    ComponentResourceError::Missing("鸿蒙投屏组件", specs.to_vec())
}

pub(crate) struct HarmonyProvider {
    hdc: PathBuf,
    hdc_port: u16,
    java: PathBuf,
    data_dir: PathBuf,
}

struct SessionDirectory {
    path: PathBuf,
}

impl SessionDirectory {
    fn create(_data_dir: &Path, session_id: &str) -> Result<Self, String> {
        // 会话目录必须无空格(遍B中低追加定位): hosscrcpy 内部以"未加引号的 hdc shell 串"
        // 推送 .so, 路径含空格(如 data_dir 的 "Application Support")会被拆断 → 推送失败。
        // 固定用系统临时目录(无空格); 会话结束 SessionDirectory::Drop 自动清理。
        let root = std::env::temp_dir()
            .join("ccflash-harmony-session");
        // panic/线程失败路径会绕过 Drop 留下残留(二轮深检低): 建新目录时顺手
        // 清掉修改时间超过 24h 的旧会话目录。
        if let Ok(entries) = std::fs::read_dir(&root) {
            let cutoff = std::time::SystemTime::now()
                - std::time::Duration::from_secs(24 * 3600);
            for entry in entries.flatten() {
                let stale = entry
                    .metadata()
                    .and_then(|meta| meta.modified())
                    .map(|modified| modified < cutoff)
                    .unwrap_or(false);
                if stale {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
        let path = root.join(session_id.chars().take(16).collect::<String>());
        std::fs::create_dir_all(&path).map_err(|error| format!("创建鸿蒙临时目录失败: {error}"))?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SessionDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

impl HarmonyProvider {
    pub(crate) fn new(data_dir: &Path) -> Result<Self, String> {
        let configured_port = std::env::var_os("OHOS_HDC_SERVER_PORT");
        let hdc_port = match configured_port.as_ref() {
            Some(value) => parse_hdc_port(Some(
                value
                    .to_str()
                    .ok_or_else(|| "HDC 服务端口必须是 UTF-8 数字".to_string())?,
            ))?,
            None => parse_hdc_port(None)?,
        };
        Ok(Self {
            hdc: match find_hdc() {
                Some(path) => path,
                // 系统无 hdc → 组件仓库按需下载(2026-12-23 中改): 鸿蒙仅 macOS
                // 门控, mac arm64 组件已产包; 其余平台明确报错不静默。
                None => ensure_hdc_component(data_dir)?,
            },
            hdc_port,
            java: find_java()
                .ok_or_else(|| "未找到 Java 运行环境，请安装 Java 8 或更高版本".to_string())?,
            data_dir: data_dir.to_path_buf(),
        })
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.hdc);
        let server = format!("127.0.0.1:{}", self.hdc_port);
        command
            .args(["-s", server.as_str()])
            .env_remove("OHOS_HDC_SERVER_PORT")
            .env("LC_ALL", "en_US.UTF-8")
            .env("LANG", "en_US.UTF-8")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn output(&self, args: &[&str], timeout: Duration) -> Result<String, String> {
        let mut command = self.command();
        command.args(args);
        let output = run_with_timeout(command, timeout, "鸿蒙 HDC 命令等待超时")?;
        if !output.success || output.stdout.starts_with("[Fail]") {
            return Err(classify(&output.stderr, &output.stdout));
        }
        Ok(output.stdout)
    }

    fn list(&self) -> Result<Vec<MirrorDevice>, String> {
        let text = self.output(&["list", "targets"], Duration::from_secs(10))?;
        let mut devices = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty()
                || line.contains("Empty")
                || line.starts_with("OpenHarmony")
                || line.starts_with("[Info]")
            {
                continue;
            }
            let mut columns = line.split_whitespace();
            let Some(serial) = columns.next() else {
                continue;
            };
            if serial.len() > 256 || serial.starts_with('-') {
                continue;
            }
            let state = columns.next().unwrap_or("Connected");
            let (status, detail) = if state.eq_ignore_ascii_case("connected") {
                ("ready", None)
            } else if state.to_ascii_lowercase().contains("offline") {
                ("offline", Some("鸿蒙设备已离线".to_string()))
            } else {
                ("unavailable", Some(format!("设备状态: {state}")))
            };
            // 2026-12-16 真机(8EJ9K26828005216, Pura 90, HarmonyOS 7.0.0.130)实测:
            //   const.product.model        = KEE-AL00        ← 入网型号, 不是用户认知的型号
            //   const.product.marketname   = 不存在(err 106)
            //   const.product.name         = HUAWEI Pura 90  ← 营销名, 用户认知的型号
            //   const.product.software.version = "KEE-AL00 7.0.0.130(...)"(前缀是入网型号)
            // 因此: 展示型号取 name→marketname→model 链, 版本号剥离用入网型号原始值。
            let facts = if status == "ready" {
                (
                    self.parameter(serial, "const.product.model"),
                    self.parameter(serial, "const.product.manufacturer"),
                    self.parameter(serial, "const.product.software.version"),
                    self.parameter(serial, "const.product.name")
                        .or_else(|| self.parameter(serial, "const.product.marketname")),
                )
            } else {
                (None, None, None, None)
            };
            let raw_model = facts.0.unwrap_or_else(|| "鸿蒙手机".into());
            let model = facts.3.unwrap_or_else(|| raw_model.clone());
            let name = harmony_display_name(&model, facts.1.as_deref());
            let system_version = facts
                .2
                .as_deref()
                .and_then(|version| harmony_system_version(version, &raw_model));
            devices.push(MirrorDevice {
                serial: serial.to_string(),
                name,
                model,
                system_version,
                platform: "harmony".into(),
                transport: if serial.contains(':') {
                    "hdc-wireless".into()
                } else {
                    "usb".into()
                },
                status: status.into(),
                detail,
            });
        }
        Ok(devices)
    }

    fn parameter(&self, serial: &str, key: &str) -> Option<String> {
        self.output(
            &["-t", serial, "shell", "param", "get", key],
            Duration::from_secs(4),
        )
        .ok()
        .and_then(|value| clean_harmony_value(&value))
    }

    fn resources(&self) -> Result<(PathBuf, PathBuf, PathBuf), String> {
        let dir = self.data_dir.join("phone-mirror").join("harmony");
        std::fs::create_dir_all(&dir).map_err(|error| format!("创建鸿蒙组件目录失败: {error}"))?;
        let hosscrcpy = materialize_hosscrcpy(&self.data_dir, &dir)
            .map_err(|error| error.to_string())?;
        let bridge = materialize_harmony_bridge(&self.data_dir, &dir)
            .map_err(|error| error.to_string())?;
        // 视频桥 Rust 化(2026-12-23): 引擎二进制以 harmony-bridge 文件名放入会话目录,
        // Java 编排器按原约定拉起(argv[0] 基名分发进 --harmony-bridge 模式);
        // Swift 二进制与 swiftc 构建链退役。CCFLASH_HARMONY_BRIDGE=swift 可回退 A/B。
        let engine = crate::engine_pack::ensure_engine_resolved()
            .map_err(|error| format!("鸿蒙引擎能力包未就绪: {error}"))?;
        // sha256 哈希命名防并发覆盖(2026-12-23 深挖 P2: 固定名在并发会话/双实例
        // 下 open-for-write 会 ETXTBSY/sharing violation; 与同文件 886 行 jar
        // 的内容哈希命名模式对齐)
        let engine_data = std::fs::read(&engine)
            .map_err(|error| format!("读取引擎二进制失败: {error}"))?;
        let digest = format!("{:x}", sha2::Sha256::digest(&engine_data));
        let short_hash = &digest[..12];
        let video = dir.join(format!("harmony-bridge-{short_hash}"));
        if !video.exists() {
            std::fs::copy(&engine, &video)
                .map_err(|error| format!("复制引擎为鸿蒙视频桥失败: {error}"))?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&video, std::fs::Permissions::from_mode(0o755))
                .map_err(|error| format!("设置鸿蒙视频桥执行权限失败: {error}"))?;
        }
        Ok((hosscrcpy, bridge, video))
    }
}

fn clean_harmony_value(value: &str) -> Option<String> {
    let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let value = value
        .chars()
        .filter(|character| !character.is_control())
        .take(120)
        .collect::<String>();
    (!value.is_empty()
        && !value.starts_with("[Fail]")
        && !value.to_ascii_lowercase().starts_with("get parameter"))
    .then_some(value)
}

fn harmony_display_name(model: &str, manufacturer: Option<&str>) -> String {
    let Some(manufacturer) = manufacturer.filter(|value| !value.trim().is_empty()) else {
        return model.to_string();
    };
    let brand = if manufacturer.eq_ignore_ascii_case("HUAWEI") {
        "华为"
    } else {
        manufacturer
    };
    if model
        .to_ascii_lowercase()
        .starts_with(&brand.to_ascii_lowercase())
        || model
            .to_ascii_lowercase()
            .starts_with(&manufacturer.to_ascii_lowercase())
    {
        model.to_string()
    } else {
        format!("{brand} {model}")
    }
}

fn harmony_system_version(value: &str, model: &str) -> Option<String> {
    let mut version = clean_harmony_value(value)?;
    if let Some(remainder) = version.strip_prefix(&format!("{model} ")) {
        version = remainder.trim().to_string();
    }
    // HDC reports the full build identity, e.g.
    // "HarmonyOS 7.0.0.130(SP6C00E130R2P4)". Only the public version belongs
    // in the device list; the build suffix is diagnostic noise.
    version = version
        .split(['(', '（'])
        .next()
        .unwrap_or(&version)
        .trim()
        .to_string();
    if version.is_empty() {
        return None;
    }
    if version.to_ascii_lowercase().starts_with("harmonyos ") {
        Some(version)
    } else {
        Some(format!("HarmonyOS {version}"))
    }
}

impl MirrorProvider for HarmonyProvider {
    fn platform(&self) -> &'static str {
        "harmony"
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
        Err("鸿蒙无线调试不需要配对码，请填写 IP:端口后连接".into())
    }

    fn connect(&self, address: &str) -> Result<MirrorDevice, String> {
        let address = validate_private_address(address)?.to_string();
        if let Err(error) = self.output(&["tconn", &address], Duration::from_secs(12)) {
            // HDC can retain an Unknown/Offline TCP entry after wireless debugging
            // restarts. A targeted removal clears that entry without restarting
            // the HDC server or disturbing other devices.
            let stale = self
                .output(&["list", "targets", "-v"], Duration::from_secs(10))
                .is_ok_and(|targets| stale_wireless_target(&targets, &address));
            if stale {
                self.output(&["tconn", &address, "-remove"], Duration::from_secs(12))?;
            } else {
                // 本地 HDC server 僵死自愈(2026-12-21 真机实锤): TCP 可达但握手恒被拒、
                // list targets 恒 Empty, `hdc kill` 重启 server 后 tconn 立即 Connect OK。
                // 对用户无感; server 下次命令自动拉起, USB 目标由 daemon 重新发现。
                let _ = self.output(&["kill"], Duration::from_secs(6));
            }
            self.output(&["tconn", &address], Duration::from_secs(12))
                .map_err(|_| error)?;
        }
        let mut last_detail = None;
        for _ in 0..10 {
            if let Some(device) = self
                .list()?
                .into_iter()
                .find(|device| device.serial == address)
            {
                if device.status == "ready" {
                    return Ok(device);
                }
                last_detail = device.detail;
            }
            thread::sleep(Duration::from_millis(250));
        }
        Err(last_detail.unwrap_or_else(|| "鸿蒙设备已接受连接，但尚未进入可用状态".into()))
    }

    fn disconnect(&self, address: &str) -> Result<(), String> {
        // HDC 提供单设备断开: `tconn <addr> -remove`(本机 hdc 3.0.0e 实测有效——
        // 干净移除该 target, 不动 server 不影响其他设备); 旧存根误判为不可用
        // 而硬编码 Err, 导致"断开并忘记"必失败(2026-12-21 修正)。
        let address = validate_private_address(address)?.to_string();
        self.output(&["tconn", &address, "-remove"], Duration::from_secs(12))
            .map(|_| ())
    }

    fn prepare(
        &self,
        serial: &str,
        quality: Quality,
        capture: CaptureRuntime,
    ) -> Result<PreparedMirror, String> {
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
        // 组件按需下载：缺失时自动拉取（进度经 status.progress_text 透出，
        // 前端 startProgressText 优先显示）；取消 = 用户停止会话。
        let harmony_specs = super::component_store::harmony_specs();
        let missing = super::component_store::missing_specs(&self.data_dir, &harmony_specs);
        if !missing.is_empty() {
            let events_for_download = Arc::clone(&events);
            let status_for_download = Arc::clone(&status);
            let session_for_download = session_id.clone();
            let serial_for_download = serial.to_string();
            let stop_for_download = Arc::clone(&stop);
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
                                "正在下载鸿蒙投屏组件 {:.1}/{:.1} MiB",
                                done as f64 / 1048576.0,
                                total as f64 / 1048576.0,
                            ));
                        },
                    );
                },
                &|| stop_for_download.load(Ordering::Acquire),
            )
            .map_err(|error| format!("鸿蒙投屏组件下载失败：{error}"))?;
        }
        let (hosscrcpy, bridge, video_bridge) = self.resources()?;
        let temp_dir = SessionDirectory::create(&self.data_dir, &session_id)?;
        let classpath = format!("{}:{}", hosscrcpy.display(), bridge.display());
        let mut command = Command::new(&self.java);
        command
            .args(["-Xms16m", "-Xmx192m", "-XX:+UseSerialGC"])
            .arg(format!("-Djava.io.tmpdir={}", temp_dir.path().display()))
            .arg("-cp")
            .arg(classpath)
            .arg("app.ccflash.harmony.HarmonyMirror")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| format!("启动鸿蒙采集桥失败: {error}"))?;
        let stdout = match child.stdout.take() {
            Some(stdout) => stdout,
            None => {
                terminate_child(&mut child, HARMONY_STOP_MODE);
                return Err("鸿蒙采集桥视频不可用".into());
            }
        };
        let stderr = child.stderr.take();
        let init = json!({
            "serial": serial,
            "hdc": self.hdc,
            "hdcPort": self.hdc_port.to_string(),
            "videoBridge": video_bridge,
            "tempDir": temp_dir.path(),
            "scale": match quality {
                Quality::Sharp => 1,
                Quality::Balanced => 2,
                Quality::Speed => 3,
            },
            "quality": match quality {
                Quality::Sharp => "1",
                Quality::Balanced => "0",
                Quality::Speed => "2",
            }
        });
        let init_result = (|| -> Result<(), String> {
            let stdin = child
                .stdin
                .as_mut()
                .ok_or_else(|| "鸿蒙采集桥输入不可用".to_string())?;
            writeln!(stdin, "{init}").map_err(|error| format!("初始化鸿蒙采集桥失败: {error}"))?;
            stdin
                .flush()
                .map_err(|error| format!("刷新鸿蒙采集桥初始化失败: {error}"))?;
            Ok(())
        })();
        if let Err(error) = init_result {
            terminate_child(&mut child, HARMONY_STOP_MODE);
            return Err(error);
        }
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "鸿蒙采集桥输入通道不可用".to_string())?;
        let mut input_stream = stdin;
        let input = match InputHandle::spawn(
            format!(
                "harmony-input-{}",
                serial.chars().take(12).collect::<String>()
            ),
            ControlCapabilities::pointer(true, true),
            move |event| dispatch_harmony_input(&mut input_stream, event),
        ) {
            Ok(input) => input,
            Err(error) => {
                terminate_child(&mut child, HARMONY_STOP_MODE);
                return Err(error);
            }
        };
        let child = Arc::new(Mutex::new(Some(child)));
        let (error_tx, error_rx) = mpsc::sync_channel(4);
        if let Some(stderr) = stderr {
            spawn_log_reader(stderr, error_tx);
        }
        let serial_for_thread = serial.to_string();
        let thread_name = format!(
            "harmony-mirror-{}",
            session_id.chars().take(8).collect::<String>()
        );
        let control = input.capabilities();
        let input_slot: InputSlot = Arc::new(Mutex::new(Some(input)));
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
                        serial_for_thread,
                        error_rx,
                    );
                    drop(temp_dir);
                });
            })
            .map_err(|error| {
                terminate_child_slot(&child, HARMONY_STOP_MODE);
                format!("启动鸿蒙采集线程失败: {error}")
            })?;
        Ok(PreparedMirror {
            device_name: serial.to_string(),
            child,
            extra_children: Vec::new(),
            capture_thread,
            stop_mode: HARMONY_STOP_MODE,
            input: input_slot,
            fallback_control: control,
            capture_stop: None,
        })
    }

    fn diagnostics(&self) -> Value {
        json!({
            "platform": "harmony",
            "hdc": self.hdc.display().to_string(),
            "hdcPort": self.hdc_port,
            "java": self.java.display().to_string(),
            "capture": {
                "mode": "hosScrcpy",
                "bridge": "VideoToolbox"
            }
        })
    }

    fn shutdown(&self) {}
}

fn stale_wireless_target(targets: &str, address: &str) -> bool {
    targets.lines().any(|line| {
        let mut columns = line.split_whitespace();
        columns.next() == Some(address)
            && columns.next() == Some("TCP")
            && matches!(columns.next(), Some("Unknown" | "Offline"))
    })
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
    let mut previous = None::<u64>;
    let mut waiting_keyframe = true;
    let mut last_emit = Instant::now();
    let result = (|| -> Result<(), String> {
        while !stop.load(Ordering::Acquire) {
            if service_keyframe_request(&control, &events, &session_id, &serial, &status) {
                waiting_keyframe = true;
            }
            let mut length = [0u8; 4];
            stdout
                .read_exact(&mut length)
                .map_err(|error| format!("读取鸿蒙视频长度失败: {error}"))?;
            let length = u32::from_be_bytes(length);
            if length == 0 || length as usize > MAX_FRAME_BYTES {
                return Err("鸿蒙视频帧长度无效".into());
            }
            let mut timestamp = [0u8; 8];
            stdout
                .read_exact(&mut timestamp)
                .map_err(|error| format!("读取鸿蒙视频时间戳失败: {error}"))?;
            let timestamp = u64::from_be_bytes(timestamp);
            let mut data = vec![0u8; length as usize];
            stdout
                .read_exact(&mut data)
                .map_err(|error| format!("读取鸿蒙视频帧失败: {error}"))?;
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

fn dispatch_harmony_input(input: &mut impl Write, event: InputEvent) -> Result<(), String> {
    let request = match event {
        InputEvent::Touch { phase, x, y, .. } => json!({
            "op": "touch",
            "phase": match phase {
                TouchPhase::Down => "down",
                TouchPhase::Move => "move",
                TouchPhase::Up => "up",
                TouchPhase::Cancel => "cancel",
            },
            "nx": x,
            "ny": y
        }),
        // 位移增量/指针按键仅供 ESP32 相对指针, 绝对触控路径忽略
        InputEvent::PointerDelta { .. } | InputEvent::PointerButton { .. } => json!({ "op": "noop" }),
        InputEvent::Scroll {
            x,
            y,
            horizontal,
            vertical,
            ..
        } => json!({
            "op": "scroll",
            "nx": x,
            "ny": y,
            "horizontal": horizontal,
            "vertical": vertical
        }),
        InputEvent::Reset => json!({ "op": "reset" }),
        InputEvent::Key { code, down, meta } => json!({
            "op": "key",
            "code": code,
            "down": down,
            "meta": meta
        }),
        InputEvent::Text { text } => json!({
            "op": "text",
            "text": text
        }),
    };
    writeln!(input, "{request}")
        .and_then(|_| input.flush())
        .map_err(|error| format!("发送鸿蒙输入失败: {error}"))
}

fn spawn_log_reader(mut stderr: impl Read + Send + 'static, errors: SyncSender<String>) {
    // stderr 尾部环形缓冲: 设备端 hosscrcpy 的过程日志(INFO 行)不进错误通道,
    // 失败时把最近几行附在错误信息后, 否则 "can not find scrcpy pid" 这类失败
    // 永远拿不到现场(2026-12-16 Pura 90 排查教训)。
    let recent: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
    let recent_for_errors = Arc::clone(&recent);
    thread::spawn(move || {
        let mut reader = BufReader::new(&mut stderr);
        let mut line = String::new();
        while reader.read_line(&mut line).is_ok_and(|count| count > 0) {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                let mut tail = recent
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if tail.len() >= 6 {
                    tail.pop_front();
                }
                tail.push_back(trimmed.chars().take(200).collect());
            }
            if let Some(event) = parse_capture_event(&line) {
                if let Some(detail) = event["detail"]
                    .as_str()
                    .and_then(|text| text.lines().next())
                {
                    let detail: String = detail.chars().take(512).collect();
                    let state = if event["type"] == "retry" {
                        "重连中"
                    } else {
                        "连接失败"
                    };
                    crate::logs::push_log_warn(format!("鸿蒙画面通道{state}：{detail}"));
                }
                if let Some(mut message) = capture_error_message(&event) {
                    message = friendly_harmony_error(&message);
                    let tail: Vec<String> = recent_for_errors
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .iter()
                        .cloned()
                        .collect();
                    if !tail.is_empty() {
                        message.push_str("\n设备端最近日志：");
                        for entry in tail {
                            message.push_str("\n  ");
                            message.push_str(&entry);
                        }
                    }
                    let _ = errors.try_send(message);
                }
            }
            line.clear();
        }
    });
}

/// 常见原始错误的中文转写(用户可读、可行动); 未知原文保留
fn friendly_harmony_error(message: &str) -> String {
    let text = message.trim();
    if text.contains("can not find scrcpy pid") {
        return "设备端投屏服务未就绪（可能为瞬时竞态），请点击“重新投屏”重试一次；若反复出现，请拔插数据线并确认手机已解锁".into();
    }
    text.to_string()
}

fn parse_capture_event(line: &str) -> Option<Value> {
    let payload = line.trim().strip_prefix("CCFLASH_HARMONY ")?;
    serde_json::from_str(payload).ok()
}

fn capture_error_message(value: &Value) -> Option<String> {
    if value["type"] != "error" {
        return None;
    }
    Some(
        value["message"]
            .as_str()
            .unwrap_or("鸿蒙画面采集失败")
            .chars()
            .take(1024)
            .collect(),
    )
}

fn write_resource(
    dir: &Path,
    name: &str,
    bytes: &[u8],
    executable: bool,
) -> Result<PathBuf, String> {
    let path = dir.join(name);
    if std::fs::read(&path).unwrap_or_default() != bytes {
        let temp = dir.join(format!(".{name}-{}.tmp", std::process::id()));
        std::fs::write(&temp, bytes)
            .map_err(|error| format!("写入鸿蒙组件 {name} 失败: {error}"))?;
        std::fs::rename(&temp, &path).map_err(|error| {
            let _ = std::fs::remove_file(&temp);
            format!("发布鸿蒙组件 {name} 失败: {error}")
        })?;
    }
    if executable {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
                .map_err(|error| format!("设置鸿蒙组件权限失败: {error}"))?;
        }
    }
    Ok(path)
}

fn materialize_harmony_bridge(
    data_dir: &Path,
    dir: &Path,
) -> Result<PathBuf, ComponentResourceError> {
    #[cfg(feature = "mirror-harmony")]
    let embedded = Some(HARMONY_BRIDGE_JAR_ZST);
    #[cfg(not(feature = "mirror-harmony"))]
    let embedded = None;
    let bytes = component_bytes(
        data_dir,
        &super::component_store::HARMONY_BRIDGE,
        embedded,
    )?;
    // 新旧应用并存时不能覆盖正在被 Java 使用的同名 JAR；路径随内容变化，
    // 每次启动都明确加载当前构建内嵌的桥接版本。
    let name = format!("harmony-bridge-{:x}.jar", Sha256::digest(&bytes));
    write_resource(dir, &name, &bytes, false)
        .map_err(ComponentResourceError::Decode)
}

fn materialize_hosscrcpy(
    data_dir: &Path,
    dir: &Path,
) -> Result<PathBuf, ComponentResourceError> {
    let jar = dir.join("hosscrcpy.jar");
    if file_sha256(&jar).ok().as_deref() == Some(HOSCRCPY_JAR_SHA256) {
        return Ok(jar);
    }

    let _guard = HOSCRCPY_MATERIALIZE_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if file_sha256(&jar).ok().as_deref() == Some(HOSCRCPY_JAR_SHA256) {
        return Ok(jar);
    }

    #[cfg(feature = "mirror-harmony")]
    let unpacker_embedded = Some(UNPACK200_ZST);
    #[cfg(all(not(feature = "mirror-harmony"), target_arch = "aarch64"))]
    let unpacker_embedded = None;
    #[cfg(all(not(feature = "mirror-harmony"), target_arch = "x86_64"))]
    let unpacker_embedded = None;
    #[cfg(target_arch = "aarch64")]
    let unpacker_spec = super::component_store::HARMONY_UNPACK200_ARM;
    #[cfg(target_arch = "x86_64")]
    let unpacker_spec = super::component_store::HARMONY_UNPACK200_X64;
    let unpacker_bytes = component_bytes(data_dir, &unpacker_spec, unpacker_embedded)
        .map_err(|error| match error {
            ComponentResourceError::Missing(label, files) => {
                ComponentResourceError::Missing(label, files)
            }
            other => other,
        })?;
    let unpacker = write_resource(dir, "unpack200", &unpacker_bytes, true)?;
    #[cfg(feature = "mirror-harmony")]
    let pack_embedded = Some(HOSCRCPY_PACK_ZST);
    #[cfg(not(feature = "mirror-harmony"))]
    let pack_embedded = None;
    let pack_bytes = component_bytes(
        data_dir,
        &super::component_store::HARMONY_PACK,
        pack_embedded,
    )?;
    let packed = write_resource(dir, "hosscrcpy.pack", &pack_bytes, false)
        .map_err(ComponentResourceError::Decode)?;
    let temp = dir.join(format!(".hosscrcpy-{}.tmp.jar", std::process::id()));
    let _ = std::fs::remove_file(&temp);
    let mut command = Command::new(&unpacker);
    command.arg(&packed).arg(&temp);
    let output =
        match run_with_timeout(command, Duration::from_secs(30), "鸿蒙投屏组件首次解包超时")
        {
            Ok(output) => output,
            Err(error) => {
                let _ = std::fs::remove_file(&temp);
                return Err(ComponentResourceError::Decode(error));
            }
        };
    if !output.success {
        let _ = std::fs::remove_file(&temp);
        let detail = output.stderr.trim();
        return Err(ComponentResourceError::Decode(if detail.is_empty() {
            "鸿蒙投屏组件解包失败".to_string()
        } else {
            format!("鸿蒙投屏组件解包失败: {detail}")
        }));
    }
    let actual = file_sha256(&temp)
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&temp);
        })
        .map_err(ComponentResourceError::Decode)?;
    if actual != HOSCRCPY_JAR_SHA256 {
        let _ = std::fs::remove_file(&temp);
        return Err(ComponentResourceError::Decode("鸿蒙投屏组件完整性校验失败".into()));
    }
    std::fs::File::open(&temp)
        .and_then(|file| file.sync_all())
        .map_err(|error| {
            let _ = std::fs::remove_file(&temp);
            format!("同步鸿蒙投屏组件失败: {error}")
        })?;
    std::fs::rename(&temp, &jar).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        format!("发布鸿蒙投屏组件失败: {error}")
    })?;
    let _ = std::fs::remove_file(&packed);
    let _ = std::fs::remove_file(&unpacker);
    Ok(jar)
}

fn file_sha256(path: &Path) -> Result<String, String> {
    use std::fmt::Write as _;

    let mut file =
        std::fs::File::open(path).map_err(|error| format!("读取鸿蒙投屏组件失败: {error}"))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("校验鸿蒙投屏组件失败: {error}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let mut hex = String::with_capacity(64);
    for byte in hasher.finalize() {
        write!(&mut hex, "{byte:02x}").expect("write to String cannot fail");
    }
    Ok(hex)
}


/// 系统无 hdc 时从组件仓库拉取(阻塞; 调用方在 blocking 语境)。mac arm64 已产包;
/// 其余平台 pending → 带安装指引的明确报错。
fn ensure_hdc_component(data_dir: &Path) -> Result<PathBuf, String> {
    let spec = super::component_store::hdc_tool_spec();
    if spec.sha256 == "pending" {
        return Err(
            "当前平台的鸿蒙 HDC 组件待发布。请安装 DevEco Studio 或配置 HDC 路径后重试".into(),
        );
    }
    super::component_store::download_component(data_dir, &spec, &|_| {}, &|| false)?;
    let path = super::component_store::component_dir(data_dir, spec.platform).join(spec.file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| format!("设置 HDC 执行权限失败: {error}"))?;
    }
    Ok(path)
}

fn find_hdc() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(path) = std::env::var_os("HDC") {
        candidates.push(PathBuf::from(path));
    }
    if let Some(paths) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&paths).map(|path| path.join(exe("hdc"))));
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        candidates.push(PathBuf::from(&home).join("tools_2/hmos/hdc"));
        candidates.push(PathBuf::from(&home).join("Library/Huawei/Sdk/openharmony/toolchains/hdc"));
        let objects = PathBuf::from(home)
            .join("Library/Application Support/Arcflow Connect/components/objects");
        if let Ok(entries) = std::fs::read_dir(objects) {
            for entry in entries.flatten().take(512) {
                let candidate = entry.path().join("Hdc.app/Contents/MacOS/hdc");
                if candidate.is_file() {
                    candidates.push(candidate);
                }
            }
        }
    }
    // Windows: DevEco Studio 默认 SDK 路径 + OpenHarmony SDK 全局安装目录
    #[cfg(target_os = "windows")]
    if let Some(home) = std::env::var_os("USERPROFILE") {
        let home = PathBuf::from(home);
        candidates.push(home.join("AppData/Local/OpenHarmony/Sdk/toolchains/hdc.exe"));
        candidates.push(home.join("AppData/Local/Huawei/Sdk/openharmony/toolchains/hdc.exe"));
        candidates.push(PathBuf::from("C:/Program Files/Huawei/DevEco Studio/sdk/openharmony/toolchains/hdc.exe"));
    }
    if let Some(sdk) = std::env::var_os("OHOS_SDK_HOME") {
        candidates.push(PathBuf::from(sdk).join("toolchains").join(exe("hdc")));
    }
    candidates
        .into_iter()
        .find(|path| path.is_file() && hdc_usable(path))
}

fn hdc_usable(path: &Path) -> bool {
    let mut command = Command::new(path);
    command
        .arg("-v")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    run_with_timeout(command, Duration::from_secs(3), "HDC 版本检测超时")
        .is_ok_and(|output| output.success)
}

fn find_java() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(home) = std::env::var_os("JAVA_HOME") {
        candidates.push(PathBuf::from(home).join("bin").join(exe("java")));
    }
    if let Some(paths) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&paths).map(|path| path.join(exe("java"))));
    }
    // Windows 候选: Oracle/Zulu/Adoptium 常见安装路径
    #[cfg(target_os = "windows")]
    for base in [
        "C:\\Program Files\\Java",
        "C:\\Program Files\\Eclipse Adoptium",
        "C:\\Program Files\\Microsoft",
        "C:\\Program Files\\Zulu",
    ] {
        if let Ok(entries) = std::fs::read_dir(base) {
            for entry in entries.flatten().take(32) {
                let candidate = entry.path().join("bin").join(exe("java"));
                if candidate.is_file() {
                    candidates.push(candidate);
                }
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let objects = PathBuf::from(home)
            .join("Library/Application Support/Arcflow Connect/components/objects");
        if let Ok(entries) = std::fs::read_dir(objects) {
            for entry in entries.flatten().take(512) {
                let candidate = entry
                    .path()
                    .join("Java.app/Contents/Home/bin")
                    .join(exe("java"));
                if candidate.is_file() {
                    candidates.push(candidate);
                }
            }
        }
    }
    candidates
        .into_iter()
        .find(|path| path.is_file() && java_usable(path))
}

fn parse_hdc_port(value: Option<&str>) -> Result<u16, String> {
    let Some(value) = value else {
        return Ok(8710);
    };
    let port = value
        .trim()
        .parse::<u16>()
        .map_err(|_| "HDC 服务端口必须在 1 到 65535 之间".to_string())?;
    if port == 0 {
        return Err("HDC 服务端口不能为 0".into());
    }
    Ok(port)
}

fn java_usable(path: &Path) -> bool {
    let mut command = Command::new(path);
    command
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    run_with_timeout(command, Duration::from_secs(3), "Java 运行环境检测超时")
        .is_ok_and(|output| output.success)
}

fn exe(name: &str) -> OsString {
    if cfg!(windows) {
        format!("{name}.exe").into()
    } else {
        name.into()
    }
}

fn classify(stderr: &str, stdout: &str) -> String {
    let text = format!("{stderr}\n{stdout}").to_ascii_lowercase();
    let guidance = if text.contains("unauthorized") || text.contains("connect-key") {
        "鸿蒙设备未授权，请在手机上允许调试授权"
    } else if text.contains("connect failed") {
        "鸿蒙无线调试连接失败，请检查手机上的 IP:端口、无线调试开关和授权提示"
    } else if text.contains("timeout") {
        "鸿蒙设备响应超时，请检查连接"
    } else {
        "鸿蒙 HDC 操作失败，请检查设备连接与调试授权"
    };
    let raw = format!("{stderr}\n{stdout}");
    format!("{guidance}\nhdc 原始输出: {}", brief_raw(&raw))
}

/// 原始输出截尾(压缩空白, 保留末 140 字符): 无模式命中的失败靠原文定位(2026-12-21)
fn brief_raw(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = collapsed.chars().collect();
    if chars.len() > 140 {
        chars[chars.len() - 140..].iter().collect()
    } else {
        collapsed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "mirror-harmony")]
    #[test]
    fn embedded_harmony_components_are_valid_payloads() {
        assert!(HOSCRCPY_PACK_ZST.len() > 3 * 1024 * 1024);
        assert!(HOSCRCPY_PACK_ZST.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]));
        let unpack200 = decode_zstd(UNPACK200_ZST).expect("unpack200 decode");
        assert!(unpack200.starts_with(&[0xcf, 0xfa, 0xed, 0xfe]));
        let bridge = decode_zstd(HARMONY_BRIDGE_JAR_ZST).expect("harmony bridge decode");
        assert!(bridge.starts_with(b"PK"));
        assert!(VIDEO_BRIDGE.len() > 64 * 1024);
        assert!(
            VIDEO_BRIDGE.starts_with(&[0xcf, 0xfa, 0xed, 0xfe])
                || VIDEO_BRIDGE.starts_with(&[0xca, 0xfe, 0xba, 0xbe])
        );
    }

    #[cfg(feature = "mirror-harmony")]
    #[test]
    fn bridge_upgrade_uses_current_payload_without_overwriting_old_jar() {
        let dir = std::env::temp_dir().join(format!(
            "ccflash-harmony-bridge-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("test directory");
        let old = dir.join("harmony-bridge.jar");
        std::fs::write(&old, b"old bridge").expect("old bridge");
        let current = materialize_harmony_bridge(&dir, &dir).expect("current bridge");
        assert_ne!(current, old);
        assert_eq!(
            std::fs::read(&current).expect("current bytes"),
            decode_zstd(HARMONY_BRIDGE_JAR_ZST).expect("embedded bridge")
        );
        assert_eq!(std::fs::read(old).expect("old bytes"), b"old bridge");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(feature = "mirror-harmony")]
    #[test]
    fn packed_hosscrcpy_materializes_to_the_verified_jar() {
        let root = std::env::temp_dir().join(format!(
            "ccflash-hosscrcpy-unpack-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("test directory");
        let jar = materialize_hosscrcpy(&root, &root).expect("materialize hosscrcpy");
        assert_eq!(
            file_sha256(&jar).expect("jar checksum"),
            HOSCRCPY_JAR_SHA256
        );
        assert_eq!(materialize_hosscrcpy(&root, &root).expect("reuse hosscrcpy"), jar);
        assert!(!root.join("hosscrcpy.pack").exists());
        assert!(!root.join("unpack200").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn hdc_port_is_validated_before_commands_are_built() {
        assert_eq!(parse_hdc_port(None).expect("default port"), 8710);
        assert_eq!(
            parse_hdc_port(Some(" 18710 ")).expect("configured port"),
            18710
        );
        for value in ["", "0", "65536", "127.0.0.1:8710", "invalid"] {
            assert!(parse_hdc_port(Some(value)).is_err(), "{value}");
        }
    }

    #[test]
    fn only_the_exact_stale_wireless_target_can_be_retried() {
        let address = "10.161.118.26:46491";
        assert!(stale_wireless_target(
            "10.161.118.26:46491\t\tTCP\tUnknown\tunknown...\n8EJ9K26828005216\t\tUSB\tOffline\tlocalhost",
            address
        ));
        assert!(stale_wireless_target(
            "10.161.118.26:46491 TCP Offline localhost",
            address
        ));
        for targets in [
            "10.161.118.26:46491 TCP Connected localhost",
            "10.161.118.26:46491 USB Offline localhost",
            "10.161.118.26:46492 TCP Unknown unknown...",
            "[Empty]",
        ] {
            assert!(!stale_wireless_target(targets, address), "{targets}");
        }
    }

    #[test]
    fn capture_errors_are_extracted_from_the_bridge_protocol() {
        let parse_error = |line| {
            parse_capture_event(line)
                .as_ref()
                .and_then(capture_error_message)
        };
        assert_eq!(
            parse_error(r#"CCFLASH_HARMONY {"type":"error","message":"鸿蒙设备未授权"}"#)
                .as_deref(),
            Some("鸿蒙设备未授权")
        );
        assert!(parse_error(r#"CCFLASH_HARMONY {"type":"ready"}"#).is_none());
        assert!(
            parse_error(r#"CCFLASH_HARMONY {"type":"retry","detail":"UNAVAILABLE"}"#).is_none()
        );
        assert!(parse_error("Harmony video bridge ready").is_none());
    }

    #[test]
    fn input_events_are_encoded_as_bounded_bridge_requests() {
        let mut output = Vec::new();
        dispatch_harmony_input(
            &mut output,
            InputEvent::Touch {
                phase: TouchPhase::Down,
                x: 0.25,
                y: 0.75,
                width: 1080,
                height: 2400,
            },
        )
        .expect("touch request");
        let value: Value = serde_json::from_slice(&output).expect("json request");
        assert_eq!(value["op"], "touch");
        assert_eq!(value["phase"], "down");
        assert_eq!(value["nx"], 0.25);
        assert_eq!(value["ny"], 0.75);

        output.clear();
        dispatch_harmony_input(
            &mut output,
            InputEvent::Key {
                code: 4,
                down: true,
                meta: 0,
            },
        )
        .expect("key request");
        let value: Value = serde_json::from_slice(&output).expect("key json request");
        assert_eq!(value["op"], "key");
        assert_eq!(value["code"], 4);
        assert_eq!(value["down"], true);

        output.clear();
        dispatch_harmony_input(
            &mut output,
            InputEvent::Text {
                text: "hello '鸿蒙'".into(),
            },
        )
        .expect("text request");
        let value: Value = serde_json::from_slice(&output).expect("text json request");
        assert_eq!(value["op"], "text");
        assert_eq!(value["text"], "hello '鸿蒙'");
    }

    #[test]
    fn device_name_and_system_version_are_human_readable() {
        assert_eq!(
            harmony_display_name("KEE-AL00", Some("HUAWEI")),
            "华为 KEE-AL00"
        );
        assert_eq!(
            harmony_system_version("KEE-AL00 7.0.0.111", "KEE-AL00").as_deref(),
            Some("HarmonyOS 7.0.0.111")
        );
        assert_eq!(
            harmony_system_version("HarmonyOS 7.0.0.130(SP6C00E130R2P4)", "KEE-AL00").as_deref(),
            Some("HarmonyOS 7.0.0.130")
        );
        assert_eq!(
            harmony_system_version("5.0.0.150", "KEE-AL00").as_deref(),
            Some("HarmonyOS 5.0.0.150")
        );
        assert_eq!(harmony_system_version("[Fail]", "KEE-AL00"), None);
    }

    #[test]
    fn harmony_session_directory_is_removed_on_drop() {
        let root = std::env::temp_dir().join(format!(
            "ccflash-harmony-session-test-{}",
            std::process::id()
        ));
        let path = {
            let directory =
                SessionDirectory::create(&root, "session-cleanup").expect("session directory");
            assert!(directory.path().is_dir());
            directory.path().to_path_buf()
        };
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
