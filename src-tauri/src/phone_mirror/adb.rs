use super::model::{validate_private_address, MirrorDevice, MirrorInventory, WirelessService};
use super::process::{run_with_timeout, CommandOutput};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

const DEFAULT_ADB_SERVER_PORT: u16 = 5037;
const DEVICE_TIMEOUT: Duration = Duration::from_secs(8);
const PAIR_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug)]
pub(crate) struct AdbRuntime {
    path: PathBuf,
    user_home: PathBuf,
    port: u16,
}

impl AdbRuntime {
    pub(crate) fn discover(data_dir: &Path) -> Result<Self, String> {
        let mut home = data_dir.join("phone-mirror").join("adb-user");
        std::fs::create_dir_all(&home)
            .map_err(|error| format!("创建 ADB 私有目录失败: {error}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700));
        }
        home = home.canonicalize().unwrap_or(home);
        // 手动按需模型 + 严格组件口径(2026-12-24 用户指令): 只使用下载的 adb 组件,
        // 不调用本机自带的 SDK/PATH adb(版本不可控, 路径含空格等环境差异易翻车)。
        // 未安装 → 拦下并指引到投屏页组件区。
        let path = Self::component_adb_binary(data_dir);
        let Some(path) = path else {
            let spec = crate::phone_mirror::component_store::adb_tool_spec();
            if spec.sha256 == "pending" {
                return Err(format!(
                    "共享组件尚未支持当前平台({}): 请安装 Android SDK Platform-Tools 后重试",
                    spec.platform
                ));
            }
            return Err(
                "未安装「Android ADB 工具」组件：点击功能入口（如设置无线配对），按提示下载后即可使用".into(),
            );
        };
        Ok(Self {
            path,
            user_home: home,
            port: configured_adb_port(),
        })
    }

    /// 组件目录中已就绪的 adb 可执行(mac=下载的组件文件本体, windows=zip 解包出的 adb.exe)。
    /// 注意 unix 组件文件名是规格里的 adb-macos-*: 旧代码此处曾按 "adb" 找文件,
    /// 名字从不匹配, 靠 download_component 的已落盘短路掩盖(2026-12-24 深检修正)。
    pub(crate) fn component_adb_binary(data_dir: &Path) -> Option<std::path::PathBuf> {
        if cfg!(target_os = "windows") {
            let dir = data_dir.join("phone-mirror").join("components").join("android-tools");
            let binary = dir.join("adb.exe");
            return binary.is_file().then_some(binary);
        }
        let spec = crate::phone_mirror::component_store::adb_tool_spec();
        if spec.sha256 == "pending" {
            return None;
        }
        let path = crate::phone_mirror::component_store::component_dir(data_dir, spec.platform)
            .join(spec.file);
        path.is_file().then_some(path)
    }

    /// 从组件仓库安装 ADB(仅组件区下载命令调用)。阻塞下载+落盘校验;
    /// macOS 单文件直接 chmod, Windows zip 三件套经系统 tar 解压(adb.exe 必须与
    /// AdbWin 两个运行库同目录)。
    pub(crate) fn install_adb_component(data_dir: &Path) -> Result<(), String> {
        use super::component_store;
        let spec = component_store::adb_tool_spec();
        if spec.sha256 == "pending" {
            return Err(format!(
                "共享组件尚未支持当前平台({}): 请安装 Android SDK Platform-Tools 后重试",
                spec.platform
            ));
        }
        component_store::download_component(data_dir, &spec, &|_| {}, &|| false)?;
        let dir = component_store::component_dir(data_dir, spec.platform);
        if cfg!(target_os = "windows") {
            let status = std::process::Command::new("C:\\Windows\\System32\\tar.exe")
                .arg("-xf")
                .arg(component_store::component_path(data_dir, &spec))
                .current_dir(&dir)
                .status()
                .map_err(|error| format!("解压 ADB 组件失败: {error}"))?;
            if !status.success() {
                return Err(format!("解压 ADB 组件失败(tar 退出码 {:?})", status.code()));
            }
        } else {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let p = component_store::component_path(data_dir, &spec);
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755))
                    .map_err(|error| format!("设置 ADB 执行权限失败: {error}"))?;
            }
        }
        Self::component_adb_binary(data_dir)
            .map(|_| ())
            .ok_or_else(|| "ADB 组件安装状态异常，请重试".into())
    }

pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    pub(crate) fn start_server(&self) -> Result<(), String> {
        let output = self.run(&["start-server"], Duration::from_secs(10))?;
        let combined = format!("{}\n{}", output.stdout, output.stderr);
        if output.success || combined.contains("daemon started successfully") {
            Ok(())
        } else {
            Err(classify_failure(&combined))
        }
    }

    pub(crate) fn stop_server(&self) {
        let _ = self.run(&["kill-server"], Duration::from_secs(5));
    }

    pub(crate) fn inventory(&self) -> MirrorInventory {
        let mut inventory = MirrorInventory {
            available: true,
            adb_path: Some(self.path.display().to_string()),
            adb_error: None,
            scrcpy_available: true,
            devices: Vec::new(),
            wireless_services: Vec::new(),
            providers: Vec::new(),
            scanning: false,
        };
        if let Err(error) = self.start_server() {
            inventory.available = false;
            inventory.adb_error = Some(error);
            return inventory;
        }
        match self.output(&["devices", "-l"], DEVICE_TIMEOUT) {
            Ok(devices) => {
                inventory.devices = parse_devices(&devices);
                self.enrich_device_names(&mut inventory.devices);
            }
            Err(error) => inventory.adb_error = Some(error),
        }
        inventory.wireless_services = self
            .output(&["mdns", "services"], Duration::from_secs(5))
            .map(|text| parse_wireless_services(&text))
            .unwrap_or_default();
        inventory
    }

    fn enrich_device_names(&self, devices: &mut [MirrorDevice]) {
        for device in devices.iter_mut().filter(|device| device.status == "ready") {
            let Ok(properties) =
                self.output(&["-s", &device.serial, "shell", "getprop"], DEVICE_TIMEOUT)
            else {
                continue;
            };
            let model = android_model_code(&properties).unwrap_or_else(|| device.model.clone());
            device.model = model.clone();
            if let Some(name) = android_display_name(&properties, &model) {
                device.name = name;
            }
            device.system_version = android_system_version(&properties);
        }
    }

    pub(crate) fn get_state(&self, serial: &str) -> Result<String, String> {
        let output = self.output(&["-s", serial, "get-state"], DEVICE_TIMEOUT)?;
        let state = output.trim().to_string();
        if state == "device" {
            Ok(state)
        } else {
            // 与 parse_devices 的设备列表文案同口径(遍4缓办): unauthorized/offline
            // 给可行动指引, 其余状态保留原始状态值
            match state.as_str() {
                "unauthorized" => Err("请在手机上允许这台电脑进行 USB 调试".to_string()),
                "offline" => Err("设备已离线，请重新连接".to_string()),
                _ => Err(format!("设备状态不是 device，当前为 {state}")),
            }
        }
    }

    pub(crate) fn wireless_services(&self) -> Result<Vec<WirelessService>, String> {
        self.start_server()?;
        self.output(&["mdns", "services"], Duration::from_secs(4))
            .map(|text| parse_wireless_services(&text))
    }

    pub(crate) fn pair(&self, address: &str, code: &str) -> Result<(), String> {
        // 入口校验(2026-12-23 深挖 P3: 与 model.rs validate_pair_code 口径对齐)
        if !code.chars().all(|c| c.is_ascii_digit()) || code.len() != 6 {
            return Err("配对码必须是 6 位数字".into());
        }
        validate_private_address(address)?;
        let output = self
            .run(&["pair", address, code], PAIR_TIMEOUT)
            .map_err(|error| classify_failure(&error))?;
        let combined = format!("{}\n{}", output.stdout, output.stderr);
        if combined.contains("Successfully paired") {
            Ok(())
        } else {
            Err(classify_failure(&combined))
        }
    }

    pub(crate) fn connect(&self, address: &str) -> Result<String, String> {
        validate_private_address(address)?;
        let output = self.run(&["connect", address], CONNECT_TIMEOUT)?;
        let combined = format!("{}\n{}", output.stdout, output.stderr);
        if !output.success
            && !combined.contains("connected to")
            && !combined.contains("already connected")
        {
            return Err(classify_failure(&combined));
        }
        let addr = validate_private_address(address)?;
        let mut candidates = vec![address.to_string(), addr.to_string()];
        if let Ok(services) = self.output(&["mdns", "services"], Duration::from_secs(4)) {
            for service in parse_wireless_services(&services) {
                if service.kind == "connect"
                    && validate_private_address(&service.address)
                        .is_ok_and(|socket| socket.ip() == addr.ip())
                {
                    candidates.push(service.address);
                    candidates.push(format!(
                        "{}._adb-tls-connect._tcp",
                        service.name.trim_end_matches('.')
                    ));
                }
            }
        }
        candidates.sort();
        candidates.dedup();
        for _ in 0..8 {
            for candidate in &candidates {
                if self.get_state(candidate).is_ok() {
                    return Ok(candidate.clone());
                }
            }
            thread::sleep(Duration::from_millis(250));
        }
        Err("设备已接受连接，但尚未进入可用状态。请保持无线调试开启后重试".into())
    }

    pub(crate) fn disconnect(&self, address: &str) -> Result<(), String> {
        validate_private_address(address)?;
        let output = self.run(&["disconnect", address], CONNECT_TIMEOUT)?;
        let combined = format!("{}\n{}", output.stdout, output.stderr);
        if combined.contains("disconnected") || combined.contains("not found") {
            Ok(())
        } else {
            Err(classify_failure(&combined))
        }
    }

    pub(crate) fn push(&self, serial: &str, host: &Path, remote: &str) -> Result<(), String> {
        let host = host
            .to_str()
            .ok_or_else(|| "scrcpy-server 本地路径无效".to_string())?;
        let output = self.run(
            &["-s", serial, "push", host, remote],
            Duration::from_secs(20),
        )?;
        if output.success
            || output.stdout.contains("1 file pushed")
            || output.stdout.contains("pushed")
        {
            Ok(())
        } else {
            Err(classify_failure(&format!(
                "{}\n{}",
                output.stdout, output.stderr
            )))
        }
    }

    pub(crate) fn forward(&self, serial: &str, remote: &str) -> Result<u16, String> {
        let output = self.run(&["-s", serial, "forward", "tcp:0", remote], DEVICE_TIMEOUT)?;
        let port = output
            .stdout
            .trim()
            .parse::<u16>()
            .map_err(|_| "ADB 未返回有效转发端口".to_string())?;
        if output.success {
            Ok(port)
        } else {
            Err(classify_failure(&format!(
                "{}\n{}",
                output.stdout, output.stderr
            )))
        }
    }

    pub(crate) fn remove_forward(&self, serial: &str, port: u16) {
        let local = format!("tcp:{port}");
        let _ = self.run(
            &["-s", serial, "forward", "--remove", &local],
            Duration::from_secs(5),
        );
    }

    pub(crate) fn remove_remote(&self, serial: &str, remote: &str) {
        let _ = self.run(
            &["-s", serial, "shell", "rm", "-f", remote],
            Duration::from_secs(5),
        );
    }

    pub(crate) fn capture_shell_command(&self) -> Command {
        self.command()
    }

    fn output(&self, args: &[&str], timeout: Duration) -> Result<String, String> {
        let output = self.run(args, timeout)?;
        if output.success || !output.stdout.trim().is_empty() {
            Ok(output.stdout)
        } else {
            Err(classify_failure(&format!(
                "{}\n{}",
                output.stdout, output.stderr
            )))
        }
    }

    fn run(&self, args: &[&str], timeout: Duration) -> Result<CommandOutput, String> {
        let mut command = self.command();
        command.args(args);
        run_with_timeout(command, timeout, "ADB 命令等待超时，请检查手机与电脑的连接")
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.path);
        command
            .arg("-P")
            .arg(self.port.to_string())
            .env("ANDROID_USER_HOME", &self.user_home)
            .env("ADB_MDNS_OPENSCREEN", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        command.env("HOME", &self.user_home);
        command
    }
}

