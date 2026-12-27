use serde_json::{json, Value};

use super::input::InputEvent;

fn main_window_only(window: &tauri::WebviewWindow) -> Result<(), Value> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err(json!({
            "ok": false,
            "code": "forbidden-window",
            "error": "手机投屏命令仅允许主窗口调用"
        }))
    }
}

#[cfg(all(feature = "phone-mirror", desktop))]
fn valid_android_pairing_input(platform: &str, code: &str) -> bool {
    platform == "android"
        && ((code.len() == 32 && code.bytes().all(|byte| byte.is_ascii_hexdigit()))
            || super::model::validate_pair_code(code).is_ok())
}

/// 前端 WebRTC getStats() 解码反馈校验：解码/丢帧数不应超过接收数（留 16 帧乱序余量）。
#[cfg(all(feature = "phone-mirror", desktop))]
fn validate_decode_telemetry(
    frames_received: u64,
    frames_decoded: u64,
    frames_dropped: u64,
    bytes_received: u64,
    network: NetworkTelemetry,
) -> Result<super::model::DecodeTelemetry, String> {
    const FRAME_SLACK: u64 = 16;
    const MAX_BYTES: u64 = 1 << 42;
    if frames_decoded > frames_received.saturating_add(FRAME_SLACK) {
        return Err("解码帧数超过接收帧数".into());
    }
    if frames_dropped > frames_received.saturating_add(FRAME_SLACK) {
        return Err("丢帧数超过接收帧数".into());
    }
    if bytes_received > MAX_BYTES {
        return Err("接收字节数超出范围".into());
    }
    let NetworkTelemetry {
        packets_received,
        packets_lost,
        freezes,
        freeze_ms,
        rtt_ms,
    } = network;
    Ok(super::model::DecodeTelemetry {
        frames_received,
        frames_decoded,
        frames_dropped,
        bytes_received,
        packets_received,
        packets_lost,
        freezes,
        freeze_ms,
        rtt_ms,
    })
}

/// getStats 网络层字段(浏览器不支持的字段前端送 0)。只做上界 sanity:
/// 丢包数允许远大于接收数(弱网几乎全丢是合法样本), 不能用"丢包 ≤ 接收"校验。
#[cfg(all(feature = "phone-mirror", desktop))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct NetworkTelemetry {
    packets_received: u64,
    packets_lost: u64,
    freezes: u64,
    freeze_ms: u64,
    rtt_ms: u32,
}

#[cfg(all(feature = "phone-mirror", desktop))]
fn validate_network_telemetry(
    packets_received: Option<u64>,
    packets_lost: Option<u64>,
    freezes: Option<u64>,
    freeze_ms: Option<u64>,
    rtt_ms: Option<u32>,
) -> Result<NetworkTelemetry, String> {
    const MAX_COUNTER: u64 = 1 << 40;
    const MAX_RTT_MS: u32 = 60_000;
    let resolve = |value: Option<u64>, name: &str| -> Result<u64, String> {
        let value = value.unwrap_or(0);
        if value > MAX_COUNTER {
            return Err(format!("{name}超出范围"));
        }
        Ok(value)
    };
    let rtt_ms = rtt_ms.unwrap_or(0);
    if rtt_ms > MAX_RTT_MS {
        return Err("往返时延超出范围".into());
    }
    Ok(NetworkTelemetry {
        packets_received: resolve(packets_received, "接收包数")?,
        packets_lost: resolve(packets_lost, "丢包数")?,
        freezes: resolve(freezes, "卡顿次数")?,
        freeze_ms: resolve(freeze_ms, "卡顿时长")?,
        rtt_ms,
    })
}

#[cfg(desktop)]
fn desktop_only() -> Result<(), Value> {
    Ok(())
}

#[cfg(not(desktop))]
fn desktop_only() -> Result<(), Value> {
    Err(json!({
        "ok": false,
        "available": false,
        "code": "desktop-only",
        "error": "手机投屏仅在桌面应用中可用"
    }))
}

