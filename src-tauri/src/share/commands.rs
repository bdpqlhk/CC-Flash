use serde_json::{json, Value};

fn main_window_only(window: &tauri::WebviewWindow) -> Result<(), Value> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err(json!({
            "ok": false,
            "code": "forbidden-window",
            "error": "共享桌面命令仅允许主窗口调用"
        }))
    }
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
        "error": "共享桌面仅在桌面应用中可用"
    }))
}

#[cfg(not(all(feature = "share-desktop", not(target_os = "android"))))]
fn unavailable() -> Value {
    json!({
        "ok": false,
        "available": false,
        "code": "feature-unavailable",
        "error": "当前构建未启用 share-desktop 能力"
    })
}

#[tauri::command]
pub async fn share_create_cmd(
    window: tauri::WebviewWindow,
    source: String,
    permission: String,
    label: Option<String>,
    source_target: Option<String>,
    quality: Option<String>,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "share-desktop", not(target_os = "android")))]
    {
        use tauri::Manager;
        let Some(admission) = crate::server::ShareAdmission::capture() else {
            return json!({
                "ok": false,
                "code": "service-stopped",
                "error": "请先在服务中心启动局域网服务"
            });
        };
        match window.app_handle().path().app_data_dir() {
            Ok(dir) => crate::engine_pack::set_data_dir(dir),
            Err(error) => {
                return json!({
                    "ok": false,
                    "available": true,
                    "code": "data-dir-unavailable",
                    "error": format!("无法定位应用数据目录: {error}")
                });
            }
        }
        match tauri::async_runtime::spawn_blocking(move || {
            create_share_session(admission, source, permission, label, source_target, quality)
        })
        .await
        {
            Ok(value) => value,
            Err(error) => json!({
                "ok": false,
                "available": true,
                "code": "share-task-failed",
                "error": format!("共享会话创建任务失败: {error}")
            }),
        }
    }
    #[cfg(not(all(feature = "share-desktop", not(target_os = "android"))))]
    {
        let _ = (source, permission, label, source_target, quality);
        unavailable()
    }
}

#[cfg(all(feature = "share-desktop", not(target_os = "android")))]
fn native_display_size() -> (u32, u32) {
    // xcap 已随重栈移入引擎(能力包懒加载): 主包侧降级为哨兵值, 引擎首帧
    // FirstFrame 事件携带实际 width/height, 编码链路按其自适应(既有能力)。
    (2560, 1440)
}

#[cfg(all(feature = "share-desktop", not(target_os = "android")))]
fn create_share_session(
    admission: crate::server::ShareAdmission,
    source: String,
    permission: String,
    label: Option<String>,
    source_target: Option<String>,
    quality: Option<String>,
) -> Value {
    use super::model::{MediaQuality, PermissionMode, QualityProfile, ShareSource};
    let Some(source) = ShareSource::parse(&source) else {
        return json!({ "ok": false, "code": "source-invalid", "error": "共享内容无效" });
    };
    let Some(permission) = PermissionMode::parse(&permission) else {
        return json!({ "ok": false, "code": "permission-invalid", "error": "权限模式无效" });
    };
    let quality_profile = match quality.as_deref() {
        None => QualityProfile::Saver,
        Some(value) => match QualityProfile::parse(value) {
            Some(profile) => profile,
            None => {
                return json!({
                    "ok": false,
                    "code": "quality-invalid",
                    "error": "画质档位无效"
                })
            }
        },
    };
    let quality = match quality_profile {
        // 原画: width/height 哨兵 0 → 按主显示器实际分辨率落定(编码要求偶数尺寸)
        QualityProfile::Original => {
            let (width, height) = native_display_size();
            MediaQuality {
                width,
                height,
                ..MediaQuality::original()
            }
        }
        _ => MediaQuality::initial(quality_profile),
    };
    if !admission.is_current() {
        return json!({
            "ok": false,
            "code": "service-stopped",
            "error": "请先在服务中心启动局域网服务"
        });
    }
    let base = crate::server::web_url();
    if base.is_empty() {
        return json!({
            "ok": false,
            "code": "service-unavailable",
            "error": "当前没有可访问的服务地址"
        });
    }
    let lan_disabled = base.starts_with("http://127.0.0.1") || base.starts_with("http://localhost");
    if lan_disabled {
        return json!({
            "ok": false,
            "code": "lan-disabled",
            "error": "当前服务处于仅本机模式，请先在 CC设置 开启局域网访问"
        });
    }
    let ui_theme = crate::server::chat::read_ui_pref("ui-theme");
    let ui_mode = crate::server::chat::read_ui_pref("ui-mode");
    let appearance = super::supervisor::ShareAppearance { ui_theme, ui_mode };
    match super::supervisor().create_with_target_and_theme(
        admission,
        source,
        permission,
        label,
        source_target,
        quality,
        appearance,
    ) {
        Ok(created) => {
            let share_url = format!("{}/share#t={}", base.trim_end_matches('/'), created.ticket);
            json!({
                "ok": true,
                "available": true,
                "session": created.snapshot,
                "shareUrl": share_url
            })
        }
        Err(error) => json!({
            "ok": false,
            "available": true,
            "code": error.code,
            "error": error.message
        }),
    }
}