fn configured_adb_port() -> u16 {
    std::env::var("ADB_SERVER_PORT")
        .ok()
        .and_then(|value| value.trim().parse::<u16>().ok())
        .filter(|port| *port > 0)
        .unwrap_or(DEFAULT_ADB_SERVER_PORT)
}




pub(crate) fn parse_devices(text: &str) -> Vec<MirrorDevice> {
    let mut devices = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("List of devices") || line.starts_with('*') {
            continue;
        }
        let mut columns = line.split_whitespace();
        let Some(serial) = columns.next() else {
            continue;
        };
        // 对齐 harmony 口径: 拒绝以'-'开头(参数解析歧义)与超长(256) serial
        if serial.starts_with('-') || serial.len() > 256 {
            continue;
        }
        let Some(state) = columns.next() else {
            continue;
        };
        let mut model = String::new();
        for column in columns {
            if let Some(value) = column.strip_prefix("model:") {
                model = value.replace('_', " ");
            }
        }
        let (status, detail) = match state {
            "device" => ("ready", None),
            "unauthorized" => (
                "unauthorized",
                Some("请在手机上允许这台电脑进行 USB 调试".to_string()),
            ),
            "offline" => ("offline", Some("设备已离线，请重新连接".to_string())),
            _ => ("unavailable", Some(format!("设备状态: {state}"))),
        };
        let wireless = serial.contains(':') && !serial.starts_with("emulator-");
        let name = if model.is_empty() {
            "Android 手机".to_string()
        } else {
            model.clone()
        };
        devices.push(MirrorDevice {
            serial: serial.to_string(),
            name,
            model,
            system_version: None,
            platform: "android".into(),
            transport: if wireless {
                "adb-wireless".into()
            } else {
                "usb".into()
            },
            status: status.into(),
            detail,
        });
    }
    devices
}