#[cfg(not(all(feature = "phone-mirror", desktop)))]
fn unavailable() -> Value {
    json!({
        "ok": false,
        "available": false,
        "code": "feature-unavailable",
        "error": "当前构建未启用手机投屏能力"
    })
}

#[cfg(all(feature = "phone-mirror", desktop))]
fn app_data_dir(app: &tauri::AppHandle) -> Result<std::path::PathBuf, Value> {
    use tauri::Manager;
    app.path().app_data_dir().map_err(|error| {
        json!({
            "ok": false,
            "code": "data-dir-unavailable",
            "error": format!("无法定位应用数据目录: {error}")
        })
    })
}

#[cfg(all(feature = "phone-mirror", desktop))]
async fn blocking<T, F>(work: F) -> Result<T, Value>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| {
            json!({
                "ok": false,
                "code": "task-failed",
                "error": format!("手机投屏后台任务失败: {error}")
            })
        })?
        .map_err(|error| {
            json!({
                "ok": false,
                "available": true,
                "code": "phone-mirror-failed",
                "error": error
            })
        })
}

#[tauri::command]
pub async fn phone_mirror_scan_cmd(window: tauri::WebviewWindow, app: tauri::AppHandle) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "phone-mirror", desktop))]
    {
        let Ok(dir) = app_data_dir(&app) else {
            return json!({
                "ok": false,
                "available": false,
                "code": "data-dir-unavailable",
                "error": "无法定位应用数据目录"
            });
        };
        let inventory = match blocking(move || super::manager::scan(&dir)).await {
            Ok(inventory) => inventory,
            Err(error) => return error,
        };
        json!({
            "ok": true,
            "available": inventory.available,
            "inventory": inventory
        })
    }
    #[cfg(not(all(feature = "phone-mirror", desktop)))]
    {
        let _ = app;
        unavailable()
    }
}

#[tauri::command]
pub async fn phone_mirror_android_mdns_cmd(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "phone-mirror", desktop))]
    {
        let Ok(dir) = app_data_dir(&app) else {
            return json!({ "ok": false, "code": "data-dir-unavailable", "error": "无法定位应用数据目录" });
        };
        match blocking(move || super::manager::android_wireless_services(&dir)).await {
            Ok(services) => json!({ "ok": true, "available": true, "services": services }),
            Err(error) => error,
        }
    }
    #[cfg(not(all(feature = "phone-mirror", desktop)))]
    {
        let _ = app;
        unavailable()
    }
}

#[tauri::command]
pub async fn phone_mirror_pair_cmd(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    platform: Option<String>,
    address: String,
    code: String,
    connect_address: Option<String>,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "phone-mirror", desktop))]
    {
        let platform = platform.unwrap_or_else(|| "android".into());
        if !valid_android_pairing_input(&platform, &code) {
            return json!({
                "ok": false,
                "available": true,
                "code": "pair-code-invalid",
                "error": "请输入手机显示的 6 位配对码，或重新扫描二维码"
            });
        }
        let Ok(dir) = app_data_dir(&app) else {
            return json!({ "ok": false, "code": "data-dir-unavailable", "error": "无法定位应用数据目录" });
        };
        match blocking(move || {
            super::manager::pair(&dir, &platform, &address, &code, connect_address.as_deref())
        })
        .await
        {
            Ok(result) => result,
            Err(error) => error,
        }
    }
    #[cfg(not(all(feature = "phone-mirror", desktop)))]
    {
        let _ = (app, platform, address, code, connect_address);
        unavailable()
    }
}

#[cfg(all(test, feature = "phone-mirror", desktop))]
mod tests {
    use super::*;