#[tauri::command]
pub async fn share_sources_cmd(window: tauri::WebviewWindow) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "share-desktop", not(target_os = "android")))]
    {
        use tauri::Manager;
        if let Ok(dir) = window.app_handle().path().app_data_dir() {
            crate::engine_pack::set_data_dir(dir);
        }
        tauri::async_runtime::spawn_blocking(move || {
            // 源枚举经引擎 --list-sources 子命令(能力包懒加载): 引擎不在位时
            // 降级为静态主屏幕项, 用户点"开始共享"时会触发能力包下载。
            let engine_sources = window
                .app_handle()
                .path()
                .app_data_dir()
                .ok()
                .and_then(|dir| crate::engine_pack::list_sources(&dir));
            if let Some(value) = engine_sources {
                return json!({
                    "ok": true,
                    "available": true,
                    "captureEnabled": true,
                    "monitors": value.get("monitors").cloned().unwrap_or_default(),
                    "windows": value.get("windows").cloned().unwrap_or_default()
                });
            }
            json!({
                "ok": true,
                "available": true,
                "captureEnabled": false,
                "monitors": [{
                    "id": "display:0",
                    "label": "主屏幕",
                    "width": 0,
                    "height": 0,
                    "primary": true
                }],
                "windows": []
            })
        })
        .await
        .unwrap_or_else(|_| {
            json!({
                "ok": false,
                "available": true,
                "captureEnabled": false,
                "monitors": [],
                "windows": [],
                "error": "读取系统共享来源失败"
            })
        })
    }
    // 与首分支互补: 安卓+默认特性(feature ON 且模块缺席)同样落到此兜底
    // (2026-12-22 android-check 实锤 E0317: 原两 cfg 在该组合双双关闭, 函数尾无值)
    #[cfg(any(not(feature = "share-desktop"), target_os = "android"))]
    {
        json!({
            "ok": true,
            "available": true,
            "captureEnabled": false,
            "monitors": [],
            "windows": [],
            "reason": "当前构建未启用 share-desktop，只能创建媒体不可用的控制面会话"
        })
    }
}

#[tauri::command]
pub fn share_status_cmd(window: tauri::WebviewWindow) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "share-desktop", not(target_os = "android")))]
    {
        let session = super::supervisor().status();
        json!({
            "ok": true,
            "available": true,
            "serviceRunning": crate::server::is_running(),
            "build": "lan-share-v6",
            "session": session
        })
    }
    #[cfg(not(all(feature = "share-desktop", not(target_os = "android"))))]
    {
        unavailable()
    }
}

#[tauri::command]
pub fn share_approve_cmd(
    window: tauri::WebviewWindow,
    session_id: String,
    request_id: String,
    decision: String,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "share-desktop", not(target_os = "android")))]
    {
        use super::supervisor::ApproveDecision;
        let decision = match decision.as_str() {
            "allow-view" => ApproveDecision::AllowView,
            "allow-control" => ApproveDecision::AllowControl,
            "deny" => ApproveDecision::Deny,
            _ => {
                return json!({
                    "ok": false,
                    "available": true,
                    "code": "decision-invalid",
                    "error": "批准动作无效"
                })
            }
        };
        match super::supervisor().approve(&session_id, &request_id, decision) {
            Ok(session) => json!({ "ok": true, "available": true, "session": session }),
            Err(error) => json!({
                "ok": false,
                "available": true,
                "code": error.code,
                "error": error.message
            }),
        }
    }
    #[cfg(not(all(feature = "share-desktop", not(target_os = "android"))))]
    {
        let _ = (session_id, request_id, decision);
        unavailable()
    }
}

#[tauri::command]
pub fn share_control_cmd(
    window: tauri::WebviewWindow,
    session_id: String,
    action: String,
) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "share-desktop", not(target_os = "android")))]
    {
        use super::supervisor::ControlAction;
        let action = match action.as_str() {
            "pause" => ControlAction::Pause,
            "resume" => ControlAction::Resume,
            "revoke" | "release-all" => ControlAction::Revoke,
            "end" | "emergency-stop" => ControlAction::End,
            _ => {
                return json!({
                    "ok": false,
                    "available": true,
                    "code": "action-invalid",
                    "error": "会话操作无效"
                })
            }
        };
        match super::supervisor().control(&session_id, action) {
            Ok(session) => json!({ "ok": true, "available": true, "session": session }),
            Err(error) => json!({
                "ok": false,
                "available": true,
                "code": error.code,
                "error": error.message
            }),
        }
    }
    #[cfg(not(all(feature = "share-desktop", not(target_os = "android"))))]
    {
        let _ = (session_id, action);
        unavailable()
    }
}

#[tauri::command]
pub fn share_diagnostics_cmd(window: tauri::WebviewWindow, session_id: Option<String>) -> Value {
    if let Err(error) = main_window_only(&window) {
        return error;
    }
    if let Err(error) = desktop_only() {
        return error;
    }
    #[cfg(all(feature = "share-desktop", not(target_os = "android")))]
    {
        let mut value = super::supervisor().diagnostics(session_id.as_deref());
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "serviceRunning".into(),
                Value::Bool(crate::server::is_running()),
            );
            object.insert(
                "shareEnabled".into(),
                Value::Bool(cfg!(feature = "share-desktop")),
            );
        }
        value
    }
    #[cfg(not(all(feature = "share-desktop", not(target_os = "android"))))]
    {
        let _ = session_id;
        unavailable()
    }
}
