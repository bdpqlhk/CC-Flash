#![allow(dead_code)]

#[cfg(feature = "share-input")]
use super::input_gate::InputEvent;
use crate::protocol::model::WorkerCapabilityState;
use super::permission::{probe_permissions, PermissionState};
use super::platform::{CapturedFrame, PlatformAdapter, PlatformError};
#[cfg(feature = "share-input")]
use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
#[cfg(feature = "share-input")]
use std::collections::HashSet;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use xcap::VideoRecorderOptions;
use xcap::{Monitor, VideoRecorder, Window};

const WINDOW_CAPTURE_INTERVAL: Duration = Duration::from_millis(33);

#[derive(Default)]
pub(crate) struct XcapCaptureAdapter {
    recorder: Option<VideoRecorder>,
    receiver: Option<xcap::FrameReceiver>,
    last_error: Option<String>,
    source_label: String,
    window: Option<Window>,
    window_started_at: Option<Instant>,
    last_window_capture: Option<Instant>,
    input_bounds: Option<(i32, i32, u32, u32)>,
    #[cfg(feature = "share-input")]
    enigo: Option<Enigo>,
    #[cfg(feature = "share-input")]
    input_epoch: u64,
    #[cfg(feature = "share-input")]
    pressed_keys: HashSet<Key>,
    #[cfg(feature = "share-input")]
    pressed_buttons: HashSet<Button>,
}

impl PlatformAdapter for XcapCaptureAdapter {
    fn probe(&mut self) -> WorkerCapabilityState {
        let permissions = probe_permissions();
        if permissions.screen_capture == PermissionState::Denied {
            return capability_state(
                false,
                "未授予屏幕录制权限",
                permissions.screen_capture,
                permissions.input_access,
            );
        }
        if let Some(error) = self.last_error.as_deref() {
            return capability_state(
                false,
                &format!("屏幕采集不可用: {error}"),
                permissions.screen_capture,
                permissions.input_access,
            );
        }
        let monitors = Monitor::all().unwrap_or_default();
        let windows = Window::all().unwrap_or_default();
        match (!monitors.is_empty(), !windows.is_empty()) {
            (true, _) | (false, true) => capability_state(
                true,
                "屏幕与窗口采集可用",
                permissions.screen_capture,
                permissions.input_access,
            ),
            (false, false) => capability_state(
                false,
                "没有可采集的显示器或窗口",
                permissions.screen_capture,
                permissions.input_access,
            ),
        }
    }

    fn start_capture(
        &mut self,
        source: &str,
        label: &str,
        target: Option<&str>,
    ) -> Result<(), PlatformError> {
        let _ = self.stop_capture();
        match source {
            "screen" => self.start_monitor_capture(label, target),
            "window" => self.start_window_capture(label, target),
            _ => {
                self.last_error = Some(format!("不支持的共享来源: {source}"));
                Err(PlatformError::Unsupported)
            }
        }
    }

    fn stop_capture(&mut self) -> Result<(), PlatformError> {
        if let Some(recorder) = self.recorder.take() {
            let _ = recorder.stop();
        }
        self.receiver = None;
        self.window = None;
        self.window_started_at = None;
        self.last_window_capture = None;
        self.input_bounds = None;
        Ok(())
    }

    fn enable_input(&mut self, epoch: u64) -> Result<(), PlatformError> {
        #[cfg(feature = "share-input")]
        {
            let permissions = probe_permissions();
            if permissions.input_access == PermissionState::Denied {
                return Err(PlatformError::PermissionRequired);
            }
            let enigo = Enigo::new(&Settings::default())
                .map_err(|_| PlatformError::TemporarilyUnavailable)?;
            self.enigo = Some(enigo);
            self.input_epoch = epoch;
            self.pressed_keys.clear();
            self.pressed_buttons.clear();
            Ok(())
        }
        #[cfg(not(feature = "share-input"))]
        {
            let _ = epoch;
            Err(PlatformError::Unsupported)
        }
    }