fn android_display_name(properties: &str, fallback_model: &str) -> Option<String> {
    if let Some(marketing) = [
        "ro.product.marketname",
        "ro.product.odm.marketname",
        "ro.product.vendor.marketname",
    ]
    .into_iter()
    .find_map(|key| getprop_value(properties, key))
    {
        return Some(marketing);
    }
    let model =
        getprop_value(properties, "ro.product.model").or_else(|| clean_device_name(fallback_model));
    let brand = getprop_value(properties, "ro.product.brand");
    match (brand, model) {
        (Some(brand), Some(model))
            if !model
                .to_ascii_lowercase()
                .starts_with(&brand.to_ascii_lowercase()) =>
        {
            clean_device_name(&format!("{brand} {model}"))
        }
        (_, model) => model,
    }
}

fn android_model_code(properties: &str) -> Option<String> {
    getprop_value(properties, "ro.product.model")
}

fn android_system_version(properties: &str) -> Option<String> {
    let version = getprop_value(properties, "ro.build.version.release_or_codename")
        .or_else(|| getprop_value(properties, "ro.build.version.release"))?;
    if version.to_ascii_lowercase().starts_with("android ") {
        Some(version)
    } else {
        Some(format!("Android {version}"))
    }
}

fn getprop_value(properties: &str, key: &str) -> Option<String> {
    let prefix = format!("[{key}]: [");
    properties.lines().find_map(|line| {
        let value = line.trim().strip_prefix(&prefix)?.strip_suffix(']')?;
        clean_device_name(value)
    })
}

