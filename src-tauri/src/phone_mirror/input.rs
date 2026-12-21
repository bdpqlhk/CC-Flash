#![cfg_attr(target_os = "linux", allow(dead_code))] // Linux 目标: 消费端在其他平台门控内, 允许跨平台死代码(2026-12-21 CI)
use serde::{Deserialize, Serialize};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const INPUT_QUEUE_CAPACITY: usize = 128;
/// Reset 释放事件的有限重试预算(队列满时): 100×20ms ≈ 2s 上限, 不阻塞会话停止太久
const RESET_RETRY_LIMIT: usize = 100;
const RESET_RETRY_INTERVAL: Duration = Duration::from_millis(20);

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TouchPhase {
    Down,
    Move,
    Up,
    Cancel,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum InputEvent {
    Touch {
        phase: TouchPhase,
        x: f64,
        y: f64,
        width: u32,
        height: u32,
    },
    /// 指针位移增量(仅 ESP32 相对指针): 前端把 Mac 鼠标在视频上的位移
    /// (手机点单位)直通下发, 圆点跟随手部移动 —— 无绝对目标即无模型偏差,
    /// AssistiveTouch 圆点与 Mac 光标天然合一。绝对触控路径忽略。
    PointerDelta {
        dx: f64,
        dy: f64,
    },
    /// 指针按键(仅 ESP32 相对指针): true=左键按下, false=释放。
    /// 圆点已在指针位置(增量跟随), 按键无需坐标。绝对触控路径忽略。
    PointerButton {
        down: bool,
    },
    Scroll {
        x: f64,
        y: f64,
        width: u32,
        height: u32,
        horizontal: f64,
        vertical: f64,
    },
    Key {
        code: u32,
        down: bool,
        #[serde(default)]
        meta: u32,
    },
    Text {
        text: String,
    },
    Reset,
}

impl InputEvent {
    pub(crate) fn validate(&self) -> Result<(), String> {
        let point = |x: f64, y: f64, width: u32, height: u32| {
            x.is_finite()
                && y.is_finite()
                && (0.0..=1.0).contains(&x)
                && (0.0..=1.0).contains(&y)
                && (1..=16384).contains(&width)
                && (1..=16384).contains(&height)
        };
        let valid = match self {
            Self::Touch {
                x,
                y,
                width,
                height,
                ..
            } => point(*x, *y, *width, *height),
            Self::PointerDelta { dx, dy } => {
                dx.is_finite()
                    && dy.is_finite()
                    && dx.abs() <= 4096.0
                    && dy.abs() <= 4096.0
            }
            Self::PointerButton { .. } => true,
            Self::Scroll {
                x,
                y,
                width,
                height,
                horizontal,
                vertical,
            } => {
                point(*x, *y, *width, *height)
                    && horizontal.is_finite()
                    && vertical.is_finite()
                    && (-16.0..=16.0).contains(horizontal)
                    && (-16.0..=16.0).contains(vertical)
            }
            Self::Key { code, meta, .. } => *code <= 1024 && *meta <= 0xffff,
            Self::Text { text } => !text.is_empty() && text.len() <= 4096 && !text.contains('\0'),
            Self::Reset => true,
        };
        if valid {
            Ok(())
        } else {
            Err("手机输入参数无效".into())
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlCapabilities {
    pub(crate) available: bool,
    pub(crate) pointer: bool,
    pub(crate) keyboard: bool,
    pub(crate) text: bool,
    /// 相对位移指针(ESP32 HID): 前端走位移增量直通(PointerDelta/PointerButton),
    /// 绝对触控(安卓/鸿蒙)走 Touch 坐标。前端据此切换事件形态。
    pub(crate) relative: bool,
    pub(crate) detail: Option<String>,
}

impl ControlCapabilities {
    pub(crate) fn unavailable(detail: impl Into<String>) -> Self {
        Self {
            available: false,
            pointer: false,
            keyboard: false,
            text: false,
            relative: false,
            detail: Some(detail.into()),
        }
    }

    pub(crate) fn pointer(keyboard: bool, text: bool) -> Self {
        Self {
            available: true,
            pointer: true,
            keyboard,
            text,
            relative: false,
            detail: None,
        }
    }

    /// 相对位移指针能力(ESP32): 前端以 PointerDelta/PointerButton 驱动圆点。
    pub(crate) fn pointer_relative(keyboard: bool, text: bool) -> Self {
        Self {
            available: true,
            pointer: true,
            keyboard,
            text,
            relative: true,
            detail: None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct InputHandle {
    sender: SyncSender<InputEvent>,
    capabilities: Arc<Mutex<ControlCapabilities>>,
    failed: Arc<Mutex<Option<String>>>,
}

/// 不持有 sender 的能力位发布器：监督式通道（如 ESP32 插拔接管）在输入线程之外发现/附加/断线，
/// 需要实时改写 handle 内部能力位（`manager::input` 门禁与 `snapshot` 读的都是它，不是 RuntimeStatus）。
/// 不持有 sender 是硬约束：输入线程靠 sender 全部 drop 退出，监督线程若持有 handle 会把它永远续命。
#[derive(Clone)]
pub(crate) struct CapabilitiesPublisher(Arc<Mutex<ControlCapabilities>>);

impl CapabilitiesPublisher {
    pub(crate) fn publish(&self, capabilities: ControlCapabilities) {
        *self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = capabilities;
    }
}

impl InputHandle {
    pub(crate) fn capabilities_publisher(&self) -> CapabilitiesPublisher {
        CapabilitiesPublisher(Arc::clone(&self.capabilities))
    }

    pub(crate) fn spawn(
        thread_name: String,
        capabilities: ControlCapabilities,
        mut dispatch: impl FnMut(InputEvent) -> Result<(), String> + Send + 'static,
    ) -> Result<Self, String> {
        let (sender, receiver) = sync_channel(INPUT_QUEUE_CAPACITY);
        let capabilities = Arc::new(Mutex::new(capabilities));
        let failed = Arc::new(Mutex::new(None));
        let worker_failed = Arc::clone(&failed);
        thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                while let Ok(event) = receiver.recv() {
                    if let Err(error) = dispatch(event) {
                        *worker_failed
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(error);
                        return;
                    }
                }
            })
            .map_err(|error| format!("启动手机输入线程失败: {error}"))?;
        Ok(Self {
            sender,
            capabilities,
            failed,
        })
    }

    pub(crate) fn spawn_deferred(
        thread_name: String,
        initial: ControlCapabilities,
        initialize: impl FnOnce() -> Result<
                (
                    ControlCapabilities,
                    Box<dyn FnMut(InputEvent) -> Result<(), String> + Send>,
                ),
                String,
            > + Send
            + 'static,
        notify: impl Fn(ControlCapabilities) + Send + 'static,
    ) -> Result<Self, String> {
        let (sender, receiver) = sync_channel(INPUT_QUEUE_CAPACITY);
        let capabilities = Arc::new(Mutex::new(initial));
        let worker_capabilities = Arc::clone(&capabilities);
        let failed = Arc::new(Mutex::new(None));
        let worker_failed = Arc::clone(&failed);
        thread::Builder::new()
            .name(thread_name)
            .spawn(move || match initialize() {
                Ok((ready, mut dispatch)) => {
                    *worker_capabilities
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = ready.clone();
                    notify(ready);
                    while let Ok(event) = receiver.recv() {
                        if let Err(error) = dispatch(event) {
                            *worker_failed
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                                Some(error.clone());
                            let unavailable = ControlCapabilities::unavailable(error);
                            *worker_capabilities
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                                unavailable.clone();
                            notify(unavailable);
                            return;
                        }
                    }
                }
                Err(error) => {
                    let unavailable = ControlCapabilities::unavailable(error.clone());
                    *worker_capabilities
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = unavailable.clone();
                    *worker_failed
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(error);
                    notify(unavailable);
                }
            })
            .map_err(|error| format!("启动手机输入线程失败: {error}"))?;
        Ok(Self {
            sender,
            capabilities,
            failed,
        })
    }

    pub(crate) fn capabilities(&self) -> ControlCapabilities {
        self.capabilities
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn send(&self, event: InputEvent) -> Result<(), String> {
        event.validate()?;
        if let Some(error) = self
            .failed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        {
            return Err(error);
        }
        match self.sender.try_send(event) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(InputEvent::Touch {
                phase: TouchPhase::Move,
                ..
            })) => Ok(()),
            Err(TrySendError::Full(_)) => Err("手机输入通道繁忙，请稍后重试".into()),
            Err(TrySendError::Disconnected(_)) => Err("手机输入通道已经关闭".into()),
        }
    }

    pub(crate) fn reset(&self) {
        // Reset 是释放语义(松开手机侧保持按下的按键), 队列满时静默丢弃会让按键
        // 卡死到设备端自愈。receiver 归输入线程私有, 此处无法 drain(遍2 低-11),
        // 退化为有限重试: 消费端持续排空队列, 短暂等待通常能等到空位; 最终仍失败
        // 则 warn 留痕(尽力送达语义)。
        for attempt in 0..RESET_RETRY_LIMIT {
            match self.sender.try_send(InputEvent::Reset) {
                Ok(()) => return,
                Err(TrySendError::Disconnected(_)) => return,
                Err(TrySendError::Full(_)) => {
                    if attempt + 1 == RESET_RETRY_LIMIT {
                        crate::logs::push_log_warn(
                            "手机输入队列已满，停止会话的按键释放(Reset)未能送达，设备侧可能保持按键按下"
                                .into(),
                        );
                    } else {
                        thread::sleep(RESET_RETRY_INTERVAL);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_validation_rejects_out_of_bounds_and_oversized_payloads() {
        assert!(InputEvent::Touch {
            phase: TouchPhase::Down,
            x: 0.5,
            y: 0.5,
            width: 1080,
            height: 2400,
        }
        .validate()
        .is_ok());
        assert!(InputEvent::Touch {
            phase: TouchPhase::Move,
            x: 1.01,
            y: 0.5,
            width: 1080,
            height: 2400,
        }
        .validate()
        .is_err());
        assert!(InputEvent::Scroll {
            x: 0.5,
            y: 0.5,
            width: 1080,
            height: 2400,
            horizontal: 0.0,
            vertical: 17.0,
        }
        .validate()
        .is_err());
        assert!(InputEvent::Text {
            text: "x".repeat(4097)
        }
        .validate()
        .is_err());
    }

    #[test]
    fn full_move_queue_drops_stale_pointer_samples_but_not_release() {
        let (sender, receiver) = sync_channel(1);
        let handle = InputHandle {
            sender,
            capabilities: Arc::new(Mutex::new(ControlCapabilities::pointer(true, true))),
            failed: Arc::new(Mutex::new(None)),
        };
        assert!(handle
            .send(InputEvent::Touch {
                phase: TouchPhase::Move,
                x: 0.4,
                y: 0.5,
                width: 100,
                height: 200,
            })
            .is_ok());
        assert!(handle
            .send(InputEvent::Touch {
                phase: TouchPhase::Move,
                x: 0.5,
                y: 0.5,
                width: 100,
                height: 200,
            })
            .is_ok());
        assert!(handle
            .send(InputEvent::Touch {
                phase: TouchPhase::Up,
                x: 0.5,
                y: 0.5,
                width: 100,
                height: 200,
            })
            .is_err());
        drop(receiver);
    }

    #[test]
    fn deferred_input_handle_publishes_readiness() {
        let (gate_tx, gate_rx) = sync_channel::<()>(1);
        let (notify_tx, notify_rx) = sync_channel(1);
        let handle = InputHandle::spawn_deferred(
            "deferred-input-test".into(),
            ControlCapabilities::unavailable("starting"),
            move || {
                gate_rx.recv().map_err(|_| "gate closed".to_string())?;
                Ok((
                    ControlCapabilities::pointer(true, true),
                    Box::new(|_| Ok(())) as Box<dyn FnMut(InputEvent) -> Result<(), String> + Send>,
                ))
            },
            move |capabilities| {
                let _ = notify_tx.send(capabilities);
            },
        )
        .expect("spawn deferred input");
        assert!(!handle.capabilities().available);
        gate_tx.send(()).expect("release initializer");
        let ready = notify_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("ready notification");
        assert!(ready.available);
        assert!(handle.capabilities().available);
        handle.send(InputEvent::Reset).expect("ready input accepts");
    }

    #[test]
    fn deferred_input_handle_publishes_initialization_failure() {
        let (notify_tx, notify_rx) = sync_channel(1);
        let handle = InputHandle::spawn_deferred(
            "deferred-input-failure-test".into(),
            ControlCapabilities::unavailable("starting"),
            || Err("missing component".into()),
            move |capabilities| {
                let _ = notify_tx.send(capabilities);
            },
        )
        .expect("spawn deferred input");
        let unavailable = notify_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("failure notification");
        assert!(!unavailable.available);
        assert_eq!(unavailable.detail.as_deref(), Some("missing component"));
        assert!(handle.send(InputEvent::Reset).is_err());
    }

    #[test]
    fn capabilities_publisher_updates_handle_without_keeping_worker_alive() {
        struct ExitSignal(Option<SyncSender<()>>);
        impl Drop for ExitSignal {
            fn drop(&mut self) {
                if let Some(tx) = self.0.take() {
                    let _ = tx.send(());
                }
            }
        }
        let (notify_tx, notify_rx) = sync_channel(1);
        let (exited_tx, exited_rx) = sync_channel(1);
        let handle = InputHandle::spawn_deferred(
            "publisher-test".into(),
            ControlCapabilities::unavailable("starting"),
            move || {
                let signal = ExitSignal(Some(exited_tx)); // dispatch 闭包 drop = 输入线程退出
                Ok((
                    ControlCapabilities::unavailable("starting"),
                    Box::new(move |_| {
                        let _ = &signal;
                        Ok(())
                    })
                        as Box<dyn FnMut(InputEvent) -> Result<(), String> + Send>,
                ))
            },
            move |capabilities| {
                let _ = notify_tx.send(capabilities);
            },
        )
        .expect("spawn deferred input");
        let _ = notify_rx.recv_timeout(Duration::from_secs(2));
        let publisher = handle.capabilities_publisher();
        publisher.publish(ControlCapabilities::pointer(true, false));
        let published = handle.capabilities();
        assert!(published.available && published.pointer && published.keyboard);
        assert!(!published.text);
        // 发布器不持有 sender：handle drop 后输入线程必须退出（监督线程持有发布器不会把会话续命）
        drop(handle);
        assert!(
            exited_rx.recv_timeout(Duration::from_secs(2)).is_ok(),
            "input worker must exit while publisher is alive"
        );
        publisher.publish(ControlCapabilities::unavailable("later"));
    }
}