    fn release_all(&mut self, _reason: &str) -> Result<(), PlatformError> {
        #[cfg(feature = "share-input")]
        if let Some(enigo) = self.enigo.as_mut() {
            for button in self.pressed_buttons.drain() {
                let _ = enigo.button(button, Direction::Release);
            }
            for key in self.pressed_keys.drain() {
                let _ = enigo.key(key, Direction::Release);
            }
        }
        Ok(())
    }

    #[cfg(feature = "share-input")]
    fn apply_input(&mut self, event: &InputEvent) -> Result<(), PlatformError> {
        #[cfg(target_os = "windows")]
        if super::platform_guard::secure_desktop_active() {
            let _ = self.release_all("secure-desktop");
            return Err(PlatformError::PermissionRequired);
        }
        if matches!(event, InputEvent::ReleaseAll) {
            return self.release_all("remote-input");
        }
        let Some(enigo) = self.enigo.as_mut() else {
            return Err(PlatformError::TemporarilyUnavailable);
        };
        let result = match event {
            InputEvent::PointerMove { x, y } => {
                let (origin_x, origin_y, width, height) = if let Some(bounds) = self.input_bounds {
                    bounds
                } else {
                    let (width, height) = enigo
                        .main_display()
                        .map_err(|_| PlatformError::TemporarilyUnavailable)?;
                    (0, 0, width.max(1) as u32, height.max(1) as u32)
                };
                let target_x = origin_x
                    + (x.clamp(0.0, 1.0) * (width.saturating_sub(1) as f32)).round() as i32;
                let target_y = origin_y
                    + (y.clamp(0.0, 1.0) * (height.saturating_sub(1) as f32)).round() as i32;
                enigo.move_mouse(target_x, target_y, Coordinate::Abs)
            }
            InputEvent::PointerDelta { dx, dy } => enigo.move_mouse(*dx, *dy, Coordinate::Rel),
            InputEvent::PointerButton { button, down } => {
                let Some(button) = pointer_button(*button) else {
                    return Ok(());
                };
                let direction = if *down {
                    self.pressed_buttons.insert(button);
                    Direction::Press
                } else {
                    self.pressed_buttons.remove(&button);
                    Direction::Release
                };
                enigo.button(button, direction)
            }
            InputEvent::Wheel { dx, dy } => {
                let vertical = scroll_steps(*dy);
                if vertical != 0 && enigo.scroll(vertical, Axis::Vertical).is_err() {
                    return Err(PlatformError::TemporarilyUnavailable);
                }
                let horizontal = scroll_steps(*dx);
                if horizontal != 0 && enigo.scroll(horizontal, Axis::Horizontal).is_err() {
                    return Err(PlatformError::TemporarilyUnavailable);
                }
                Ok(())
            }
            InputEvent::Key { code, down } => {
                let Some(key) = key_for_code(code) else {
                    return Ok(());
                };
                let direction = if *down {
                    self.pressed_keys.insert(key);
                    Direction::Press
                } else {
                    self.pressed_keys.remove(&key);
                    Direction::Release
                };
                enigo.key(key, direction)
            }
            InputEvent::Text { text } => {
                let text: String = text
                    .chars()
                    .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\r' | '\t'))
                    .take(1024)
                    .collect();
                enigo.text(&text)
            }
            InputEvent::ReleaseAll => return Ok(()),
        };
        result.map_err(|_| PlatformError::TemporarilyUnavailable)
    }

    fn poll_frame(&mut self, timeout: Duration) -> Result<Option<CapturedFrame>, PlatformError> {
        if self.window.is_some() {
            return self.capture_window_frame();
        }
        let Some(receiver) = self.receiver.as_ref() else {
            return Ok(None);
        };
        match receiver.recv_timeout(timeout) {
            Ok(frame) => {
                if frame.width == 0
                    || frame.height == 0
                    || frame.raw.len() != frame.width as usize * frame.height as usize * 4
                {
                    self.last_error = Some("采集帧尺寸或像素长度非法".into());
                    return Err(PlatformError::TemporarilyUnavailable);
                }
                Ok(Some(CapturedFrame {
                    width: frame.width,
                    height: frame.height,
                    timestamp: frame.timestamp,
                    raw: frame.raw,
                }))
            }
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                self.last_error = Some("屏幕采集帧通道已关闭".into());
                Err(PlatformError::TemporarilyUnavailable)
            }
        }
    }
}

