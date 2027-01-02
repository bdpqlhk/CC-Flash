//! CC Flash · Tauri 桌面壳
//! 职责:托盘(关窗收到托盘,服务不停) + 启动时自动拉起局域网文件服务。

#[cfg(desktop)]
use tauri::Listener;
use tauri::{Emitter, Manager, WebviewUrl};
// 托盘为桌面专属能力, 移动端构建不编译这部分
#[cfg(desktop)]
use tauri::{
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
};
#[cfg(desktop)]
use tauri_plugin_clipboard_manager::ClipboardExt;
#[cfg(desktop)]
use tauri_plugin_notification::NotificationExt;

/// 偏好文件原子写: 临时文件 + fsync + rename。偏好虽小, 但 WKWebView/断电下
/// 直接 write 可能留下半截 JSON, 启动回读失败会静默丢掉主题/令牌等设置。
fn write_text_atomic(path: &std::path::Path, value: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("pref");
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = path.with_file_name(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    // 0600: pref 里有 access-pin 等敏感值, 默认 0644 在多用户机器上可被同机读(B2-12)
    #[cfg(unix)]
    let mut f = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?
    };
    #[cfg(not(unix))]
    let mut f = std::fs::File::create(&tmp)?;
    // tmp 已建后的失败路径必须清理残留(遍3缓办): 半截 tmp 不会被 rename 消费,
    // 留在配置目录只会积累垃圾文件
    if let Err(e) = f.write_all(value.as_bytes()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = f.sync_all() {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    drop(f);
    if let Err(e) = std::fs::rename(&tmp, path) {
        // Windows 目标已存在时部分环境 rename 不替换。旧实现先删目标再重试,
        // 第二次 rename 仍失败会把唯一副本删掉(偏好/传输历史静默丢失)。
        // 先把旧文件改名到 .bak, 新文件失败时回滚。
        if cfg!(windows) && path.exists() {
            let bak = path.with_file_name(format!(
                ".{name}.bak-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            if std::fs::rename(path, &bak).is_err() {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            return match std::fs::rename(&tmp, path) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&bak);
                    Ok(())
                }
                Err(e2) => {
                    let _ = std::fs::rename(&bak, path);
                    let _ = std::fs::remove_file(&tmp);
                    Err(e2)
                }
            };
        }
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

mod config;
pub(crate) mod logs;
#[cfg(test)]
mod test_support;
#[cfg(desktop)]
mod engine_pack;
mod media;
// 线协议(与引擎进程共享的单一事实来源): 仓库根 protocol/ 目录, 两侧 #[path] 引用同一文件。
#[path = "../../protocol/mod.rs"]
pub(crate) mod protocol;
mod phone_mirror;
mod server;
mod share;

/// 旧 `--share-host` 入口: 重能力已拆入引擎二进制(ccflash-engine, 能力包懒加载)。
/// 主程序自身不再承载采集/编码/推流/输入注入; 出现该参数说明引擎路径解析失效,
/// 明确报错避免把主程序 GUI 误当引擎 spawn。
pub fn run_share_host_worker() -> Result<(), String> {
    Err(
        "主程序不含共享引擎: 请安装 ccflash-engine 能力包(投屏/远控首次使用时自动引导下载)"
            .into(),
    )
}

/// Windows 下载落盘文件名消毒: 保留设备名/盘符/尾点空格/控制字符都会导致
/// 写入设备、写到 CWD 或失败但 Finished success=true。
/// 按字节上限截断文件名并尽量保留扩展名: 不切在 UTF-8 字符中间(否则 String 边界 panic)。
fn clamp_filename_bytes(name: &str, max: usize) -> String {
    if name.len() <= max {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= 24 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let stem_max = max.saturating_sub(ext.len()).max(8);
    let mut cut = stem_max.min(stem.len());
    while cut > 0 && !stem.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}{}", &stem[..cut], ext)
}

#[cfg(windows)]
fn sanitize_windows_filename(name: &str) -> String {
    let invalid = |c: char| {
        c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
    };
    let mut s: String = name
        .chars()
        .map(|c| if invalid(c) { '_' } else { c })
        .collect();
    while s.ends_with('.') || s.ends_with(' ') {
        s.pop();
    }
    let stem = s
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "CONIN$"
            | "CONOUT$"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "COM¹"
            | "COM²"
            | "COM³"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
            | "LPT¹"
            | "LPT²"
            | "LPT³"
    );
    if s.is_empty() || reserved {
        "download".to_string()
    } else {
        s
    }
}

#[cfg(desktop)]
static TRAY_TIP_SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 托盘是否真正创建成功。Linux 无 StatusNotifier/DBus 异常时托盘会失败,
/// 此时"关窗收托盘"等于把窗口永久藏起来(没有图标可点回), 必须改为直接退出。
#[cfg(desktop)]
static TRAY_OK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 主窗是否已经"被要求显示/已显示"过: 托盘唤窗、单实例、main://ready 与 2s 兜底共用，
/// 防止用户在前 2 秒内主动收进托盘后又被兜底重新弹出
#[cfg(desktop)]
static MAIN_SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 悬浮码窗是否已完成首次落位(前端 pet_ready_cmd 上报)。主窗 2.5s 状态轮询里的
/// "强制显示"必须等它置位，否则会在 Pet 落位前把窗口 show 到 Rust 默认位(主屏左缘)
#[cfg(desktop)]
static PET_READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 唤出主窗口的统一实现(托盘菜单 / 单实例重复启动 / macOS 点程序坞图标 三条路径共用):
/// 必须先 unminimize 再 show —— show() 只置可见, 不会把最小化的窗口还原。
/// 同时同步主窗查看状态，最小化或切到别的应用后仍需提醒新内容。
#[cfg(desktop)]
fn show_main_window(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        MAIN_SHOWN.store(true, std::sync::atomic::Ordering::SeqCst);
        emit_main_window_state(app);
    } else {
        // 单实例回调可能早于 setup 建窗(第二次启动在首进程初始化阶段到达):
        // 旧实现直接静默 return, 用户看到的是"双击图标没反应"。短轮询补发唤窗。
        let app = app.clone();
        std::thread::spawn(move || {
            for _ in 0..60 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.unminimize();
                    let _ = w.show();
                    let _ = w.set_focus();
                    MAIN_SHOWN.store(true, std::sync::atomic::Ordering::SeqCst);
                    emit_main_window_state(&app);
                    break;
                }
            }
        });
    }
}

fn main_window_state(app: &tauri::AppHandle) -> serde_json::Value {
    let (visible, minimized, focused) = app
        .get_webview_window("main")
        .map(|w| {
            (
                w.is_visible().unwrap_or(false),
                w.is_minimized().unwrap_or(false),
                w.is_focused().unwrap_or(false),
            )
        })
        .unwrap_or((false, false, false));
    serde_json::json!({
        "ok": true, "visible": visible, "minimized": minimized, "focused": focused,
        "active": visible && !minimized && focused,
    })
}

