use super::input::{ControlCapabilities, InputEvent, InputHandle, TouchPhase};
use super::process::{terminate_child, terminate_child_slot};
use super::provider::StopMode;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const BRIDGE_START_TIMEOUT: Duration = Duration::from_secs(18);
const REPLY_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Debug, PartialEq, Eq)]
struct ControlPaths {
    runtime: PathBuf,
    controller: PathBuf,
    analyzer: PathBuf,
    support: PathBuf,
}

pub(crate) struct ArcflowIphoneControl {
    paths: Vec<ControlPaths>,
}

struct Bridge {
    stdin: ChildStdin,
    lines: Receiver<String>,
    next_id: u64,
}

impl ArcflowIphoneControl {
    pub(crate) fn discover() -> Option<Self> {
        let paths = discover_paths();
        (!paths.is_empty()).then_some(Self { paths })
    }

    pub(crate) fn attach_deferred(
        self,
        serial: String,
        child_slot: Arc<Mutex<Option<Child>>>,
        initial: ControlCapabilities,
        notify: impl Fn(ControlCapabilities) + Send + 'static,
    ) -> Result<InputHandle, String> {
        let thread_name = format!(
            "iphone-input-{}",
            serial.chars().take(12).collect::<String>()
        );
        let paths = self.paths;
        InputHandle::spawn_deferred(
            thread_name,
            initial,
            move || {
                let failure_slot = Arc::clone(&child_slot);
                let mut bridge = Bridge::start(&paths, &serial, child_slot)?;
                let ready = ControlCapabilities::pointer(true, true);
                let dispatch = move |event| {
                    let result = bridge.send(event);
                    if let Err(error) = &result {
                        // 仅通道死亡(写失败/读端断开)才杀进程并置 failed; 单次回复
                        // 超时(锁屏/springboard 卡顿/USB 抖动, >8s)不杀 —— 杀掉会让
                        // 本场操控永久不可用而观看仍正常(2027-01-01 深检 P2)。超时
                        // 丢失的是单次事件, 迟到回复被 send 的 id 过滤跳过, 无污染。
                        // 契约: send 的两类错误文案在此判定, 改文案须同步。
                        let channel_dead = !error.contains("等待回复超时");
                        if channel_dead {
                            terminate_child_slot(&failure_slot, StopMode::Immediate);
                        }
                    }
                    result
                };
                Ok((
                    ready,
                    Box::new(dispatch) as Box<dyn FnMut(InputEvent) -> Result<(), String> + Send>,
                ))
            },
            notify,
        )
    }
}

impl Bridge {
    fn start(
        candidates: &[ControlPaths],
        serial: &str,
        child_slot: Arc<Mutex<Option<Child>>>,
    ) -> Result<Self, String> {
        let mut last_error = "未检测到可用的 iPhone 操控组件".to_string();
        let deadline = Instant::now() + BRIDGE_START_TIMEOUT;
        for paths in candidates {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining < Duration::from_millis(250) {
                last_error = "等待 iPhone 操控服务就绪超时".to_string();
                break;
            }
            match Self::try_start(paths, serial, Arc::clone(&child_slot), remaining) {
                Ok(bridge) => return Ok(bridge),
                Err(error) => {
                    terminate_child_slot(&child_slot, StopMode::Immediate);
                    last_error = error;
                }
            }
        }
        Err(format!(
            "iPhone 操控通道未就绪：{last_error}。可继续观看与录屏，或连接 iPhone 操控组件后重试"
        ))
    }