fn clean_device_name(value: &str) -> Option<String> {
    let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let value = value
        .chars()
        .filter(|character| !character.is_control())
        .take(80)
        .collect::<String>();
    (!value.is_empty()
        && !matches!(
            value.to_ascii_lowercase().as_str(),
            "unknown" | "null" | "undefined"
        ))
    .then_some(value)
}

pub(crate) fn parse_wireless_services(text: &str) -> Vec<WirelessService> {
    let mut services = Vec::new();
    for line in text.lines() {
        let columns: Vec<_> = line.split_whitespace().collect();
        if columns.len() != 3 || validate_private_address(columns[2]).is_err() {
            continue;
        }
        let kind = match columns[1].trim_end_matches('.') {
            "_adb-tls-pairing._tcp" => "pairing",
            "_adb-tls-connect._tcp" => "connect",
            _ => continue,
        };
        let service = WirelessService {
            name: columns[0].trim_end_matches('.').to_string(),
            address: columns[2].to_string(),
            kind: kind.into(),
        };
        if !services.iter().any(|existing: &WirelessService| {
            existing.address == service.address && existing.kind == service.kind
        }) {
            services.push(service);
        }
    }
    services.sort_by(|left, right| {
        (&left.address, &left.kind, &left.name).cmp(&(&right.address, &right.kind, &right.name))
    });
    services
}