    #[test]
    fn android_pairing_accepts_code_or_qr_secret() {
        assert!(valid_android_pairing_input("android", "123456"));
        assert!(valid_android_pairing_input(
            "android",
            "0123456789abcdef0123456789abcdef"
        ));
        assert!(!valid_android_pairing_input("android", "12345"));
        assert!(!valid_android_pairing_input("android", "zzzzzz"));
        assert!(!valid_android_pairing_input("harmony", "123456"));
    }

    #[test]
    fn decode_telemetry_validation_rejects_impossible_reports() {
        let none = NetworkTelemetry::default();
        assert!(validate_decode_telemetry(120, 120, 0, 900_000, none).is_ok());
        assert!(validate_decode_telemetry(120, 136, 0, 900_000, none).is_ok());
        assert!(validate_decode_telemetry(120, 137, 0, 900_000, none).is_err());
        assert!(validate_decode_telemetry(120, 118, 2, 900_000, none).is_ok());
        assert!(validate_decode_telemetry(120, 118, 136, 900_000, none).is_ok());
        assert!(validate_decode_telemetry(120, 118, 137, 900_000, none).is_err());
        assert!(validate_decode_telemetry(0, 0, 0, 1 << 42, none).is_ok());
        assert!(validate_decode_telemetry(0, 0, 0, (1 << 42) + 1, none).is_err());
        // 极大值不能因加法溢出绕过校验
        assert!(validate_decode_telemetry(u64::MAX, u64::MAX, u64::MAX, 0, none).is_ok());
    }

    /// 网络层字段: 缺省(旧前端/浏览器不支持)视为 0=不可用; 丢包允许远大于接收;
    /// 只拦明显越界的计数与 RTT。
    #[test]
    fn network_telemetry_defaults_and_bounds() {
        let missing = validate_network_telemetry(None, None, None, None, None).unwrap();
        assert_eq!(missing, NetworkTelemetry::default());
        let report = validate_decode_telemetry(10, 10, 0, 1_000, missing).unwrap();
        assert_eq!(report.packets_lost, 0);
        assert_eq!(report.rtt_ms, 0);

        // 弱网几乎全丢: 接收 3 包丢 900 包是合法样本
        let lossy = validate_network_telemetry(Some(3), Some(900), Some(4), Some(12_000), Some(310)).unwrap();
        assert_eq!(lossy.packets_lost, 900);
        assert_eq!(lossy.rtt_ms, 310);

        assert!(validate_network_telemetry(Some(1 << 41), None, None, None, None).is_err());
        assert!(validate_network_telemetry(None, Some(1 << 41), None, None, None).is_err());
        assert!(validate_network_telemetry(None, None, Some(1 << 41), None, None).is_err());
        assert!(validate_network_telemetry(None, None, None, Some(1 << 41), None).is_err());
        assert!(validate_network_telemetry(None, None, None, None, Some(60_001)).is_err());
        assert!(validate_network_telemetry(None, None, None, None, Some(60_000)).is_ok());
    }

    /// 组件状态装配口径: pending 平台必须标 unsupported 且不给"已安装",
    /// 下载按钮 UI 据此隐藏(手动按需模型, 2026-12-24)。
    #[test]
    fn component_group_status_marks_pending_platform_unsupported() {
        let pending = super::super::component_store::HDC_WINDOWS;
        assert_eq!(pending.sha256, "pending");
        let value = component_group_status(
            std::path::Path::new("/tmp"),
            "hdc",
            "鸿蒙 HDC 工具",
            "测试组",
            vec![pending],
            false,
        );
        assert_eq!(value["supported"], false);
        assert_eq!(value["installed"], false);
        assert_eq!(value["missing"].as_array().map(|rows| rows.len()), Some(0));

        let shipped = vec![super::super::component_store::HARMONY_PACK];
        let value = component_group_status(
            std::path::Path::new("/tmp"),
            "harmony",
            "鸿蒙投屏组件",
            "测试组",
            shipped,
            true,
        );
        assert_eq!(value["supported"], true);
        assert_eq!(value["installed"], true);
        assert!(value["totalBytes"].as_u64().unwrap() > 0);
    }
}