    fn try_start(
        paths: &ControlPaths,
        serial: &str,
        child_slot: Arc<Mutex<Option<Child>>>,
        timeout: Duration,
    ) -> Result<Self, String> {
        let mut command = Command::new(&paths.runtime);
        command
            .arg("--controller")
            .arg(&paths.controller)
            .arg("--analyzer")
            .arg(&paths.analyzer)
            .arg("--support")
            .arg(&paths.support)
            .args(["--", "--session", serial, "--control-only"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        if let Some(home) = std::env::var_os("HOME") {
            command.env("HOME", home);
        }
        let mut child = command
            .spawn()
            .map_err(|error| format!("启动 iPhone 操控服务失败：{error}"))?;
        let Some(stdin) = child.stdin.take() else {
            terminate_child(&mut child, StopMode::Immediate);
            return Err("iPhone 操控服务输入通道不可用".to_string());
        };
        let Some(stdout) = child.stdout.take() else {
            terminate_child(&mut child, StopMode::Immediate);
            return Err("iPhone 操控服务输出通道不可用".to_string());
        };
        *child_slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(child);
        let (sender, lines) = mpsc::channel();
        thread::Builder::new()
            .name("iphone-control-reader".into())
            .spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    let Ok(line) = line else { break };
                    if sender.send(line).is_err() {
                        break;
                    }
                }
            })
            .map_err(|error| format!("启动 iPhone 操控读取线程失败：{error}"))?;
        let mut bridge = Self {
            stdin,
            lines,
            next_id: 1,
        };
        bridge.wait_ready(timeout)?;
        Ok(bridge)
    }

    fn wait_ready(&mut self, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            let line = self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|error| match error {
                    RecvTimeoutError::Timeout => "等待 iPhone 操控服务就绪超时".to_string(),
                    RecvTimeoutError::Disconnected => "iPhone 操控服务已提前退出".to_string(),
                })?;
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if value["event"] == "ready" {
                if value["protocol"] == 2 {
                    return Ok(());
                }
                return Err("iPhone 操控组件协议版本不兼容".into());
            }
            if let Some(error) = value["error"].as_str() {
                return Err(error.to_string());
            }
        }
    }

    fn send(&mut self, event: InputEvent) -> Result<(), String> {
        if matches!(event, InputEvent::Key { code, .. } if matches!(code, 4 | 187)) {
            return Ok(());
        }
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let request = direct_request(id, event);
        writeln!(self.stdin, "{request}")
            .and_then(|_| self.stdin.flush())
            .map_err(|error| format!("发送 iPhone 操控指令失败：{error}"))?;
        let deadline = Instant::now() + REPLY_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("iPhone 操控指令等待回复超时".into());
            }
            let line = self
                .lines
                .recv_timeout(remaining)
                .map_err(|error| match error {
                    RecvTimeoutError::Timeout => "iPhone 操控指令等待回复超时".to_string(),
                    RecvTimeoutError::Disconnected => "iPhone 操控服务已停止响应".to_string(),
                })?;
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if value["id"].as_u64() != Some(id) {
                continue;
            }
            if let Some(error) = value["error"].as_str() {
                // A rejected gesture or a locked screen is an operation-level
                // failure; the controller process and tunnel are still alive.
                eprintln!("[phone-mirror] iPhone input rejected: {error}");
            }
            return Ok(());
        }
    }
}

fn direct_request(id: u64, event: InputEvent) -> Value {
    let input = match event {
        InputEvent::Touch { phase, x, y, .. } => json!({
            "kind": "touch",
            "phase": match phase {
                TouchPhase::Down => "down",
                TouchPhase::Move => "move",
                TouchPhase::Up => "up",
                TouchPhase::Cancel => "cancel",
            },
            "x": x,
            "y": y
        }),
        // 位移增量/指针按键仅供 ESP32 相对指针, Arcflow 绝对触控路径忽略
        InputEvent::PointerDelta { .. } | InputEvent::PointerButton { .. } => json!({
            "kind": "noop"
        }),
        InputEvent::Scroll {
            x,
            y,
            horizontal,
            vertical,
            ..
        } => json!({
            "kind": "scroll",
            "x": x,
            "y": y,
            "horizontal": horizontal,
            "vertical": vertical
        }),
        InputEvent::Key { code, down, meta } => json!({
            "kind": "key",
            "code": code,
            "down": down,
            "meta": meta
        }),
        InputEvent::Text { text } => json!({ "kind": "text", "text": text }),
        InputEvent::Reset => json!({ "kind": "reset" }),
    };
    json!({ "id": id, "epoch": 1, "op": "direct", "input": input })
}

fn env_paths() -> Vec<ControlPaths> {
    let runtime = std::env::var_os("CCFLASH_IPHONE_RUNTIME").map(PathBuf::from);
    let controller = std::env::var_os("CCFLASH_IPHONE_CONTROLLER").map(PathBuf::from);
    let analyzer = std::env::var_os("CCFLASH_IPHONE_ANALYZER").map(PathBuf::from);
    let support = std::env::var_os("CCFLASH_IPHONE_SUPPORT").map(PathBuf::from);
    match (runtime, controller, analyzer, support) {
        (Some(runtime), Some(controller), Some(analyzer), Some(support)) => {
            let path = ControlPaths {
                runtime,
                controller,
                analyzer,
                support,
            };
            validate_paths(path).into_iter().collect()
        }
        _ => Vec::new(),
    }
}

