use serde_json::{json, Value};
#[cfg(desktop)]
use std::sync::{OnceLock, RwLock};
#[cfg(desktop)]
use tauri::{Manager, WebviewUrl};

#[cfg(desktop)]
pub(crate) const CONTROLLER_WINDOW_LABEL: &str = "remote-control";

#[cfg(desktop)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct ControllerOrigin {
    scheme: String,
    host: String,
    port: Option<u16>,
}

#[cfg(desktop)]
fn allowed_origin() -> &'static RwLock<Option<ControllerOrigin>> {
    static ORIGIN: OnceLock<RwLock<Option<ControllerOrigin>>> = OnceLock::new();
    ORIGIN.get_or_init(|| RwLock::new(None))
}

#[cfg(desktop)]
fn set_allowed_origin(url: &reqwest::Url) {
    let origin = ControllerOrigin {
        scheme: url.scheme().to_string(),
        host: url.host_str().unwrap_or_default().to_string(),
        port: url.port_or_known_default(),
    };
    *allowed_origin()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(origin);
}

#[cfg(desktop)]
fn navigation_allowed(next: &tauri::Url) -> bool {
    let origin = allowed_origin()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    origin.is_some_and(|origin| {
        next.scheme() == origin.scheme
            && next.host_str() == Some(origin.host.as_str())
            && next.port_or_known_default() == origin.port
            && next.path() == "/share"
            && next.username().is_empty()
            && next.password().is_none()
    })
}

#[tauri::command]
pub async fn share_open_controller_cmd(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    url: String,
    device_name: Option<String>,
) -> Value {
    if window.label() != "main" {
        return json!({
            "ok": false,
            "code": "forbidden-window",
            "error": "远程控制窗口仅允许主窗口打开"
        });
    }
    #[cfg(desktop)]
    let result: Result<(), String> = async {
        static OPENING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        // Reject overlaps rather than queueing another open behind the first one.
        let guard = OPENING
            .try_lock()
            .map_err(|_| "远程控制窗口正在打开，请等待当前操作完成".to_string())?;
        // Tauri dispatches the builder's UI work itself. Run it off the IPC/UI
        // thread as documented by WebviewWindowBuilder (WebView2 can deadlock
        // when invoked from a synchronous command).
        let url_for_reconnect = url.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let _guard = guard;
            open_controller_window(&app, &url, device_name.as_deref())?;
            // 可信直连会话级自动重连: 同源且有暂存目标才启动(AirHand 式, 2026-12-30)
            super::auto_reconnect::begin(&app, &url_for_reconnect, device_name);
            Ok(())
        })
        .await
        .map_err(|error| format!("远程控制窗口操作未完成: {error}"))?
    }
    .await;
    #[cfg(desktop)]
    match result {
        Ok(()) => json!({ "ok": true, "available": true }),
        Err(error) => json!({
            "ok": false,
            "available": true,
            "code": "controller-window-failed",
            "error": error
        }),
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, url, device_name);
        json!({
            "ok": false,
            "available": false,
            "code": "desktop-only",
            "error": "独立远程控制窗口仅在桌面应用中可用"
        })
    }
}