#[tauri::command]
pub async fn phone_mirror_connect_cmd(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    platform: Option<String>,
    address: String,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "phone-mirror", desktop))]
    {
        let platform = platform.unwrap_or_else(|| "android".into());
        let Ok(dir) = app_data_dir(&app) else {
            return json!({ "ok": false, "code": "data-dir-unavailable", "error": "无法定位应用数据目录" });
        };
        match blocking(move || super::manager::connect(&dir, &platform, &address)).await {
            Ok(device) => json!({ "ok": true, "available": true, "device": device }),
            Err(error) => error,
        }
    }
    #[cfg(not(all(feature = "phone-mirror", desktop)))]
    {
        let _ = (app, platform, address);
        unavailable()
    }
}

#[tauri::command]
pub async fn phone_mirror_disconnect_cmd(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    platform: Option<String>,
    address: String,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "phone-mirror", desktop))]
    {
        let platform = platform.unwrap_or_else(|| "android".into());
        let Ok(dir) = app_data_dir(&app) else {
            return json!({ "ok": false, "code": "data-dir-unavailable", "error": "无法定位应用数据目录" });
        };
        match blocking(move || super::manager::disconnect(&dir, &platform, &address)).await {
            Ok(()) => json!({ "ok": true, "available": true }),
            Err(error) => error,
        }
    }
    #[cfg(not(all(feature = "phone-mirror", desktop)))]
    {
        let _ = (app, platform, address);
        unavailable()
    }
}

#[tauri::command]
pub async fn phone_mirror_start_cmd(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    platform: Option<String>,
    serial: String,
    quality: String,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "phone-mirror", desktop))]
    {
        let platform = platform.unwrap_or_else(|| "android".into());
        let Some(quality) = super::model::Quality::parse(&quality) else {
            return json!({
                "ok": false,
                "available": true,
                "code": "quality-invalid",
                "error": "画质模式无效"
            });
        };
        let Ok(dir) = app_data_dir(&app) else {
            return json!({ "ok": false, "code": "data-dir-unavailable", "error": "无法定位应用数据目录" });
        };
        let events: std::sync::Arc<dyn super::events::MirrorEventSink> =
            std::sync::Arc::new(app.clone());
        match blocking(move || super::manager::start(&dir, &platform, events, &serial, quality))
            .await
        {
            Ok(result) => json!({
                "ok": true,
                "available": true,
                "offer": result.offer,
                "session": result.snapshot
            }),
            Err(error) => error,
        }
    }
    #[cfg(not(all(feature = "phone-mirror", desktop)))]
    {
        let _ = (app, platform, serial, quality);
        unavailable()
    }
}

#[tauri::command]
pub fn phone_mirror_answer_cmd(
    window: tauri::WebviewWindow,
    session_id: String,
    sdp: String,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "phone-mirror", desktop))]
    {
        match super::manager::answer(&session_id, &sdp) {
            Ok(()) => json!({ "ok": true, "available": true }),
            Err(error) => json!({
                "ok": false,
                "available": true,
                "code": "answer-failed",
                "error": error
            }),
        }
    }
    #[cfg(not(all(feature = "phone-mirror", desktop)))]
    {
        let _ = (session_id, sdp);
        unavailable()
    }
}

#[tauri::command]
pub fn phone_mirror_input_cmd(
    window: tauri::WebviewWindow,
    session_id: String,
    event: InputEvent,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "phone-mirror", desktop))]
    {
        match super::manager::input(&session_id, event) {
            Ok(()) => json!({ "ok": true, "available": true }),
            Err(error) => json!({
                "ok": false,
                "available": true,
                "code": "input-failed",
                "error": error
            }),
        }
    }
    #[cfg(not(all(feature = "phone-mirror", desktop)))]
    {
        let _ = (session_id, event);
        unavailable()
    }
}