impl XcapCaptureAdapter {
    fn start_monitor_capture(
        &mut self,
        label: &str,
        target: Option<&str>,
    ) -> Result<(), PlatformError> {
        let monitors = Monitor::all().map_err(|error| {
            self.last_error = Some(format!("无法枚举显示器: {error}"));
            PlatformError::TemporarilyUnavailable
        })?;
        let wanted_id = target_id(target, "display:");
        let monitor = monitors
            .iter()
            .find(|monitor| wanted_id.is_some_and(|id| monitor.id().ok() == Some(id)))
            .or_else(|| {
                let wanted = normalize_label(label);
                (!wanted.is_empty()).then(|| {
                    monitors.iter().find(|monitor| {
                        monitor
                            .friendly_name()
                            .or_else(|_| monitor.name())
                            .map(|name| normalize_label(&name) == wanted)
                            .unwrap_or(false)
                    })
                })?
            })
            .or_else(|| {
                monitors
                    .iter()
                    .find(|monitor| monitor.is_primary().unwrap_or(false))
            })
            .or_else(|| monitors.first())
            .ok_or_else(|| {
                self.last_error = Some("没有可采集的显示器".into());
                PlatformError::TemporarilyUnavailable
            })?;
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let recorder_result = {
            let options = VideoRecorderOptions::default()
                .fps(30)
                .captures_cursor(true)
                .excludes_own_windows(true)
                .output_size(xcap::OutputSize::Native)
                .channel_capacity(1);
            monitor.video_recorder_with_options(options)
        };
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let recorder_result = monitor.video_recorder();
        let (recorder, receiver) = recorder_result.map_err(|error| {
            self.last_error = Some(format!("创建屏幕采集器失败: {error}"));
            PlatformError::PermissionRequired
        })?;
        recorder.start().map_err(|error| {
            self.last_error = Some(format!("启动屏幕采集失败: {error}"));
            PlatformError::PermissionRequired
        })?;
        self.recorder = Some(recorder);
        self.receiver = Some(receiver);
        self.source_label = label.to_string();
        self.window = None;
        self.input_bounds = Some((
            monitor.x().unwrap_or(0),
            monitor.y().unwrap_or(0),
            monitor.width().unwrap_or(1),
            monitor.height().unwrap_or(1),
        ));
        self.last_error = None;
        Ok(())
    }

    fn start_window_capture(
        &mut self,
        label: &str,
        target: Option<&str>,
    ) -> Result<(), PlatformError> {
        let windows = Window::all().map_err(|error| {
            self.last_error = Some(format!("无法枚举窗口: {error}"));
            PlatformError::TemporarilyUnavailable
        })?;
        let wanted_id = target_id(target, "window:");
        let wanted_label = normalize_label(label);
        let window = windows
            .iter()
            .find(|window| wanted_id.is_some_and(|id| window.id().ok() == Some(id)))
            .or_else(|| {
                (!wanted_label.is_empty()).then(|| {
                    windows.iter().find(|window| {
                        window
                            .title()
                            .map(|title| {
                                let title = normalize_label(&title);
                                title == wanted_label || title.contains(&wanted_label)
                            })
                            .unwrap_or(false)
                    })
                })?
            })
            .or_else(|| {
                windows
                    .iter()
                    .find(|window| window.is_focused().unwrap_or(false))
            })
            .or_else(|| {
                windows.iter().find(|window| {
                    !window.is_minimized().unwrap_or(false)
                        && window
                            .title()
                            .map(|title| !title.trim().is_empty())
                            .unwrap_or(false)
                })
            })
            .cloned()
            .ok_or_else(|| {
                self.last_error = Some(if label.trim().is_empty() {
                    "没有可采集的窗口".into()
                } else {
                    format!("未找到窗口: {label}")
                });
                PlatformError::TemporarilyUnavailable
            })?;
        self.window = Some(window);
        self.window_started_at = Some(Instant::now());
        self.last_window_capture = None;
        self.refresh_window_bounds();
        self.recorder = None;
        self.receiver = None;
        self.source_label = label.to_string();
        self.last_error = None;
        Ok(())
    }