#[cfg(desktop)]
fn emit_main_window_state(app: &tauri::AppHandle) {
    let _ = app.emit("main-vis://changed", main_window_state(app));
}

#[cfg(desktop)]
static DESKTOP_EXIT_READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(desktop)]
fn request_desktop_exit(app: &tauri::AppHandle, code: i32) {
    use tauri_plugin_dialog::DialogExt;

    if !server::begin_app_exit() {
        return;
    }

    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let shutdown = async {
            tauri::async_runtime::spawn_blocking(|| {
                phone_mirror::shutdown();
                server::stop_for_app_exit();
            })
            .await?;
            // Stop's return value does not distinguish an idle service from deferred
            // teardown. Only the completion flag is cleared after the final flush.
            server::wait_for_stop_completion().await;
            Ok::<(), tauri::Error>(())
        };
        tokio::pin!(shutdown);
        let result = tokio::select! {
            result = &mut shutdown => result,
            _ = tokio::time::sleep(std::time::Duration::from_secs(15)) => {
                app.dialog()
                    .message("正在等待服务和在途上传完成收尾及保存数据。应用将在完成后自动退出。")
                    .title(config::APP_NAME)
                    .show(|_| {});
                shutdown.await
            }
        };
        if let Err(error) = result {
            // 放行重试: 不复位 app_exiting 的话, 退出标志已消费 + ExitRequested 被
            // prevent_exit, 应用从此无法退出(2026-12-24 深检 P2)
            server::abort_app_exit();
            app.dialog()
                .message(format!("退出清理失败，应用未退出：{error}。可再次选择退出重试。"))
                .title(config::APP_NAME)
                .show(|_| {});
            return;
        }

        let exit_app = app.clone();
        let _ = app.run_on_main_thread(move || {
            DESKTOP_EXIT_READY.store(true, std::sync::atomic::Ordering::SeqCst);
            exit_app.exit(code);
        });
    });
}

/// 关窗 = 收到托盘(服务继续运行);托盘菜单「退出」才真正结束进程。
#[cfg(desktop)]
fn main_window_event(window: &tauri::WebviewWindow, event: &tauri::WindowEvent) {
    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
        // 托盘创建失败(常见于无 StatusNotifier 的 Linux 桌面)时不能收窗:
        // 窗口藏起来后既没有托盘图标也没有退出入口, 用户只能杀进程。
        // 注意不能只 return 放行关闭: 隐藏的 qr-pet 窗口仍在 Tauri 的窗口表里,
        // 主窗销毁后进程/服务/端口会继续常驻, 而单实例唤窗又找不到 main。
        // 直接 prevent + exit, 让服务与进程一起收尾。
        // 任何平台: 托盘初始化失败(罕见)时 hide 会让窗口永久不可达且无退出入口,
        // 关窗即退出比"僵尸进程"更可预期(2026-12-02 深查 P3, 原先只兜 Linux)
        if !TRAY_OK.load(std::sync::atomic::Ordering::Relaxed) {
            api.prevent_close();
            request_desktop_exit(window.app_handle(), 0);
            return;
        }
        api.prevent_close();
        // macOS 全屏窗口直接 hide() 会被系统忽略: 先退出全屏, 等退出动画结束后
        // 再 hide, 否则全屏后点关闭/按 Cmd+W 看起来"没反应"。
        if window.is_fullscreen().unwrap_or(false) {
            let w = window.clone();
            let _ = window.set_fullscreen(false);
            std::thread::spawn(move || {
                // 固定等待 macOS 全屏退出动画结束再 hide。不能拿 is_fullscreen() == false
                // 当完成信号: styleMask 在动画刚开始就被清掉, 提前 hide 会被系统忽略,
                // 表现就是"全屏后点关闭没反应"(v1.2.x 旧修法的回归点)。
                std::thread::sleep(std::time::Duration::from_millis(700));
                let _ = w.set_fullscreen(false);
                let _ = w.hide();
                emit_main_window_state(w.app_handle());
            });
        } else {
            let _ = window.hide();
            emit_main_window_state(window.app_handle());
        }
        // 首次收起托盘: 系统通知提醒
        if !TRAY_TIP_SHOWN.swap(true, std::sync::atomic::Ordering::Relaxed) {
            let _ = window
                .app_handle()
                .notification()
                .builder()
                .title(format!("{} 仍在运行", config::APP_NAME))
                .body("窗口已收到托盘，服务保持运行。点托盘图标，或再次从程序坞(macOS)/桌面与开始菜单(Windows)打开均可重新显示；退出请用托盘菜单中的「退出」。")
                .show();
        }
    } else if matches!(
        event,
        tauri::WindowEvent::Focused(_) | tauri::WindowEvent::Resized(_)
    ) {
        // 不能只在 show/hide 时广播：后台窗口通常仍然 is_visible() == true。
        emit_main_window_state(window.app_handle());
    }
}

pub mod commands {
    use super::*;

    #[tauri::command]
    pub fn show_main_window_cmd(app: tauri::AppHandle) -> serde_json::Value {
        #[cfg(desktop)]
        {
            show_main_window(&app);
        }
        #[cfg(not(desktop))]
        let _ = app;
        serde_json::json!({ "ok": true })
    }

    #[tauri::command]
    pub fn show_qr_pet_cmd(app: tauri::AppHandle, show: bool) -> serde_json::Value {
        // 显示请求必须等 Pet 完成首次落位: 主窗状态轮询每 2.5s 会强制 show,
        // 若放行过早会把窗口显示在 Rust 默认位(主屏左缘), 破坏"先落位再显示"
        #[cfg(desktop)]
        if show && !PET_READY.load(std::sync::atomic::Ordering::SeqCst) {
            return serde_json::json!({ "ok": false, "error": "悬浮码尚未完成落位" });
        }
        if let Some(pet) = app.get_webview_window("qr-pet") {
            if show {
                // 仅在当前不可见时 show: 主窗状态轮询每 2.5s 会调用本命令做"误隐藏自愈",
                // 而 macOS 的 show() 走 makeKeyAndOrderFront —— 已可见时反复调用会把
                // 第一响应者从主窗抢走, 表现为输入框光标几秒后消失、打字被打断。
                if !pet.is_visible().unwrap_or(false) {
                    let _ = pet.show();
                }
            } else {
                let _ = pet.hide();
            }
            serde_json::json!({ "ok": true })
        } else {
            serde_json::json!({ "ok": false, "error": "Pet 窗口不存在" })
        }
    }