// 参数与前端 getStats 上报字段一一对应(平铺键名, 新增字段均为 Option 向后兼容),
// 不再包一层结构体: Tauri 命令参数即线格式, 平铺可直接对照 JS 载荷。
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub fn phone_mirror_telemetry_cmd(
    window: tauri::WebviewWindow,
    session_id: String,
    frames_received: u64,
    frames_decoded: u64,
    frames_dropped: u64,
    bytes_received: u64,
    // 网络层字段全部可选: 旧前端/不支持的浏览器不传也能上报(向后兼容)。
    packets_received: Option<u64>,
    packets_lost: Option<u64>,
    freezes: Option<u64>,
    freeze_ms: Option<u64>,
    rtt_ms: Option<u32>,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "phone-mirror", desktop))]
    {
        let report = match validate_network_telemetry(
            packets_received,
            packets_lost,
            freezes,
            freeze_ms,
            rtt_ms,
        )
        .and_then(|network| {
            validate_decode_telemetry(
                frames_received,
                frames_decoded,
                frames_dropped,
                bytes_received,
                network,
            )
        }) {
            Ok(report) => report,
            Err(error) => {
                return json!({
                    "ok": false,
                    "available": true,
                    "code": "telemetry-invalid",
                    "error": error
                })
            }
        };
        match super::manager::telemetry(&session_id, report) {
            Ok(()) => json!({ "ok": true, "available": true }),
            Err(error) => json!({
                "ok": false,
                "available": true,
                "code": "telemetry-failed",
                "error": error
            }),
        }
    }
    #[cfg(not(all(feature = "phone-mirror", desktop)))]
    {
        let _ = (
            session_id,
            frames_received,
            frames_decoded,
            frames_dropped,
            bytes_received,
            packets_received,
            packets_lost,
            freezes,
            freeze_ms,
            rtt_ms,
        );
        unavailable()
    }
}

#[tauri::command]
pub async fn phone_mirror_stop_cmd(
    window: tauri::WebviewWindow,
    session_id: Option<String>,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "phone-mirror", desktop))]
    {
        match blocking(move || super::manager::stop(session_id.as_deref())).await {
            Ok(snapshot) => json!({
                "ok": true,
                "available": true,
                "session": snapshot
            }),
            Err(error) => error,
        }
    }
    #[cfg(not(all(feature = "phone-mirror", desktop)))]
    {
        let _ = session_id;
        unavailable()
    }
}

#[tauri::command]
pub fn phone_mirror_diagnostics_cmd(
    window: tauri::WebviewWindow,
    session_id: Option<String>,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "phone-mirror", desktop))]
    {
        use tauri::Manager;
        let dir = match window.app_handle().path().app_data_dir() {
            Ok(dir) => dir,
            Err(error) => {
                return json!({ "ok": false, "error": format!("数据目录不可用: {error}") })
            }
        };
        let mut diagnostics = super::manager::diagnostics(session_id.as_deref());
        // 诊断增强(2026-12-24 用户指令): 附组件五组安装态 + 引擎/工具来源,
        // 让"缺什么/用的哪个 adb|hdc"一眼可查。
        diagnostics["components"] = Value::Array(component_groups(&dir));
        let engine_installed = crate::engine_pack::engine_available(&dir)
            && crate::engine_pack::engine_executable(&dir).is_some();
        let engine_installed_at = if engine_installed {
            std::fs::metadata(crate::engine_pack::engine_dir(&dir).join(format!(
                "installed-{}",
                env!("CARGO_PKG_VERSION")
            )))
            .ok()
            .map(|meta| chrono_or_std_date(&meta))
        } else {
            None
        };
        diagnostics["engine"] = json!({
            "installed": engine_installed,
            "installedAt": engine_installed_at,
            "version": env!("CARGO_PKG_VERSION"),
        });
        diagnostics["adbComponentPath"] = json!(super::adb::AdbRuntime::component_adb_binary(&dir)
            .map(|path| path.display().to_string()));
        #[cfg(target_os = "macos")]
        {
            diagnostics["hdcComponentPath"] = json!(super::harmony::component_hdc_binary(&dir)
                .map(|path| path.display().to_string()));
        }
        #[cfg(not(target_os = "macos"))]
        {
            diagnostics["hdcComponentPath"] = json!(null);
        }
        diagnostics
    }
    #[cfg(not(all(feature = "phone-mirror", desktop)))]
    {
        let _ = session_id;
        unavailable()
    }
}