/// 撤销可信设备/清理缓存时关闭远程控制窗口并清空允许来源(下次打开需重新校验 URL)。
#[tauri::command]
pub async fn share_close_controller_cmd(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Value {
    if window.label() != "main" {
        return json!({
            "ok": false,
            "code": "forbidden-window",
            "error": "远程控制窗口仅允许主窗口关闭"
        });
    }
    #[cfg(desktop)]
    {
        // 先停自动重连监测: 撤销设备/清缓存属用户意图, 窗口销毁不应再触发会话级重连
        super::auto_reconnect::stop();
        if let Some(existing) = app.get_webview_window(CONTROLLER_WINDOW_LABEL) {
            let _ = existing.close();
        }
        *allowed_origin()
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        json!({ "ok": true, "available": true })
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        json!({ "ok": true, "available": false })
    }
}

#[cfg(desktop)]
fn open_controller_window(
    app: &tauri::AppHandle,
    raw_url: &str,
    device_name: Option<&str>,
) -> Result<(), String> {
    let parsed = validate_controller_url(raw_url)?;
    set_allowed_origin(&parsed);
    let title = match device_name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => format!("CC Flash 远程控制 - {name}"),
        None => "CC Flash 远程控制".into(),
    };
    if let Some(existing) = app.get_webview_window(CONTROLLER_WINDOW_LABEL) {
        existing
            .set_title(&title)
            .map_err(|error| format!("更新远程窗口标题失败: {error}"))?;
        existing
            .navigate(parsed)
            .map_err(|error| format!("切换远程控制地址失败: {error}"))?;
        existing
            .show()
            .map_err(|error| format!("显示远程控制窗口失败: {error}"))?;
        existing
            .set_focus()
            .map_err(|error| format!("聚焦远程控制窗口失败: {error}"))?;
        return Ok(());
    }
    let controller = tauri::WebviewWindowBuilder::new(
        app,
        CONTROLLER_WINDOW_LABEL,
        WebviewUrl::External(parsed),
    )
    .title(title)
        .inner_size(1360.0, 900.0)
        .min_inner_size(760.0, 520.0)
        .visible(true)
        .focused(true)
        .incognito(true)
        .accept_first_mouse(true)
        .disable_drag_drop_handler()
        .on_navigation(navigation_allowed)
        .build()
        .map_err(|error| format!("创建远程控制窗口失败: {error}"))?;
    // 用户关闭控制窗口 = 主动断开(AirHand 语义): 结束宿主会话并停止自动重连监测
    controller.on_window_event(|event| {
        if let tauri::WindowEvent::Destroyed = event {
            super::auto_reconnect::controller_closed();
        }
    });
    Ok(())
}

/// 自动重连成功后把已有控制窗口导航到新会话(同源校验 + 允许来源更新, 不抢焦点)。
#[cfg(desktop)]
pub(crate) fn navigate_controller(window: tauri::WebviewWindow, raw_url: &str) -> Result<(), String> {
    let parsed = validate_controller_url(raw_url)?;
    set_allowed_origin(&parsed);
    window
        .navigate(parsed)
        .map_err(|error| format!("切换远程控制地址失败: {error}"))
}

#[cfg(desktop)]
fn validate_controller_url(raw_url: &str) -> Result<reqwest::Url, String> {
    let parsed = reqwest::Url::parse(raw_url).map_err(|_| "远程控制地址无效".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none_or(str::is_empty)
        || !parsed.host_str().is_some_and(|host| {
            host.trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| match ip {
                    std::net::IpAddr::V4(ip) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
                    std::net::IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local() || ip.is_loopback(),
                })
        })
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.path() != "/share"
        || parsed.query().is_some()
    {
        return Err("远程控制地址不在允许的分享入口内".into());
    }
    let ticket = parsed
        .fragment()
        .and_then(|fragment| fragment.strip_prefix("t="))
        .unwrap_or_default();
    if !(20..=256).contains(&ticket.len())
        || !ticket
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err("远程控制票据无效".into());
    }
    Ok(parsed)
}

#[cfg(all(test, desktop))]
mod tests {
    use super::*;

    #[test]
    fn controller_window_requires_share_ticket_and_same_origin() {
        let valid = format!("http://192.168.1.20:1688/share#t={}", "a".repeat(43));
        assert!(validate_controller_url(&valid).is_ok());
        assert!(validate_controller_url("http://192.168.1.20:1688/").is_err());
        assert!(validate_controller_url(&format!(
            "http://192.168.1.20:1688/share#t={}",
            "a".repeat(8)
        ))
        .is_err());
        assert!(validate_controller_url(&format!(
            "https://evil.example/share#t={}", "a".repeat(43)
        )).is_err());
        assert!(
            validate_controller_url(&format!("file:///tmp/share#t={}", "a".repeat(43))).is_err()
        );
    }

    #[test]
    fn navigation_stays_on_the_configured_lan_origin() {
        let configured = reqwest::Url::parse("http://192.168.1.20:1688").expect("url");
        set_allowed_origin(&configured);
        assert!(navigation_allowed(
            &tauri::Url::parse("http://192.168.1.20:1688/share").expect("navigate url")
        ));
        assert!(!navigation_allowed(
            &tauri::Url::parse("https://evil.example/share").expect("navigate url")
        ));
        assert!(!navigation_allowed(
            &tauri::Url::parse("http://192.168.1.20:1688/api").expect("navigate url")
        ));
    }
}