    /// Pet 窗完成首次落位(或 2.5s 兜底)后上报: 主窗的强制显示从此刻起才允许。
    #[tauri::command]
    pub fn pet_ready_cmd() -> serde_json::Value {
        #[cfg(desktop)]
        PET_READY.store(true, std::sync::atomic::Ordering::SeqCst);
        serde_json::json!({ "ok": true })
    }

    /// 悬浮码吸附记忆持久化: 落盘到 app_config_dir/pet-dock.json。
    /// 不用 webview localStorage —— WKWebView 的写入在本环境长期只驻内存不落 sqlite,
    /// 重启即丢(实测连 mount 时的默认位保存都没进磁盘), 位置记忆必须走 Rust 同步写文件。
    #[tauri::command]
    pub fn save_pet_dock_cmd(app: tauri::AppHandle, dock: String) -> serde_json::Value {
        // 结构由前端控制({edge,cross,mon?}), 限长防呆
        if dock.len() > 512 {
            return serde_json::json!({ "ok": false, "error": "dock 数据异常" });
        }
        match app.path().app_config_dir() {
            Ok(dir) => match write_text_atomic(&dir.join("pet-dock.json"), &dock) {
                Ok(_) => serde_json::json!({ "ok": true }),
                Err(e) => serde_json::json!({ "ok": false, "error": e.to_string() }),
            },
            Err(e) => serde_json::json!({ "ok": false, "error": e.to_string() }),
        }
    }

    #[tauri::command]
    pub fn load_pet_dock_cmd(app: tauri::AppHandle) -> serde_json::Value {
        let path = app.path().app_config_dir().map(|d| d.join("pet-dock.json"));
        match path {
            Ok(p) => match std::fs::read_to_string(p) {
                Ok(s) => serde_json::json!({ "ok": true, "dock": s }),
                // 文件不存在 = 首次运行, 前端走默认左侧中部
                Err(_) => serde_json::json!({ "ok": true, "dock": serde_json::Value::Null }),
            },
            Err(e) => {
                serde_json::json!({ "ok": false, "error": e.to_string(), "dock": serde_json::Value::Null })
            }
        }
    }

    fn pref_path(
        app: &tauri::AppHandle,
        key: &str,
    ) -> Result<std::path::PathBuf, serde_json::Value> {
        let valid = !key.is_empty()
            && key.len() <= 40
            && key
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if !valid {
            return Err(serde_json::json!({ "ok": false, "error": "非法 pref key" }));
        }
        // 移动端服务端的 ui_pref_dir 与这里必须指向同一目录: 旧实现写 app_config_dir,
        // 服务端却读 platform_default_dir()/config, 主题/诊断标记在手机上静默失效。
        // 偏好根目录单一出处(审查 P2-6): 全平台统一走 server::ui_pref_dir()。
        // app_config_dir 仅作 ui_pref_dir 不可用时的兜底。
        if let Some(dir) = server::ui_pref_dir() {
            return Ok(dir.join(format!("pref-{key}")));
        }
        app.path()
            .app_config_dir()
            .map(|d| d.join(format!("pref-{key}")))
            .map_err(|e| serde_json::json!({ "ok": false, "error": e.to_string() }))
    }

    /// 通用文本偏好持久化(server::ui_pref_dir()/pref-<key> 优先, app_config_dir
    /// 仅作兜底 —— 与 pref_path 的"偏好根目录单一出处"一致, 同步原子落盘)。
    /// 动因同 save_pet_dock_cmd: WKWebView localStorage 写入不落盘, 悬浮码开关等
    /// "重启后仍保持"的状态必须走 Rust 文件, localStorage 只作会话内缓存。
    #[tauri::command]
    pub fn save_text_pref_cmd(
        app: tauri::AppHandle,
        key: String,
        value: String,
    ) -> serde_json::Value {
        // 上限与前端 petDiag 的 slice(0,480) 对齐 —— 旧的 256 会静默拒掉
        // 带 rect/wa 的 snap 诊断(前端 catch 吞掉, 表现为"诊断文件里少了一条")
        if value.len() > 2048 {
            return serde_json::json!({ "ok": false, "error": "value 过长" });
        }
        match pref_path(&app, &key) {
            Ok(p) => match write_text_atomic(&p, &value) {
                Ok(_) => serde_json::json!({ "ok": true }),
                Err(e) => serde_json::json!({ "ok": false, "error": e.to_string() }),
            },
            Err(e) => e,
        }
    }

    /// 主窗实际查看状态：可见、未最小化、拥有焦点才清除提醒。
    #[tauri::command]
    pub fn main_visible_cmd(app: tauri::AppHandle) -> serde_json::Value {
        main_window_state(&app)
    }

    /// 传输历史固定文件: app_config_dir/transfer-history.json(与文档口径一致)
    fn transfer_history_path(
        app: &tauri::AppHandle,
    ) -> Result<std::path::PathBuf, serde_json::Value> {
        app.path()
            .app_config_dir()
            .map(|d| d.join("transfer-history.json"))
            .map_err(|e| serde_json::json!({ "ok": false, "error": e.to_string() }))
    }

    /// 传输历史持久化: 最多 120 条, JSON 数组, 上限 512KB。
    /// WKWebView 的 localStorage 可能重启即丢, 历史必须走 Rust 文件。
    #[tauri::command]
    pub fn save_transfer_history_cmd(app: tauri::AppHandle, json: String) -> serde_json::Value {
        if json.len() > 512 * 1024 {
            return serde_json::json!({ "ok": false, "error": "history 过大" });
        }
        if serde_json::from_str::<Vec<serde_json::Value>>(&json).is_err() {
            return serde_json::json!({ "ok": false, "error": "history 不是 JSON 数组" });
        }
        match transfer_history_path(&app) {
            Ok(p) => {
                if let Some(dir) = p.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                match write_text_atomic(&p, &json) {
                    Ok(_) => serde_json::json!({ "ok": true }),
                    Err(e) => serde_json::json!({ "ok": false, "error": e.to_string() }),
                }
            }
            Err(e) => e,
        }
    }

    #[tauri::command]
    pub fn load_transfer_history_cmd(app: tauri::AppHandle) -> serde_json::Value {
        match transfer_history_path(&app) {
            Ok(p) => match std::fs::read_to_string(p) {
                Ok(v) => serde_json::json!({ "ok": true, "value": v }),
                Err(_) => serde_json::json!({ "ok": true, "value": serde_json::Value::Null }),
            },
            Err(e) => e,
        }
    }

    #[tauri::command]
    pub fn load_text_pref_cmd(app: tauri::AppHandle, key: String) -> serde_json::Value {
        match pref_path(&app, &key) {
            Ok(p) => match std::fs::read_to_string(p) {
                Ok(v) => serde_json::json!({ "ok": true, "value": v }),
                // 文件不存在 = 从未设置过, 前端用默认值
                Err(_) => serde_json::json!({ "ok": true, "value": serde_json::Value::Null }),
            },
            Err(e) => e,
        }
    }