    fn capture_window_frame(&mut self) -> Result<Option<CapturedFrame>, PlatformError> {
        let now = Instant::now();
        if self
            .last_window_capture
            .is_some_and(|last| now.saturating_duration_since(last) < WINDOW_CAPTURE_INTERVAL)
        {
            return Ok(None);
        }
        self.refresh_window_bounds();
        let Some(window) = self.window.as_ref() else {
            return Ok(None);
        };
        let image = window.capture_image().map_err(|error| {
            self.last_error = Some(format!("窗口采集失败: {error}"));
            PlatformError::TemporarilyUnavailable
        })?;
        if image.width() == 0 || image.height() == 0 {
            self.last_error = Some("窗口采集返回空画面".into());
            return Err(PlatformError::TemporarilyUnavailable);
        }
        self.last_window_capture = Some(now);
        let timestamp = self
            .window_started_at
            .map(|started| now.saturating_duration_since(started))
            .unwrap_or_default();
        Ok(Some(CapturedFrame {
            width: image.width(),
            height: image.height(),
            timestamp,
            raw: image.into_raw(),
        }))
    }

    fn refresh_window_bounds(&mut self) {
        let Some(window) = self.window.as_ref() else {
            self.input_bounds = None;
            return;
        };
        self.input_bounds = Some((
            window.x().unwrap_or(0),
            window.y().unwrap_or(0),
            window.width().unwrap_or(1),
            window.height().unwrap_or(1),
        ));
    }
}

fn capability_state(
    capture: bool,
    reason: &str,
    screen_access: PermissionState,
    input_access: PermissionState,
) -> WorkerCapabilityState {
    WorkerCapabilityState {
        capture,
        encode: false,
        webrtc: false,
        input: input_supported(input_access),
        platform: std::env::consts::OS.into(),
        reason: reason.into(),
        screen_permission: screen_access.as_str().into(),
        input_permission: input_access.as_str().into(),
    }
}

fn input_supported(access: PermissionState) -> bool {
    #[cfg(feature = "share-input")]
    {
        access != PermissionState::Denied
    }
    #[cfg(not(feature = "share-input"))]
    {
        let _ = access;
        false
    }
}

fn target_id(target: Option<&str>, prefix: &str) -> Option<u32> {
    target?.strip_prefix(prefix)?.parse::<u32>().ok()
}

fn normalize_label(value: &str) -> String {
    value.trim().to_lowercase()
}

#[cfg(feature = "share-input")]
fn pointer_button(button: u8) -> Option<Button> {
    match button {
        0 => Some(Button::Left),
        1 => Some(Button::Middle),
        2 => Some(Button::Right),
        3 => Some(Button::Back),
        4 => Some(Button::Forward),
        _ => None,
    }
}

#[cfg(feature = "share-input")]
fn scroll_steps(delta: i32) -> i32 {
    if delta == 0 {
        return 0;
    }
    let sign = delta.signum();
    (delta.abs().saturating_add(119) / 120).saturating_mul(sign)
}

#[cfg(feature = "share-input")]
fn key_for_code(code: &str) -> Option<Key> {
    if let Some(letter) = code.strip_prefix("Key") {
        let mut chars = letter.chars();
        let ch = chars.next()?.to_ascii_lowercase();
        return chars.next().is_none().then_some(Key::Unicode(ch));
    }
    if let Some(digit) = code.strip_prefix("Digit") {
        let mut chars = digit.chars();
        let ch = chars.next()?;
        return (chars.next().is_none() && ch.is_ascii_digit()).then_some(Key::Unicode(ch));
    }
    Some(match code {
        "Enter" | "NumpadEnter" => Key::Return,
        "Escape" => Key::Escape,
        "Backspace" => Key::Backspace,
        "Tab" => Key::Tab,
        "Space" => Key::Space,
        "Delete" => Key::Delete,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        "ArrowLeft" => Key::LeftArrow,
        "ArrowRight" => Key::RightArrow,
        "ArrowUp" => Key::UpArrow,
        "ArrowDown" => Key::DownArrow,
        "ShiftLeft" | "ShiftRight" => Key::Shift,
        "ControlLeft" | "ControlRight" => Key::Control,
        "AltLeft" | "AltRight" => Key::Alt,
        "MetaLeft" | "MetaRight" => Key::Meta,
        "CapsLock" => Key::CapsLock,
        "F1" => Key::F1,
        "F2" => Key::F2,
        "F3" => Key::F3,
        "F4" => Key::F4,
        "F5" => Key::F5,
        "F6" => Key::F6,
        "F7" => Key::F7,
        "F8" => Key::F8,
        "F9" => Key::F9,
        "F10" => Key::F10,
        "F11" => Key::F11,
        "F12" => Key::F12,
        "Minus" => Key::Unicode('-'),
        "Equal" => Key::Unicode('='),
        "BracketLeft" => Key::Unicode('['),
        "BracketRight" => Key::Unicode(']'),
        "Backslash" => Key::Unicode('\\'),
        "Semicolon" => Key::Unicode(';'),
        "Quote" => Key::Unicode('\''),
        "Comma" => Key::Unicode(','),
        "Period" => Key::Unicode('.'),
        "Slash" => Key::Unicode('/'),
        "Backquote" => Key::Unicode('`'),
        _ => return None,
    })
}