fn discover_paths() -> Vec<ControlPaths> {
    let env = env_paths();
    if !env.is_empty() {
        return env;
    }
    let active = active_component_paths();
    if !active.is_empty() {
        return active;
    }
    deduplicate(scan_component_paths())
}

fn active_component_paths() -> Vec<ControlPaths> {
    let Some(home) = std::env::var_os("HOME") else {
        return Vec::new();
    };
    let base = PathBuf::from(home).join("Library/Application Support/Arcflow Connect/components");
    let Ok(bytes) = std::fs::read(base.join("active.json")) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return Vec::new();
    };
    let packages = value["selection"]["packages"].as_array();
    let digest = |component: &str| -> Option<PathBuf> {
        let package = packages?
            .iter()
            .find(|package| package["component"] == component)?;
        let digest = package["digest"].as_str()?;
        if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        Some(base.join("objects").join(digest))
    };
    let (Some(runtime), Some(controller), Some(support)) = (
        digest("ios.runtime"),
        digest("ios.controller"),
        digest("ios.support"),
    ) else {
        return Vec::new();
    };
    validate_paths(ControlPaths {
        runtime: runtime.join("IPhoneRuntime.app/Contents/MacOS/arcflow-ios-runtime"),
        analyzer: controller.join("IPhoneController.app/Contents/MacOS/arcflow-ios-observation"),
        controller: controller
            .join("IPhoneController.app/Contents/Resources/Controller/control.pyc"),
        support: support.join("DDI"),
    })
    .into_iter()
    .collect()
}

fn scan_component_paths() -> Vec<ControlPaths> {
    let Some(home) = std::env::var_os("HOME") else {
        return Vec::new();
    };
    let objects =
        PathBuf::from(home).join("Library/Application Support/Arcflow Connect/components/objects");
    let Ok(entries) = std::fs::read_dir(objects) else {
        return Vec::new();
    };
    let mut runtimes = Vec::new();
    let mut controllers = Vec::new();
    let mut supports = Vec::new();
    for entry in entries.flatten().take(512) {
        let path = entry.path();
        push_if_file(
            &mut runtimes,
            path.join("IPhoneRuntime.app/Contents/MacOS/arcflow-ios-runtime"),
        );
        let controller =
            path.join("IPhoneController.app/Contents/Resources/Controller/control.pyc");
        if controller.is_file() {
            controllers.push(path.join("IPhoneController.app"));
        }
        if path.join("DDI/BuildManifest.plist").is_file() {
            supports.push(path.join("DDI"));
        }
    }
    sort_recent(&mut runtimes);
    sort_recent(&mut controllers);
    sort_recent(&mut supports);
    let mut paths = Vec::new();
    for runtime in runtimes.into_iter().take(2) {
        for controller_app in controllers.iter().take(2) {
            for support in supports.iter().take(2) {
                let path = ControlPaths {
                    runtime: runtime.clone(),
                    controller: controller_app.join("Contents/Resources/Controller/control.pyc"),
                    analyzer: controller_app.join("Contents/MacOS/arcflow-ios-observation"),
                    support: support.clone(),
                };
                if let Some(path) = validate_paths(path) {
                    paths.push(path);
                }
            }
        }
    }
    paths
}

fn validate_paths(path: ControlPaths) -> Option<ControlPaths> {
    let support_ready = ["BuildManifest.plist", "Image.dmg", "Image.trustcache"]
        .iter()
        .all(|name| path.support.join(name).is_file());
    (path.runtime.is_file()
        && path.controller.is_file()
        && path.analyzer.is_file()
        && support_ready)
        .then_some(path)
}

fn push_if_file(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if path.is_file() {
        paths.push(path);
    }
}

fn sort_recent(paths: &mut [PathBuf]) {
    paths.sort_by_key(|path| {
        std::cmp::Reverse(
            path.metadata()
                .and_then(|metadata| metadata.modified())
                .ok(),
        )
    });
}