/// 手机投屏会话摘要列表（远程设备页"手机"卡片; 多会话全量, 最新在前）。
#[tauri::command]
pub fn phone_mirror_session_cmd(window: tauri::WebviewWindow) -> Value {
    // 与本文件其余投屏命令同口径补 main_window_only(深检 P2-12): Tauri 自定义命令
    // 不受 capabilities ACL 约束, 任意窗口可调, 会话摘要不应暴露给外源窗口。
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    // 与同目录 scan_cmd 同参: manager 只在 desktop 编入, 安卓精简走 unavailable 兜底
    // (2026-12-22 android-check 实锤 E0433: 原 cfg(feature) 漏 desktop 维度)
    #[cfg(all(feature = "phone-mirror", desktop))]
    {
        serde_json::to_value(crate::phone_mirror::manager::session_summaries())
            .unwrap_or_else(|_| Value::Array(Default::default()))
    }
    #[cfg(not(all(feature = "phone-mirror", desktop)))]
    Value::Array(Default::default())
}

/// 组件区单组状态(手动按需下载模型, 2026-12-24): installed = 该组能力当前可用
/// (系统已装工具或组件已落盘), 下载按钮只在未安装且平台已产包时出现。
#[cfg(all(feature = "phone-mirror", desktop))]
fn chrono_or_std_date(meta: &std::fs::Metadata) -> String {
    use std::time::UNIX_EPOCH;
    let secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    civil_date_from_unix_days(secs.div_euclid(86_400))
}

/// UNIX 天数 → UTC 日期(Howard Hinnant civil_from_days 标准算法, 无 chrono 依赖)。
/// 诊断展示精度到日; 时区以 UTC 标注, 前端文案为"X 下载"。
fn civil_date_from_unix_days(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02} (UTC)", if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod date_tests {
    #[test]
    fn civil_date_known_values() {
        assert_eq!(super::civil_date_from_unix_days(0), "1970-01-01 (UTC)");
        // 2024-01-01(54 年: 19710 平日 + 13 闰日)与闰日 2024-02-29
        assert_eq!(super::civil_date_from_unix_days(19_723), "2024-01-01 (UTC)");
        assert_eq!(super::civil_date_from_unix_days(19_782), "2024-02-29 (UTC)");
        // 年末与跨年次日
        assert_eq!(super::civil_date_from_unix_days(20_818), "2026-12-31 (UTC)");
        assert_eq!(super::civil_date_from_unix_days(20_819), "2027-01-01 (UTC)");
        // 今日(2026-12-24 UTC)
        assert_eq!(super::civil_date_from_unix_days(20_811), "2026-12-24 (UTC)");
    }
}