    /// 悬浮球右键: 原生双项菜单(打开共享文件夹 / 复制访问地址)
    #[tauri::command]
    pub fn show_pet_menu_cmd(app: tauri::AppHandle) -> serde_json::Value {
        #[cfg(desktop)]
        {
            // 不依赖命令参数注入的当前窗口: 明确使用 pet 窗, 避免主窗在另一块屏时
            // 菜单弹到主窗/屏外而看起来"右键没反应"
            let Some(window) = app.get_webview_window("qr-pet") else {
                return serde_json::json!({ "ok": false, "error": "悬浮球窗口不存在" });
            };
            let folder = match MenuItem::with_id(
                &app,
                "pet-open-folder",
                "打开共享文件夹",
                true,
                None::<&str>,
            ) {
                Ok(v) => v,
                Err(e) => return serde_json::json!({ "ok": false, "error": e.to_string() }),
            };
            let copy = match MenuItem::with_id(
                &app,
                "pet-copy-address",
                "复制访问地址",
                server::is_running(),
                None::<&str>,
            ) {
                Ok(v) => v,
                Err(e) => return serde_json::json!({ "ok": false, "error": e.to_string() }),
            };
            let menu = match Menu::with_items(&app, &[&folder, &copy]) {
                Ok(v) => v,
                Err(e) => return serde_json::json!({ "ok": false, "error": e.to_string() }),
            };
            match window.popup_menu(&menu) {
                Ok(_) => serde_json::json!({ "ok": true }),
                Err(e) => serde_json::json!({ "ok": false, "error": e.to_string() }),
            }
        }
        #[cfg(not(desktop))]
        {
            let _ = app;
            serde_json::json!({ "ok": false, "error": "仅桌面端支持" })
        }
    }
}

/// 托盘/悬浮球共用: 复制当前可访问地址；主窗与悬浮球都不可见时用系统通知确认。
#[cfg(desktop)]
fn copy_access_address(app: &tauri::AppHandle) -> bool {
    let url = server::web_url();
    if url.is_empty() {
        let _ = app.emit(
            "app-toast",
            serde_json::json!({
                "message": "服务未启动，暂无访问地址", "type": "error"
            }),
        );
        return false;
    }
    if app.clipboard().write_text(url.clone()).is_err() {
        let _ = app.emit(
            "app-toast",
            serde_json::json!({
                "message": "剪贴板写入失败，请重试", "type": "error"
            }),
        );
        return false;
    }
    let _ = app.emit(
        "app-toast",
        serde_json::json!({
            "message": "访问地址已复制", "type": "success"
        }),
    );
    // 悬浮球可见时由球边显示「已复制」；主窗/球都隐藏时用一条系统通知反馈。
    let _ = app.emit("pet-address-copied", url);
    let main_visible = app
        .get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false);
    let pet_visible = app
        .get_webview_window("qr-pet")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false);
    if !main_visible && !pet_visible {
        let _ = app
            .notification()
            .builder()
            .title("CC Flash")
            .body("访问地址已复制")
            .show();
    }
    true
}

/// 桌面设备名称(hostname): 桌面壳默认昵称直接用设备名, 替代 "Mac-G" 式组合(2026-12-21 用户要求)。
/// Windows 读 COMPUTERNAME, Unix 用 gethostname; 去掉 macOS 常见的 .local 尾巴, 空值退回平台名。
#[tauri::command]
fn device_name() -> String {
    #[cfg(target_os = "windows")]
    {
        return std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows".into());
    }
    #[cfg(not(target_os = "windows"))]
    {
        let mut buf = [0u8; 256];
        let name = unsafe {
            if libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) == 0 {
                let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                String::from_utf8_lossy(&buf[..end]).trim().to_string()
            } else {
                String::new()
            }
        };
        let name = name
            .trim_end_matches(".local")
            .trim_end_matches('.')
            .trim()
            .to_string();
        if name.is_empty() { "Mac".into() } else { name }
    }
}

#[cfg(target_os = "android")]
struct AndroidLocalServicePreferences(tauri::plugin::PluginHandle<tauri::Wry>);

