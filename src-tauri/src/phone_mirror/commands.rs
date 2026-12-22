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
    Ok(super::model::DecodeTelemetry {
        frames_received,
        frames_decoded,
        frames_dropped,
        bytes_received,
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
        assert!(validate_decode_telemetry(120, 120, 0, 900_000).is_ok());
        assert!(validate_decode_telemetry(120, 136, 0, 900_000).is_ok());
        assert!(validate_decode_telemetry(120, 137, 0, 900_000).is_err());
        assert!(validate_decode_telemetry(120, 118, 2, 900_000).is_ok());
        assert!(validate_decode_telemetry(120, 118, 136, 900_000).is_ok());
        assert!(validate_decode_telemetry(120, 118, 137, 900_000).is_err());
        assert!(validate_decode_telemetry(0, 0, 0, 1 << 42).is_ok());
        assert!(validate_decode_telemetry(0, 0, 0, (1 << 42) + 1).is_err());
        // 极大值不能因加法溢出绕过校验
        assert!(validate_decode_telemetry(u64::MAX, u64::MAX, u64::MAX, 0).is_ok());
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

#[tauri::command]
pub fn phone_mirror_telemetry_cmd(
    window: tauri::WebviewWindow,
    session_id: String,
    frames_received: u64,
    frames_decoded: u64,
    frames_dropped: u64,
    bytes_received: u64,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "phone-mirror", desktop))]
    {
        let report = match validate_decode_telemetry(
            frames_received,
            frames_decoded,
            frames_dropped,
            bytes_received,
        ) {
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
        super::manager::diagnostics(session_id.as_deref())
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