#[cfg(all(feature = "phone-mirror", desktop))]
fn component_group_status(
    dir: &std::path::Path,
    id: &'static str,
    label: &'static str,
    description: &'static str,
    specs: Vec<super::component_store::ComponentSpec>,
    installed: bool,
) -> Value {
    let supported = specs.iter().all(|spec| spec.sha256 != "pending");
    // 安装日期(首个在位文件的 mtime): 用户可据此分辨"什么时候装进来的",
    // 自动下载时代(≤1.3.3.1)遗留的组件不再来源成谜。
    let installed_at = if installed {
        specs.iter().find_map(|spec| {
            let path = super::component_store::component_path(dir, spec);
            let meta = std::fs::metadata(path).ok()?;
            let date = chrono_or_std_date(&meta);
            Some(date)
        })
    } else {
        None
    };
    json!({
        "id": id,
        "label": label,
        "description": description,
        "installed": installed && supported,
        "supported": supported,
        "installedAt": installed_at,
        "missing": specs.iter().filter(|spec| spec.sha256 != "pending")
            .map(|spec| json!({"file": spec.file, "size": spec.size, "label": spec.label}))
            .collect::<Vec<_>>(),
        "totalBytes": specs.iter().map(|spec| spec.size).sum::<u64>(),
    })
}

/// 组件区状态清单装配(功能触发确认框与组件区共用同一数据源)。
#[cfg(all(feature = "phone-mirror", desktop))]
fn component_groups(dir: &std::path::Path) -> Vec<Value> {
    // 非 mac 平台 macos 组被 cfg 掉 → mut 未使用是预期(linux CI 实证)
    #[allow(unused_mut)]
    let mut groups = vec![
        component_group_status(
            dir,
            "engine",
            "共享能力包",
            "桌面共享与手机投屏画面的引擎进程（首用必装）",
            vec![crate::engine_pack::engine_spec()],
            crate::engine_pack::engine_available(dir)
                && crate::engine_pack::engine_executable(dir).is_some(),
        ),
        component_group_status(
            dir,
            "adb",
            "Android ADB 工具",
            "安卓设备扫描、无线调试、USB/无线投屏依赖",
            vec![super::component_store::adb_tool_spec()],
            super::adb::AdbRuntime::component_adb_binary(dir).is_some(),
        ),
    ];
    // 鸿蒙链路仅 macOS(harmony 模块 macos 门控): 非 mac 平台不展示该组
    #[cfg(target_os = "macos")]
    {
        groups.push(component_group_status(
            dir,
            "hdc",
            "鸿蒙 HDC 工具",
            "鸿蒙设备连接与投屏依赖",
            vec![super::component_store::hdc_tool_spec()],
            super::harmony::component_hdc_binary(dir).is_some(),
        ));
        groups.push(component_group_status(
            dir,
            "harmony",
            "鸿蒙投屏组件",
            "鸿蒙设备画面采集与解码（hosscrcpy + 视频桥 + unpack200）",
            super::component_store::harmony_specs(),
            super::component_store::missing_specs(dir, &super::component_store::harmony_specs())
                .is_empty(),
        ));
    }
    // iPhone 无线投屏组件(接收器 Apple Silicon 版): 非 mac/arm 平台 specs 为 pending
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    groups.push(component_group_status(
        dir,
        "airplay",
        "iPhone 无线投屏组件",
        "iPhone 无线投屏接收（AirPlay 接收器 + 视频桥）",
        super::component_store::airplay_specs(),
        super::component_store::missing_specs(dir, &super::component_store::airplay_specs())
            .is_empty(),
    ));
    groups
}

/// 组件区状态清单: 引擎能力包 / 安卓 ADB / 鸿蒙 HDC / 鸿蒙投屏 / iPhone 无线投屏。
#[tauri::command]
pub fn phone_mirror_components_cmd(window: tauri::WebviewWindow, app: tauri::AppHandle) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "phone-mirror", desktop))]
    {
        let Ok(dir) = app_data_dir(&app) else {
            return json!({
                "ok": false, "available": false,
                "code": "data-dir-unavailable", "error": "无法定位应用数据目录"
            });
        };
        json!({ "ok": true, "available": true, "groups": component_groups(&dir) })
    }
    #[cfg(not(all(feature = "phone-mirror", desktop)))]
    {
        let _ = app;
        unavailable()
    }
}