/// 移动端入口: tauri 需要该宏生成 JNI 运行时符号(Android/iOS 胶水层调用)
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // trust 判定注入: 协议层(trust_hook)只留接缝, 真实判定在本进程的设备身份栈。
    #[cfg(all(
        feature = "share-device-id",
        not(any(target_os = "android", target_os = "ios"))
    ))]
    crate::protocol::trust_hook::set(|| {
        let trust = share::trust::control_trust();
        (trust.allowed, trust.reason.clone())
    });
    let builder = tauri::Builder::default();
    // 单实例守卫(桌面专属, 且必须注册在所有插件之前): 关窗后应用仍在托盘运行,
    // 再从桌面/任务栏图标启动会拉出新进程 —— 每重开一次就多一个托盘图标。
    // 有该守卫后重复启动改为唤起已有实例的主窗口。
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
        show_main_window(app)
    }));
    let builder = builder
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init());

    #[cfg(target_os = "android")]
    let builder = builder.plugin(
        // C 泛型在 Builder 层钉住(官方 opener 插件同款): 闭包内 register_android_plugin
        // 对 C 无约束, 缺省推断会 E0283(2026-12-25 android-check 实锤)
        tauri::plugin::Builder::<tauri::Wry, serde_json::Value>::new("local-service-preference")
            .setup(|app, api| {
                use tauri::Manager;
                let handle =
                    api.register_android_plugin("com.ccflash.app", "LocalServicePreferencePlugin")?;
                app.manage(AndroidLocalServicePreferences(handle));
                Ok(())
            })
            .build(),
    );

    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init());
    let builder = builder.invoke_handler(tauri::generate_handler![
        device_name,
        server::control_status_cmd,
        server::control_start_cmd,
        server::control_stop_cmd,
        server::control_clear_logs_cmd,
        server::set_share_dir_cmd,
        server::set_access_pin_cmd,
        server::set_open_lan_cmd,
        server::open_path_cmd,
        server::reveal_path_cmd,
        server::open_url_cmd,
        server::copy_file_cmd,
        server::export_diagnostics_cmd,
        server::save_text_file_cmd,
        server::save_binary_file_cmd,
        server::pet_upload_paths_cmd,
        commands::show_main_window_cmd,
        commands::show_qr_pet_cmd,
        commands::pet_ready_cmd,
        commands::save_pet_dock_cmd,
        commands::load_pet_dock_cmd,
        commands::save_text_pref_cmd,
        commands::load_text_pref_cmd,
        commands::save_transfer_history_cmd,
        commands::load_transfer_history_cmd,
        commands::main_visible_cmd,
        commands::show_pet_menu_cmd,
        share::commands::share_create_cmd,
        share::commands::share_sources_cmd,
        share::commands::share_status_cmd,
        share::commands::share_approve_cmd,
        share::commands::share_control_cmd,
        share::commands::share_diagnostics_cmd,
        share::device_commands::share_identity_status_cmd,
        share::device_commands::share_nearby_devices_cmd,
        share::device_commands::share_probe_device_cmd,
        share::device_commands::share_trusted_devices_cmd,
        // ↓ share_* 命令面(2027-01-01 深检 P3 记录): share_create/sources/approve/
        // connect_*/pairing_*/nearby/probe 等 14 个命令当前前端零调用(配对/会话流程
        // 已由 HTTP /api/share/v5/* 与被控端自动决策覆盖), 保留为命令面镜像供调试
        // 与未来移动壳接入; 如确认永久不用可整批删除(连带 device_commands 对应实现)。
        share::device_commands::share_trusted_device_revoke_cmd,
        share::device_commands::share_trusted_device_rename_cmd,
        share::device_commands::share_pairing_create_cmd,
        share::device_commands::share_pairing_inspect_cmd,
        share::device_commands::share_pairing_join_cmd,
        share::device_commands::share_pairing_status_cmd,
        share::device_commands::share_pairing_claim_cmd,
        share::device_commands::share_pairing_approve_cmd,
        share::device_commands::share_pairing_pending_cmd,
        share::device_commands::share_pairing_cancel_cmd,
        share::device_commands::share_connect_code_cmd,
        share::device_commands::share_trusted_device_connect_cmd,
        share::device_commands::share_connect_pending_cmd,
        share::device_commands::share_connect_decide_cmd,
        share::device_commands::share_connect_status_cmd,
        share::controller_window::share_open_controller_cmd,
        share::controller_window::share_close_controller_cmd,
        phone_mirror::commands::phone_mirror_scan_cmd,
        phone_mirror::commands::phone_mirror_android_mdns_cmd,
        phone_mirror::commands::phone_mirror_pair_cmd,
        phone_mirror::commands::phone_mirror_connect_cmd,
        phone_mirror::commands::phone_mirror_disconnect_cmd,
        phone_mirror::commands::phone_mirror_start_cmd,
        phone_mirror::commands::phone_mirror_answer_cmd,
        phone_mirror::commands::phone_mirror_input_cmd,
        phone_mirror::commands::phone_mirror_telemetry_cmd,
        phone_mirror::commands::phone_mirror_stop_cmd,
        phone_mirror::commands::phone_mirror_diagnostics_cmd,
        phone_mirror::commands::phone_mirror_session_cmd,
        phone_mirror::commands::phone_mirror_components_cmd,
        phone_mirror::commands::phone_mirror_component_download_cmd,
        phone_mirror::commands::phone_mirror_feature_components_cmd,
    ]);
    // 开机自启插件(桌面专属; Cargo.toml 中按目标平台条件引入, 移动端无此插件)
    // 自启启动带 --hidden 参数: 登录后收进托盘后台运行, 不弹主窗口(与设置页文案一致)
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_autostart::init(
        tauri_plugin_autostart::MacosLauncher::LaunchAgent,
        Some(vec!["--hidden"]),
    ));
    builder
        .setup(|app: &mut tauri::App| {
        // 组件下载全局进度汇点注入(2026-12-23 可见性 A 档): 引擎/adb/hdc/投屏组件
        // 四条下载面经 component_store 单点上报, 桥接为前端可见的下载提示事件
        #[cfg(all(feature = "phone-mirror", desktop))]
        {
        let progress_handle = app.handle().clone();
        crate::phone_mirror::component_store::set_component_progress_sink(
            std::sync::Arc::new(move |label: &str, received: u64, total: u64| {
                use tauri::Emitter;
                let _ = progress_handle.emit(
                    "component://progress",
                    serde_json::json!({ "label": label, "received": received, "total": total }),
                );
            }),
        );
        }
            // 移动端托盘/窗口能力被门控, app 不被直接使用;
            // 显式标注参数类型, 避免移动端编译时推断失败(E0282)
            #[cfg(not(desktop))]
            let _ = app;
            // macOS 升级后 .app 文件名变化(CC-Flash.app → CC Flash.app)时, 旧
            // LaunchAgent plist 仍指向已删除路径; is_enabled 只查 plist 存在,
            // 设置页会显示"已开启"但登录不启动。启动时用当前 exe 重写一次。
            #[cfg(desktop)]
            {
                use tauri_plugin_autostart::ManagerExt;
                if matches!(app.autolaunch().is_enabled(), Ok(true)) {
                    let _ = app.autolaunch().enable();
                }
            }
            // Android/iOS: 注入 app 专属目录作本地服务共享目录 —— 移动进程 $HOME 无效;
            // 注入的是 app_data_dir(父目录): share=父/CC-Flash, pref=父/.ccflash-*
            #[cfg(any(target_os = "android", target_os = "ios"))]
            {
                use tauri::Manager;
                if let Ok(dir) = app.path().app_data_dir() {
                    let _ = std::fs::create_dir_all(dir.join(config::SHARE_DIR_NAME));
                    server::set_platform_default_dir(dir);
                }
            }
            // ---- 主窗口(代码创建以挂下载处理器): 配置文件不再定义窗口 ----
            // 移动壳的"下载"按钮依赖此处理器(WebView 锚点下载默认无操作);
            // 统一落盘到系统下载目录, 完成后事件通知前端 toast
            let app_handle = app.handle();
            // 本机 HTTP 服务与 Tauri WebView 共用同一份嵌入前端, 避免 dist
            // 在最终二进制中被压缩嵌入两次。
            server::install_frontend_resolver(app.asset_resolver())
                .expect("frontend asset resolver must be installed once");
            // 桌面端常驻二维码：独立置顶无边框小窗，真正悬浮在系统桌面与其他应用之上。
            // 收拢态窗口 = 96×96 逻辑px(64 呼吸圆点 + 四周 16px 透明缓冲, 与前端 PET_ORB 一致);
            // 悬停展开扫码卡由前端 setSize 到 136×190, min 必须同步 96 否则 set_size 被夹紧失效。
            #[cfg(desktop)]
            {
                let show_qr = std::env::args_os().any(|a| a == "--show-qr");
                // 悬浮码是可选功能: 创建失败只禁用悬浮码, 绝不能拖垮主窗启动
                if let Ok(qr) = tauri::WebviewWindowBuilder::new(
                    app_handle,
                    "qr-pet",
                    WebviewUrl::App("index.html?view=qr-pet".into()),
                )
                .title("CC Flash 扫码")
                .inner_size(96.0, 96.0)
                .decorations(false)
                .transparent(true)
                // 仅 transparent(true) 不够: WKWebView 默认画布仍是黑色, 会在圆点周围
                // 留下整块黑底。把 webview/window 的背景色显式设为全透明, 才能看到桌面。
                .background_color(tauri::webview::Color(0, 0, 0, 0))
                // 关闭系统窗口阴影: macOS 会按透明窗口的内容 alpha 投影 —— 收拢态内容是
                // 圆环(粉环), 阴影就投成一个偏下的大灰环, 叠在下方窗口上像"多出一个透明
                // 圆环"(screencapture -l 验证: 窗口自身像素无灰环, 屏幕合成才有)。
                // 设计本意是零投影(见 .qr-pet-shell 注释), 展开卡的立体感由 CSS box-shadow 承担
                .shadow(false)
                .always_on_top(true)
                .skip_taskbar(true)
                .resizable(true)
                .min_inner_size(96.0, 96.0)
                // 悬浮窗几乎总是非焦点态: macOS 首点默认只用于激活窗口、不传给 webview,
                // 导致 Pet 的拖动/点按/按钮全部失灵 —— 必须开启首点穿透
                .accept_first_mouse(true)
                .visible(show_qr)
                .build()
                {
                    // 默认停靠: 主屏左侧、窗口中心压工作区边缘线 —— 圆点漏一半在屏内(贴边收拢态)。
                    // 仅作"窗口创建时的占位": 前端 Pet 首次落位前窗不 show(见 syncPetVisibility),
                    // 挂载后按 pet-dock.json 记忆(含扩展屏显示器锚)落位, 不会在此默认位闪现。
                    if let Ok(Some(mon)) = qr.primary_monitor() {
                        let sf = qr.scale_factor().unwrap_or(1.0);
                        let orb = (96.0 * sf).round() as i32;
                        let wa = mon.work_area();
                        let x = wa.position.x - orb / 2; // 球心在左边缘线 → 左半出屏
                        let y = wa.position.y + ((wa.size.height as i32 - orb) / 2).max(0);
                        let _ = qr.set_position(tauri::PhysicalPosition::new(x, y));
                    }
                    if show_qr {
                        let _ = qr.show();
                        let _ = qr.set_focus();
                    }
                } else {
                    eprintln!("[CC Flash] 悬浮码窗口创建失败，已禁用悬浮码（不影响主功能）");
                }
            }
            tauri::WebviewWindowBuilder::new(
                app_handle,
                "main",
                WebviewUrl::App("index.html".into()),
            )
            .title(config::APP_NAME)
            .inner_size(1180.0, 840.0)
            .min_inner_size(560.0, 520.0)
            // 桌面端先隐藏, 由 main://ready / 2s 兜底显示(防自启闪窗);
            // 移动端没有托盘与隐藏→显示路径, 必须初始可见(否则整个 App 是空白)
            .visible(!cfg!(desktop))
            .background_color(tauri::webview::Color(11, 14, 13, 255))
            // macOS 首点默认只用于激活窗口、不传给 webview —— 从别的应用切回来后
            // 第一击凭空消失(表现为"按钮要点两次"), 必须开启首点穿透
            .accept_first_mouse(true)
            // 前端拖拽上传走 HTML5 API, Windows 上必须关掉内部拖拽 handler
            .disable_drag_drop_handler()
            .on_download(move |webview, event| match event {
                tauri::webview::DownloadEvent::Requested { url, destination } => {
                    // 文件名三道防线: 先取 URL 末段 → 百分号解码 → 再取末段。
                    // 解码可能还原出 / \ (如 %2F), join 后会逃出下载目录;
                    // 空段(路径以 / 结尾)与 .. 同样兜底为 download
                    let raw = url.path().rsplit('/').next().unwrap_or("download");
                    let Ok(decoded) = percent_encoding::percent_decode_str(raw).decode_utf8()
                    else {
                        return false;
                    };
                    let fname = decoded
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap_or("download")
                        .to_string();
                    let fname = if fname.is_empty() || fname == ".." {
                        "download".to_string()
                    } else {
                        fname
                    };
                    // Windows 保留设备名/盘符/非法字符: 直接 join 会写到 AUX 设备或
                    // 下载目录之外(C:foo), 并与 Finished success=true 形成假成功
                    #[cfg(windows)]
                    let fname = sanitize_windows_filename(&fname);
                    // 文件名超 NAME_MAX(常见 255 字节)时落盘必败: 按字节截到 200 并保留扩展名
                    // (URL 末段由对端/链接完全控制, 2026-12-02 深查 P3)
                    let fname = clamp_filename_bytes(&fname, 200);
                    let dir = match webview.app_handle().path().download_dir() {
                        Ok(d) => d,
                        // 移动端无系统下载目录概念时退回应用专属目录
                        Err(_) => match webview.app_handle().path().app_data_dir() {
                            Ok(d) => d.join("downloads"),
                            Err(_) => return false,
                        },
                    };
                    let _ = std::fs::create_dir_all(&dir);
                    // 同名不静默覆盖: stem(1).ext 顺延(审查回归 —— 原实现直接 join,
                    // Downloads 里的同名旧文件可能被无声替换)
                    let mut target = dir.join(&fname);
                    // symlink_metadata 能识别悬垂符号链接; Path::exists() 会跟随链接
                    // 返回 false, 让下载写入悬垂链接指向的目录之外。
                    if std::fs::symlink_metadata(&target).is_ok() {
                        let (stem, ext) = match fname.rsplit_once('.') {
                            Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
                            _ => (fname.clone(), String::new()),
                        };
                        for i in 1..10000u32 {
                            let cand = dir.join(format!("{stem}({i}){ext}"));
                            if std::fs::symlink_metadata(&cand).is_err() {
                                target = cand;
                                break;
                            }
                        }
                    }
                    *destination = target;
                    true
                }
                tauri::webview::DownloadEvent::Finished { path, success, .. } => {
                    let saved = path.as_deref().and_then(|p| p.to_str());
                    let _ = webview.emit(
                        "download://done",
                        serde_json::json!({ "success": success, "path": saved }),
                    );
                    true
                }
                _ => true,
            })
            .build()
            .map_err(|e| format!("创建主窗口失败: {e}"))?;
            // ---- 托盘 + 关窗收纳(桌面专属; 移动端无托盘概念) ----
            #[cfg(desktop)]
            {
                // ---- 托盘:显示主窗口 / 启停服务 / 打开网页 / 退出 ----
                // 托盘初始化失败(Linux 无 StatusNotifier、DBus 异常、图标缺失)不能拖垮
                // 主窗与局域网服务: 包成独立 Result, 失败只记录并继续。
                let tray_result: tauri::Result<()> = (|| {
                    let show = MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
                    let copy =
                        MenuItem::with_id(app, "copy-address", "复制访问地址", true, None::<&str>)?;
                    let stop_share = MenuItem::with_id(
                        app,
                        "stop-share",
                        "结束共享桌面（本地）",
                        true,
                        None::<&str>,
                    )?;
                    let toggle =
                        MenuItem::with_id(app, "toggle", "启动/停止服务", true, None::<&str>)?;
                    let web = MenuItem::with_id(app, "web", "打开网页", true, None::<&str>)?;
                    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
                    let menu =
                        Menu::with_items(app, &[&show, &copy, &stop_share, &toggle, &web, &quit])?;
                    if !server::open_lan() {
                        let enable = MenuItem::with_id(
                            app,
                            "enable-lan",
                            "允许局域网访问（下次启动服务生效）",
                            true,
                            None::<&str>,
                        )?;
                        menu.insert(&enable, 3)?;
                    }
                    let mut tray = TrayIconBuilder::with_id("main-tray")
                        .tooltip(config::APP_NAME)
                        .menu(&menu)
                        // 关掉"左键弹菜单": macOS 上挂了 menu 后左键会直接进入菜单追踪, Click 事件
                        // 到不了 handler; 关掉后两平台统一为 左键=唤窗 / 右键=菜单
                        .show_menu_on_left_click(false)
                        // 左键点击托盘图标 → 唤出主窗口(右键为菜单); 关窗通知文案承诺了这条路径
                        .on_tray_icon_event(|tray, event| {
                            if let tauri::tray::TrayIconEvent::Click {
                                button: tauri::tray::MouseButton::Left,
                                button_state: tauri::tray::MouseButtonState::Up,
                                ..
                            } = event
                            {
                                show_main_window(tray.app_handle());
                            }
                        })
                        .on_menu_event(|app, ev| match ev.id().as_ref() {
                            "quit" => request_desktop_exit(app, 0),
                            "show" => show_main_window(app),
                            "copy-address" => {
                                let _ = copy_access_address(app);
                            }
                            "stop-share" => {
                                let app = app.clone();
                                std::thread::spawn(move || {
                                    let stopped = share::emergency_stop_from_local();
                                    let message = if stopped {
                                        "共享桌面已在本机结束，输入租约与恢复凭证已销毁"
                                    } else {
                                        "当前没有正在运行的共享桌面会话"
                                    };
                                    let _ = app
                                        .notification()
                                        .builder()
                                        .title(config::APP_NAME)
                                        .body(message)
                                        .show();
                                });
                            }
                            "enable-lan" => {
                                let app = app.clone();
                                std::thread::spawn(move || {
                                    let message = match server::set_open_lan(true) {
                                        Ok(()) => {
                                            "已保存。下次启动服务时将允许局域网访问。".to_string()
                                        }
                                        Err(e) => e,
                                    };
                                    let _ = app
                                        .notification()
                                        .builder()
                                        .title(config::APP_NAME)
                                        .body(message)
                                        .show();
                                });
                            }
                            "toggle" => {
                                // 托盘回调运行在事件循环线程: start/stop 可能阻塞数秒,
                                // 必须放到工作线程, 否则整个托盘/窗口无响应
                                std::thread::spawn(|| {
                                    if server::is_running() {
                                        server::stop();
                                    } else {
                                        // 回放用户最近指定的端口: start(None) 会漂移回默认 1688,
                                        // 已复制给手机的地址/二维码静默失效
                                        let _ = server::start(server::last_preferred_port());
                                    }
                                });
                            }
                            "web" => {
                                // 安全模式(仅 127.0.0.1)下不能打开局域网 IP —— 必然连接失败;
                                // web_url 按实际监听地址选择回环/局域网地址
                                let url = server::web_url();
                                if !url.is_empty() {
                                    let _ = server::open_with_system(&url);
                                }
                            }
                            _ => {}
                        });
                    // 有配置图标就用(未生成 icons 时托盘无图标,不影响功能)
                    if let Some(icon) = app.default_window_icon() {
                        tray = tray.icon(icon.clone());
                    }
                    tray.build(app)?;
                    TRAY_OK.store(true, std::sync::atomic::Ordering::Relaxed);
                    Ok(())
                })();
                if let Err(e) = tray_result {
                    eprintln!("[wft] 托盘初始化失败(不影响文件服务): {e}");
                }
                // 悬浮球右键菜单(独立原生菜单)的事件: 只处理两个球菜单项, 托盘菜单仍由上方 TrayIcon 处理
                app.on_menu_event(|app, event| match event.id().as_ref() {
                    "pet-open-folder" => {
                        if let Some(dir) = server::share_dir().to_str() {
                            let _ = server::open_with_system(dir);
                        }
                    }
                    "pet-copy-address" => {
                        let _ = copy_access_address(app);
                    }
                    _ => {}
                });

                // ---- 主窗口:关窗收到托盘 ----
                if let Some(w) = app.get_webview_window("main") {
                    let w2 = w.clone();
                    w.on_window_event(move |event| main_window_event(&w2, event));
                    // 窗口在 tauri.conf 中默认隐藏(visible:false), 防止自启时先创建可见窗口再隐藏的闪屏;
                    // 手动启动(无 --hidden)不再立即 show —— 等前端挂载完成发 main://ready 再显示:
                    // webview 加载不依赖 show(隐藏窗照常跑页, 见 pet 窗), 后置显示不拖慢内容,
                    // 只消灭「空壳先出、内容后蹦」的0.3~0.9s 断层(启动要快准狠)。
                    // 2s 兜底: 前端异常时仍然显示, 宁可空壳也不让窗口永远不可见。
                    // 自启(--hidden)不注册不兜底, 保持隐藏收进托盘(唤窗走 show_main_window, 与此无关)
                    if !std::env::args_os().any(|a| a == "--hidden") {
                        use std::sync::atomic::Ordering;
                        // shown 状态与托盘唤窗共用 MAIN_SHOWN: 用户若在 2s 内主动收进托盘,
                        // 兜底定时器不会再把他弹回来(旧实现各自维护独立标志)
                        let handle = app.handle().clone();
                        let l_handle = handle.clone();
                        app.listen("main://ready", move |_| {
                            if !MAIN_SHOWN.swap(true, Ordering::SeqCst) {
                                if let Some(w) = l_handle.get_webview_window("main") {
                                    let _ = w.show();
                                }
                            }
                        });
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(2000));
                            if !MAIN_SHOWN.swap(true, Ordering::SeqCst) {
                                if let Some(w) = handle.get_webview_window("main") {
                                    let _ = w.show();
                                }
                            }
                        });
                    }
                }

                // Pet 窗关闭只隐藏：主窗口托盘化后，独立扫码 Pet 仍留在桌面。
                // 同时广播开关关闭 —— 否则前端 qrFloatEnabled 仍为 true，主窗状态轮询
                // 2.5s 内会把 Pet 重新拉起，且 CC设置开关/侧栏恢复入口不同步(与 ✕ 同一问题)。
                if let Some(pet) = app.get_webview_window("qr-pet") {
                    let pet2 = pet.clone();
                    pet.on_window_event(move |event| {
                        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                            api.prevent_close();
                            let _ = pet2.hide();
                            let _ = pet2.emit(
                                "qr-float://changed",
                                serde_json::json!({ "enabled": false }),
                            );
                            // 同步落盘开关(只广播+localStorage 的话重启会按 pref 复活,
                            // 违背"重启后仍保持关闭"; 设置页路径本来就双写)
                            // 用已有的原子写(临时文件 + rename + 0600): 裸写掉电会留下空/半截
                            // pref, 重启后悬浮码按旧值复活, 与设置页开关状态不一致(审查 F7)
                            // 目录与 pref_path() 同源(server::ui_pref_dir() 优先): debug 构建
                            // 的 ui_pref_dir 是 com.ccflash.app.debug 而 app_config_dir 是
                            // com.ccflash.app —— 旧实现写后者、前端经 load_text_pref_cmd 读
                            // 前者, 关闭状态重启即复活(2026-12-15 深检 A1)
                            let qr_pref_dir = crate::server::chat::ui_pref_dir()
                                .or_else(|| pet2.app_handle().path().app_config_dir().ok());
                            if let Some(dir) = qr_pref_dir {
                                if let Err(e) =
                                    write_text_atomic(&dir.join("pref-qr-float-enabled"), "0")
                                {
                                    eprintln!("[qr-float] 写入关闭状态失败: {e}");
                                }
                            }
                        }
                    });
                }
            } // #[cfg(desktop)]

            // ---- 自动拉起局域网服务(端口被占用自动 +1 重试) ----
            // Android/iOS 壳只是“访问电脑服务”的客户端形态，不应把手机本机目录
            // 暴露到所属 Wi-Fi。服务托管与共享目录控制只在真实桌面启用。
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            {
                let generation = server::stop_generation();
                std::thread::spawn(move || {
                    // 不让网络盘上的启动扫描阻塞首帧。
                    match server::autostart_at_generation(generation) {
                        Ok(port) => {
                            eprintln!("[wft] 服务已启动: http://{}:{port}", server::lan_ip())
                        }
                        Err(e) => {
                            eprintln!("[wft] 服务启动失败: {e}");
                            crate::server::push_log_err(format!("服务自启动失败：{e}"));
                        }
                    }
                });
            }
            // 移动端也作为独立节点启动本地 HTTP 服务 + UDP 发现:
            // 移动端自 v1.2.4 起默认开放局域网 + 自动令牌兜底鉴权, 手机可被
            // 桌面/其他手机发现, 也能作为共享文件/聊天的本机端点。
            #[cfg(target_os = "ios")]
            {
                let generation = server::stop_generation();
                std::thread::spawn(move || match server::autostart_at_generation(generation) {
                    Ok(port) => eprintln!("[wft] 移动端本地服务已启动: http://127.0.0.1:{port}"),
                    Err(e) => eprintln!("[wft] 移动端本地服务启动失败: {e}"),
                });
            }
            #[cfg(target_os = "android")]
            {
                use tauri::Manager;
                #[derive(serde::Deserialize)]
                struct RequestedStop {
                    stopped: bool,
                }
                let generation = server::stop_generation();
                let pref = app.state::<AndroidLocalServicePreferences>();
                match pref
                    .inner()
                    .0
                    .run_mobile_plugin::<RequestedStop>("requestedStop", ())
                {
                    Ok(RequestedStop { stopped: false }) => {
                        std::thread::spawn(move || {
                            match server::autostart_at_generation(generation) {
                                Ok(port) => {
                                    eprintln!("[wft] 移动端本地服务已启动: http://127.0.0.1:{port}")
                                }
                                Err(e) => eprintln!("[wft] 移动端本地服务启动失败: {e}"),
                            }
                        });
                    }
                    Ok(RequestedStop { stopped: true }) => {}
                    Err(e) => eprintln!("[wft] 无法读取本机服务偏好，已跳过自动启动: {e}"),
                }
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            #[cfg(desktop)]
            if let tauri::RunEvent::ExitRequested { api, code, .. } = &event {
                if !DESKTOP_EXIT_READY.load(std::sync::atomic::Ordering::SeqCst) {
                    api.prevent_exit();
                    request_desktop_exit(app, code.unwrap_or(0));
                }
            }
            // 退出前同步落盘: 聊天/文件/剪贴板保存有 300ms 合并窗口,
            // 直接结束进程会把最后一条留在内存里。
            #[cfg(not(desktop))]
            if matches!(&event, tauri::RunEvent::ExitRequested { .. }) {
                // 先优雅停服(发 bye、回收在途上传/staging), 再补持久化快照。
                phone_mirror::shutdown();
                let _ = server::stop();
                server::flush_persistents();
            }
            // macOS: 关窗收到托盘后点程序坞图标 → applicationShouldHandleReopen 触发,
            // 重新显示主窗口(否则窗口已隐藏时 Dock 点击无反应)
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                show_main_window(app);
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (&app, &event);
        });
}