/// 共享来源枚举(显示器 + 可共享窗口): 引擎以 `--list-sources` 子命令形态被主程序
/// 调用, stdout 输出一份 JSON 后退出 —— 源枚举随能力包走, 主包不再链接 xcap。
pub fn list_sources_json() -> Result<serde_json::Value, String> {
    let monitors = xcap::Monitor::all()
        .map_err(|error| format!("枚举显示器失败: {error:?}"))?
        .into_iter()
        .filter_map(|monitor| {
            let id = monitor.id().ok()?;
            Some(serde_json::json!({
                "id": format!("display:{id}"),
                "label": normalize_label(
                    &monitor
                        .friendly_name()
                        .or_else(|_| monitor.name())
                        .unwrap_or_else(|_| format!("显示器 {id}")),
                ),
                "width": monitor.width().unwrap_or(0),
                "height": monitor.height().unwrap_or(0),
                "primary": monitor.is_primary().unwrap_or(false),
            }))
        })
        .collect::<Vec<_>>();
    let windows = xcap::Window::all()
        .map_err(|error| format!("枚举窗口失败: {error:?}"))?
        .into_iter()
        .filter_map(|window| {
            let id = window.id().ok()?;
            let title = normalize_label(&window.title().ok()?);
            if title.is_empty() || window.is_minimized().unwrap_or(false) {
                return None;
            }
            Some(serde_json::json!({
                "id": format!("window:{id}"),
                "label": title,
                "appName": normalize_label(&window.app_name().unwrap_or_default()),
                "width": window.width().unwrap_or(0),
                "height": window.height().unwrap_or(0),
                "focused": window.is_focused().unwrap_or(false),
            }))
        })
        .take(80)
        .collect::<Vec<_>>();
    Ok(serde_json::json!({ "monitors": monitors, "windows": windows }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_probe_never_reports_unimplemented_media_transport() {
        let mut adapter = XcapCaptureAdapter::default();
        let capabilities = adapter.probe();
        assert!(!capabilities.encode);
        assert!(!capabilities.webrtc);
    }

    #[cfg(feature = "share-input")]
    #[test]
    fn maps_browser_input_codes_without_platform_assumptions() {
        assert_eq!(key_for_code("KeyA"), Some(Key::Unicode('a')));
        assert_eq!(key_for_code("ArrowLeft"), Some(Key::LeftArrow));
        assert_eq!(key_for_code("ControlLeft"), Some(Key::Control));
        assert_eq!(key_for_code("UnknownKey"), None);
        assert_eq!(scroll_steps(1), 1);
        assert_eq!(scroll_steps(-1), -1);
        assert_eq!(scroll_steps(240), 2);
    }

    #[test]
    fn parses_stable_source_targets() {
        assert_eq!(target_id(Some("display:42"), "display:"), Some(42));
        assert_eq!(target_id(Some("window:7"), "window:"), Some(7));
        assert_eq!(target_id(Some("window:nope"), "window:"), None);
        assert_eq!(target_id(None, "window:"), None);
        assert_eq!(normalize_label("  Figma  "), "figma");
    }
}