/// 功能触发式组件需求查询(2026-12-24 用户选定口径): 点功能被组件拦下时,
/// 前端据此弹确认框 —— 只列该功能缺的组件, 一键只装这些, 装完自动续做原操作。
#[tauri::command]
pub fn phone_mirror_feature_components_cmd(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    feature: String,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "phone-mirror", desktop))]
    {
        let Ok(dir) = app_data_dir(&app) else {
            return json!({
                "ok": false, "available": false,
                "code": "data-dir-unavailable", "error": "无法定位应用数据目录"
            });
        };
        // 功能 → 依赖组件组(单一事实来源; 与 manager/provider 的 check_components 链一致)
        let required: Vec<&str> = match feature.as_str() {
            "mirror-android" => vec!["engine", "adb"],
            "android-pair" => vec!["adb"],
            "harmony-connect" => vec!["hdc"],
            "mirror-harmony" => vec!["engine", "hdc", "harmony"],
            "mirror-ios" => vec!["engine"],
            "mirror-airplay" => vec!["engine", "airplay"],
            "share-desktop" => vec!["engine"],
            other => {
                return json!({
                    "ok": false, "code": "unknown-feature",
                    "error": format!("未知功能标识: {other}")
                })
            }
        };
        let all = component_groups(&dir);
        let requires: Vec<Value> = all
            .iter()
            .filter(|group| {
                required.contains(&group["id"].as_str().unwrap_or_default())
            })
            .cloned()
            .collect();
        let missing: Vec<Value> = requires
            .iter()
            .filter(|group| group["installed"] != json!(true))
            .cloned()
            .collect();
        let total_bytes: u64 = missing
            .iter()
            .map(|group| group["totalBytes"].as_u64().unwrap_or(0))
            .sum();
        json!({
            "ok": true,
            "requires": requires,
            "missing": missing,
            "totalBytes": total_bytes,
        })
    }
    #[cfg(not(all(feature = "phone-mirror", desktop)))]
    {
        let _ = (app, feature);
        unavailable()
    }
}

/// 组件区手动下载(id = 组件组 id): 阻塞安装, 进度经全局 component://progress 汇点
/// 透出; 完成后返回刷新后的组件清单。
#[tauri::command]
pub async fn phone_mirror_component_download_cmd(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    id: String,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "phone-mirror", desktop))]
    {
        let Ok(dir) = app_data_dir(&app) else {
            return json!({
                "ok": false, "available": false,
                "code": "data-dir-unavailable", "error": "无法定位应用数据目录"
            });
        };
        let outcome = blocking(move || match id.as_str() {
            "engine" => crate::engine_pack::install_engine(&dir),
            "adb" => super::adb::AdbRuntime::install_adb_component(&dir),
            #[cfg(target_os = "macos")]
            "hdc" => super::harmony::install_hdc_component(&dir),
            #[cfg(target_os = "macos")]
            "harmony" => {
                super::component_store::download_all(
                    &dir,
                    &super::component_store::missing_specs(
                        &dir,
                        &super::component_store::harmony_specs(),
                    ),
                    &|_, _| {},
                    &|| false,
                )
            }
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            "airplay" => {
                super::component_store::download_all(
                    &dir,
                    &super::component_store::missing_specs(
                        &dir,
                        &super::component_store::airplay_specs(),
                    ),
                    &|_, _| {},
                    &|| false,
                )
            }
            other => Err(format!("未知组件组: {other}")),
        })
        .await;
        if let Err(error) = outcome {
            return error;
        }
        // 下载完成: 回刷新状态(复用状态命令的装配, 省一次前端往返)
        let refreshed = phone_mirror_components_cmd(window, app);
        json!({ "ok": true, "available": true, "groups": refreshed.get("groups").cloned().unwrap_or(Value::Null) })
    }
    #[cfg(not(all(feature = "phone-mirror", desktop)))]
    {
        let _ = (app, id);
        unavailable()
    }
}