#[cfg(test)]
mod tests {
    use super::clamp_filename_bytes;

    #[test]
    fn short_names_untouched() {
        assert_eq!(clamp_filename_bytes("report.pdf", 200), "report.pdf");
        assert_eq!(clamp_filename_bytes("", 200), "");
    }

    #[test]
    fn long_name_truncated_keeping_extension() {
        let stem = "a".repeat(300);
        let out = clamp_filename_bytes(&format!("{stem}.pdf"), 200);
        assert!(out.len() <= 200);
        assert!(out.ends_with(".pdf")); // 最后一个点之后视为扩展名(.tar.gz 会保留 .gz, 符合常规)
        assert_eq!(out.len(), 200); // stem 截到 196 字节 + 4 字节扩展名, 正好填满上限
        assert!(out.starts_with("aaaa"));
    }

    #[test]
    fn multibyte_name_never_split_mid_char() {
        // 300 个中文 = 900 字节; 上限 200 → 切点必须落在字符边界, 结果是合法 UTF-8 且 ≤200 字节
        let out = clamp_filename_bytes(&"文".repeat(300), 200);
        assert!(out.len() <= 200);
        assert!(out.chars().all(|c| c == '文'));
        assert_eq!(out.chars().count(), 200 / 3);
    }

    #[test]
    fn long_extension_is_not_preserved() {
        // 扩展名超过 24 字节视为无意义, 整体截断
        let out = clamp_filename_bytes(&format!("x.{}", "e".repeat(60)), 40);
        assert!(out.len() <= 40);
    }
}