fn deduplicate(paths: Vec<ControlPaths>) -> Vec<ControlPaths> {
    let mut unique = Vec::new();
    for path in paths {
        if !unique.contains(&path) {
            unique.push(path);
        }
    }
    unique
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn direct_requests_preserve_normalized_touch_and_text_contracts() {
        let touch = direct_request(
            7,
            InputEvent::Touch {
                phase: TouchPhase::Down,
                x: 0.25,
                y: 0.75,
                width: 1170,
                height: 2532,
            },
        );
        assert_eq!(touch["id"], 7);
        assert_eq!(touch["epoch"], 1);
        assert_eq!(touch["op"], "direct");
        assert_eq!(touch["input"]["kind"], "touch");
        assert_eq!(touch["input"]["phase"], "down");
        assert_eq!(touch["input"]["x"], 0.25);
        assert_eq!(touch["input"]["y"], 0.75);

        let text = direct_request(
            8,
            InputEvent::Text {
                text: "鸿蒙 iPhone".into(),
            },
        );
        assert_eq!(text["input"]["kind"], "text");
        assert_eq!(text["input"]["text"], "鸿蒙 iPhone");
    }

    #[test]
    fn component_validation_rejects_incomplete_support_folders() {
        let root = std::env::temp_dir().join(format!(
            "ccflash-iphone-control-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp dir");
        let runtime = root.join("runtime");
        let controller = root.join("controller");
        let analyzer = root.join("analyzer");
        let support = root.join("support");
        for file in [&runtime, &controller, &analyzer] {
            std::fs::write(file, b"x").expect("write fixture");
        }
        std::fs::create_dir_all(&support).expect("create support");
        std::fs::write(support.join("BuildManifest.plist"), b"x").expect("write manifest");
        let incomplete = ControlPaths {
            runtime: runtime.clone(),
            controller: controller.clone(),
            analyzer: analyzer.clone(),
            support: support.clone(),
        };
        assert!(validate_paths(incomplete.clone()).is_none());
        std::fs::write(support.join("Image.dmg"), b"x").expect("write image");
        std::fs::write(support.join("Image.trustcache"), b"x").expect("write trustcache");
        assert!(validate_paths(incomplete.clone()).is_some());
        assert!(deduplicate(vec![incomplete.clone(), incomplete]).len() == 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn bridge_boots_and_completes_a_direct_request_without_a_device() {
        use std::os::unix::fs::PermissionsExt;

        let root =
            std::env::temp_dir().join(format!("ccflash-iphone-bridge-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp dir");
        let runtime = root.join("runtime");
        std::fs::write(
            &runtime,
            "#!/bin/sh\nprintf '{\"event\":\"ready\",\"protocol\":2}\\n'\nIFS= read -r request\nprintf '{\"id\":1,\"epoch\":1,\"result\":{}}\\n'\nsleep 1\n",
        )
        .expect("write fake runtime");
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700))
            .expect("chmod fake runtime");
        let paths = ControlPaths {
            runtime,
            controller: root.join("controller").join("control.pyc"),
            analyzer: root.join("analyzer"),
            support: root.join("support"),
        };
        let slot = Arc::new(Mutex::new(None));
        let mut bridge = Bridge::start(&[paths], "00000000-TEST", Arc::clone(&slot))
            .expect("fake bridge starts");
        bridge
            .send(InputEvent::Reset)
            .expect("fake bridge responds");
        assert!(slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some());
        terminate_child_slot(&slot, StopMode::Immediate);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn bridge_soft_error_does_not_kill_following_requests() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!(
            "ccflash-iphone-soft-error-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp dir");
        let runtime = root.join("runtime");
        std::fs::write(
            &runtime,
            "#!/bin/sh\nprintf '{\"event\":\"ready\",\"protocol\":2}\\n'\nIFS= read -r first\nprintf '{\"id\":1,\"epoch\":1,\"error\":\"locked\"}\\n'\nIFS= read -r second\nprintf '{\"id\":2,\"epoch\":1,\"result\":{}}\\n'\nsleep 1\n",
        )
        .expect("write fake runtime");
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700))
            .expect("chmod fake runtime");
        let paths = ControlPaths {
            runtime,
            controller: root.join("controller").join("control.pyc"),
            analyzer: root.join("analyzer"),
            support: root.join("support"),
        };
        let slot = Arc::new(Mutex::new(None));
        let mut bridge = Bridge::start(&[paths], "00000000-TEST", Arc::clone(&slot))
            .expect("fake bridge starts");
        let touch = || InputEvent::Touch {
            phase: TouchPhase::Down,
            x: 0.5,
            y: 0.5,
            width: 100,
            height: 200,
        };
        bridge
            .send(touch())
            .expect("first rejected gesture is soft");
        bridge.send(touch()).expect("channel remains alive");
        terminate_child_slot(&slot, StopMode::Immediate);
        let _ = std::fs::remove_dir_all(root);
    }
}