fn classify_failure(raw: &str) -> String {
    let text = raw.to_ascii_lowercase();
    let guidance = if text.contains("connection refused") {
        "手机拒绝了连接，请重新打开无线调试入口后重试"
    } else if text.contains("no route to host") || text.contains("network is unreachable") {
        "无法访问手机，请确认电脑与手机处于同一局域网"
    } else if text.contains("wrong password") || text.contains("authentication failed") {
        "配对码校验失败，请使用手机当前显示的 6 位配对码"
    } else if text.contains("timed out") || text.contains("timeout") {
        "等待手机响应超时，请保持无线调试或授权页面打开"
    } else if text.contains("unauthorized") {
        "手机尚未授权这台电脑，请查看手机上的调试授权弹窗"
    } else if text.contains("address already in use") {
        "ADB 独立端口被占用，请关闭其他调试工具后重试"
    } else {
        "ADB 未能完成操作，请保持手机解锁并检查调试授权"
    };
    format!("{guidance}\nadb 原始输出: {}", brief_raw(raw))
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
    use std::time::Instant;

    #[test]
    fn devices_parser_keeps_status_model_and_transport() {
        let devices = parse_devices(
            "List of devices attached\n\
             usb-phone device model:Pixel_8 transport_id:1\n\
             192.168.1.2:4001 device model:Mi_13 transport_id:2\n\
             pending unauthorized usb:1 transport_id:3\n",
        );
        assert_eq!(devices.len(), 3);
        assert_eq!(devices[0].name, "Pixel 8");
        assert_eq!(devices[0].transport, "usb");
        assert_eq!(devices[1].transport, "adb-wireless");
        assert_eq!(devices[2].status, "unauthorized");
    }

    #[test]
    fn android_display_name_prefers_marketing_name_and_keeps_model_fallback() {
        let properties = "[ro.product.marketname]: [Xiaomi 17 Pro Max]\n\
                          [ro.product.model]: [2509FPN0BC]\n\
                          [ro.product.brand]: [Xiaomi]\n\
                          [ro.build.version.release]: [16]\n";
        assert_eq!(
            android_display_name(properties, "2509FPN0BC").as_deref(),
            Some("Xiaomi 17 Pro Max")
        );
        assert_eq!(
            android_system_version(properties).as_deref(),
            Some("Android 16")
        );
        let fallback = "[ro.product.model]: [2509FPN0BC]\n\
                        [ro.product.brand]: [Xiaomi]\n";
        assert_eq!(
            android_display_name(fallback, "2509FPN0BC").as_deref(),
            Some("Xiaomi 2509FPN0BC")
        );
        assert_eq!(
            getprop_value("[ro.product.marketname]: [  ]", "ro.product.marketname"),
            None
        );
    }

    #[test]
    fn wireless_parser_rejects_public_and_malformed_entries() {
        let services = parse_wireless_services(
            "phone _adb-tls-pairing._tcp. 192.168.1.2:37129\n\
             phone _adb-tls-connect._tcp 192.168.1.2:40517\n\
             public _adb-tls-connect._tcp 8.8.8.8:40517\n\
             duplicate _adb-tls-connect._tcp 192.168.1.2:40517\n",
        );
        assert_eq!(services.len(), 2);
        assert!(services.iter().any(|service| service.kind == "pairing"));
        assert!(services.iter().any(|service| service.kind == "connect"));
    }

    #[cfg(unix)]
    #[test]
    fn command_runner_preserves_output_from_nonzero_exit() {
        let mut command = Command::new("sh");
        command
            .args(["-c", "printf 'Successfully paired'; exit 7"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output =
            run_with_timeout(command, Duration::from_secs(2), "timeout").expect("command output");
        assert!(!output.success);
        assert_eq!(output.stdout, "Successfully paired");
    }

    #[cfg(unix)]
    #[test]
    fn command_runner_kills_timed_out_process() {
        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 5"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let started = Instant::now();
        let error = run_with_timeout(command, Duration::from_millis(100), "ADB 命令等待超时")
            .expect_err("timeout");
        assert!(error.contains("超时"));
        assert!(started.elapsed() < Duration::from_secs(8));
    }

    #[cfg(unix)]
    #[test]
    fn inventory_runs_fixture_adb_with_private_environment() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::{SystemTime, UNIX_EPOCH};

        let root = std::env::temp_dir().join(format!(
            "ccflash-adb-fixture-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("fixture root");
        let adb = root.join("adb");
        std::fs::write(
            &adb,
            r#"#!/bin/sh
case "$*" in
  *"start-server"*) echo "daemon started successfully" ;;
  *"devices -l"*) printf 'List of devices attached\nfixture-phone device model:Fallback_Model transport_id:1\n' ;;
  *"shell getprop"*) printf '[ro.product.marketname]: [Fixture Pro]\n[ro.product.model]: [Fixture_Phone]\n[ro.product.brand]: [Fixture]\n[ro.build.version.release]: [15]\n' ;;
  *"mdns services"*) printf 'fixture _adb-tls-pairing._tcp 192.168.1.8:37129\n' ;;
  *) exit 1 ;;
esac
"#,
        )
        .expect("fixture adb");
        std::fs::set_permissions(&adb, std::fs::Permissions::from_mode(0o700))
            .expect("fixture permissions");
        let runtime = AdbRuntime {
            path: adb,
            user_home: root.join("home"),
            port: DEFAULT_ADB_SERVER_PORT,
        };
        let inventory = runtime.inventory();
        assert!(inventory.available);
        assert_eq!(inventory.devices.len(), 1);
        assert_eq!(inventory.devices[0].name, "Fixture Pro");
        assert_eq!(inventory.devices[0].model, "Fixture_Phone");
        assert_eq!(
            inventory.devices[0].system_version.as_deref(),
            Some("Android 15")
        );
        assert_eq!(inventory.wireless_services.len(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[ignore = "requires a connected Android device in CCFLASH_ANDROID_SERIAL"]
    fn live_android_inventory_prefers_the_system_device_name() {
        let serial =
            std::env::var("CCFLASH_ANDROID_SERIAL").expect("CCFLASH_ANDROID_SERIAL is required");
        let root =
            std::env::temp_dir().join(format!("ccflash-adb-name-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("test directory");
        let adb = AdbRuntime::discover(&root).expect("discover adb");
        let inventory = adb.inventory();
        let device = inventory
            .devices
            .iter()
            .find(|device| device.serial == serial)
            .expect("connected Android device");
        let properties = adb
            .output(&["-s", &serial, "shell", "getprop"], DEVICE_TIMEOUT)
            .expect("read Android properties");
        let expected =
            android_display_name(&properties, &device.model).expect("friendly Android device name");
        assert_eq!(device.name, expected);
        assert_ne!(device.name, device.serial);
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(all(test, feature = "phone-mirror", not(target_os = "android")))]
mod adb_component_tests {
    use super::*;

    /// ADB 组件下载端到端(#[ignore]: 需网络, 手动跑):
    ///   cargo test -p wlan-flash-transfer-tauri --lib adb_component_downloads_and_runs -- --ignored --nocapture
    /// 覆盖: 手动安装(组件区下载命令路径) → sha256 校验 → chmod → adb --version 可执行。
    #[test]
    #[ignore]
    fn adb_component_downloads_and_runs() {
        let dir = std::env::temp_dir().join(format!("ccflash-adb-comp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        // 进度汇点可见性断言(A 档): 下载开始与完成都应触发全局汇点
        let ticks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ticks_clone = std::sync::Arc::clone(&ticks);
        crate::phone_mirror::component_store::set_component_progress_sink(
            std::sync::Arc::new(move |_label, received, total| {
                ticks_clone.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                assert!(received <= total, "进度不得超过总量");
                if received >= total {
                    println!("组件下载完成通知已触发");
                }
            }),
        );
        // 手动按需模型: 安装走 install_adb_component(组件区命令路径),
        // 安装前 component_adb_binary 必须为 None(缺组件=功能不可用)。
        assert!(AdbRuntime::component_adb_binary(&dir).is_none(), "未安装时不应有组件 adb");
        AdbRuntime::install_adb_component(&dir).expect("安装 adb 组件");
        let path = AdbRuntime::component_adb_binary(&dir).expect("安装后组件 adb 应就绪");
        assert!(ticks.load(std::sync::atomic::Ordering::Relaxed) >= 2, "进度汇点应至少触发(轮询+完成)");
        assert!(path.is_file(), "adb 应落盘: {path:?}");
        let out = std::process::Command::new(&path)
            .arg("version")
            .output()
            .expect("运行 adb");
        assert!(out.status.success(), "adb --version 应成功");
        let stdout = String::from_utf8_lossy(&out.stdout);
        println!("adb --version → {}", stdout.trim());
        assert!(stdout.contains("Android Debug Bridge"), "输出应含版本标识");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 手动按需模型口径(2026-12-24): require_components 对"系统已装或已下载"
    /// 放行, 对缺失组拦截并给出组件区指引 —— 依赖链(扫描/连接/投屏)都经此语义。
    #[test]
    fn require_components_blocks_missing_and_admits_present() {
        let dir = std::env::temp_dir().join(format!("ccflash-req-comp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let spec = crate::phone_mirror::component_store::adb_tool_spec();
        if spec.sha256 == "pending" {
            let _ = std::fs::remove_dir_all(&dir);
            return; // 当前平台未产包: require 不做下载语义断言(仅产包平台)
        }
        let err = crate::phone_mirror::component_store::require_components(&dir, &[spec.clone()])
            .expect_err("缺组件必须报错");
        assert!(err.contains("按提示下载"), "错误应含功能入口指引: {err}");
        assert!(err.contains(spec.label), "错误应点名组件: {err}");
        // 落盘同尺寸文件 = 已安装(快速判存口径与 is_present 一致)
        let path = crate::phone_mirror::component_store::component_path(&dir, &spec);
        std::fs::create_dir_all(path.parent().expect("component dir")).unwrap();
        std::fs::write(&path, vec![0u8; spec.size as usize]).unwrap();
        crate::phone_mirror::component_store::require_components(&dir, &[spec])
            .expect("已落盘组件应放行");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
