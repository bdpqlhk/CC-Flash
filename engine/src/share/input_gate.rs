#![allow(dead_code)]

#[cfg(feature = "share-webrtc")]
use serde::Deserialize;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub(crate) const INPUT_QUEUE_CAP: usize = 64;
pub(crate) const INPUT_MAX_AGE: Duration = Duration::from_secs(1);
pub(crate) const POINTER_COALESCE_INTERVAL: Duration = Duration::from_millis(16);
#[cfg(feature = "share-webrtc")]
pub(crate) const MAX_INPUT_MESSAGE_BYTES: usize = 8 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum InputEvent {
    PointerMove { x: f32, y: f32 },
    PointerDelta { dx: i32, dy: i32 },
    PointerButton { button: u8, down: bool },
    Wheel { dx: i32, dy: i32 },
    Key { code: String, down: bool },
    Text { text: String },
    ReleaseAll,
}

#[derive(Clone, Debug)]
pub(crate) struct InputFrame {
    pub(crate) controller_id: String,
    pub(crate) epoch: u64,
    pub(crate) seq: u64,
    pub(crate) source_revision: String,
    pub(crate) sent_at: Instant,
    pub(crate) event: InputEvent,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InputAdmission {
    Queued,
    Coalesced,
    Priority,
    Inactive,
    StaleEpoch,
    Duplicate,
    StaleTimestamp,
    SourceChanged,
    QueueFull,
    FailedClosed,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct InputGateStats {
    pub(crate) accepted: u64,
    pub(crate) coalesced: u64,
    pub(crate) dropped: u64,
    pub(crate) rejected: u64,
    pub(crate) fail_closed: u64,
}

pub(crate) struct InputGate {
    active: bool,
    controller_id: String,
    epoch: u64,
    source_revision: String,
    last_seq: u64,
    last_pointer_at: Option<Instant>,
    queue: VecDeque<InputFrame>,
    release_frame: Option<InputFrame>,
    stats: InputGateStats,
}

impl InputGate {
    pub(crate) fn new() -> Self {
        Self {
            active: false,
            controller_id: String::new(),
            epoch: 0,
            source_revision: String::new(),
            last_seq: 0,
            last_pointer_at: None,
            queue: VecDeque::with_capacity(INPUT_QUEUE_CAP),
            release_frame: None,
            stats: InputGateStats::default(),
        }
    }

    pub(crate) fn activate(
        &mut self,
        controller_id: impl Into<String>,
        epoch: u64,
        source_revision: impl Into<String>,
    ) {
        self.active = true;
        self.controller_id = controller_id.into();
        self.epoch = epoch;
        self.source_revision = source_revision.into();
        self.last_seq = 0;
        self.last_pointer_at = None;
        self.queue.clear();
        self.release_frame = None;
    }

    pub(crate) fn submit(&mut self, frame: InputFrame, now: Instant) -> InputAdmission {
        if !self.active {
            self.stats.rejected = self.stats.rejected.saturating_add(1);
            return InputAdmission::Inactive;
        }
        if frame.controller_id != self.controller_id || frame.epoch != self.epoch {
            self.stats.rejected = self.stats.rejected.saturating_add(1);
            return InputAdmission::StaleEpoch;
        }
        if frame.seq <= self.last_seq {
            self.stats.rejected = self.stats.rejected.saturating_add(1);
            return InputAdmission::Duplicate;
        }
        self.last_seq = frame.seq;
        // 陈旧判定不在入队点做(深检 P2-49): 解析与提交同步相邻, now-sent_at 恒≈0,
        // 此处判定永不触发; 真实滞留发生在队列内(指针合并/节流), 判定移至 drain 出队点。
        if frame.source_revision != self.source_revision {
            self.fail_closed(frame, "source-revision-changed");
            return InputAdmission::SourceChanged;
        }
        if frame.event == InputEvent::ReleaseAll {
            self.queue.clear();
            self.release_frame = Some(frame);
            self.stats.accepted = self.stats.accepted.saturating_add(1);
            return InputAdmission::Priority;
        }
        if is_pointer_move(&frame.event) {
            if self
                .last_pointer_at
                .is_some_and(|last| now.saturating_duration_since(last) < POINTER_COALESCE_INTERVAL)
            {
                // 队列里有待合并的指针移动才合并；无命中时必须正常入队，
                // 否则该帧被静默丢弃（遍1 深检 P2：drain 后队列为空的窗口期丢帧）
                if let Some(pending) = self
                    .queue
                    .iter_mut()
                    .rev()
                    .find(|pending| is_pointer_move(&pending.event))
                {
                    *pending = frame;
                    self.stats.coalesced = self.stats.coalesced.saturating_add(1);
                    return InputAdmission::Coalesced;
                }
            }
            self.last_pointer_at = Some(now);
        }
        if self.queue.len() >= INPUT_QUEUE_CAP {
            let critical = is_critical_release(&frame.event);
            let removable = self
                .queue
                .iter()
                .position(|pending| is_droppable(&pending.event));
            if let Some(index) = removable {
                self.queue.remove(index);
                self.stats.dropped = self.stats.dropped.saturating_add(1);
            } else if critical {
                self.fail_closed(frame, "priority-queue-overflow");
                return InputAdmission::FailedClosed;
            } else {
                self.stats.dropped = self.stats.dropped.saturating_add(1);
                return InputAdmission::QueueFull;
            }
        }
        self.stats.accepted = self.stats.accepted.saturating_add(1);
        self.queue.push_back(frame);
        InputAdmission::Queued
    }

    pub(crate) fn drain(&mut self, max: usize) -> Vec<InputFrame> {
        if let Some(release) = self.release_frame.take() {
            self.queue.clear();
            return vec![release];
        }
        let count = max.min(self.queue.len());
        let batch: Vec<_> = self.queue.drain(..count).collect();
        let now = Instant::now();
        let mut out = Vec::with_capacity(batch.len());
        for frame in batch {
            // 陈旧判定在出队时刻才成立(深检 P2-49): 队列内因指针合并/节流滞留超过
            // INPUT_MAX_AGE 的旧帧不再注入 —— 静默丢弃并计数, 不触发 fail_closed
            // (陈旧的指针移动不该杀掉整个控制会话)。
            if now.saturating_duration_since(frame.sent_at) > INPUT_MAX_AGE {
                self.stats.dropped = self.stats.dropped.saturating_add(1);
                continue;
            }
            out.push(frame);
        }
        out
    }

    pub(crate) fn deactivate(&mut self, reason: &str) {
        if !self.active && self.release_frame.is_none() {
            return;
        }
        let frame = InputFrame {
            controller_id: self.controller_id.clone(),
            epoch: self.epoch,
            seq: self.last_seq.saturating_add(1),
            source_revision: self.source_revision.clone(),
            sent_at: Instant::now(),
            event: InputEvent::ReleaseAll,
        };
        let _ = reason;
        self.active = false;
        self.queue.clear();
        self.release_frame = Some(frame);
    }

    pub(crate) fn stats(&self) -> &InputGateStats {
        &self.stats
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    fn fail_closed(&mut self, mut frame: InputFrame, _reason: &str) {
        self.stats.fail_closed = self.stats.fail_closed.saturating_add(1);
        frame.event = InputEvent::ReleaseAll;
        frame.seq = self.last_seq.saturating_add(1);
        frame.sent_at = Instant::now();
        self.active = false;
        self.queue.clear();
        self.release_frame = Some(frame);
    }
}

fn is_pointer_move(event: &InputEvent) -> bool {
    matches!(
        event,
        InputEvent::PointerMove { .. } | InputEvent::PointerDelta { .. }
    )
}

fn is_critical_release(event: &InputEvent) -> bool {
    matches!(
        event,
        InputEvent::PointerButton { down: false, .. } | InputEvent::Key { down: false, .. }
    )
}

fn is_droppable(event: &InputEvent) -> bool {
    matches!(
        event,
        InputEvent::PointerMove { .. }
            | InputEvent::PointerDelta { .. }
            | InputEvent::Wheel { .. }
            | InputEvent::Text { .. }
    )
}

#[cfg(feature = "share-webrtc")]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InputEnvelope {
    v: u8,
    #[serde(rename = "type")]
    kind: String,
    epoch: u64,
    seq: u64,
    #[serde(default = "default_source_revision")]
    source_revision: String,
    event: WireInputEvent,
}

#[cfg(feature = "share-webrtc")]
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum WireInputEvent {
    PointerMove { x: f32, y: f32 },
    PointerDelta { dx: i32, dy: i32 },
    PointerButton { button: u8, down: bool },
    Wheel { dx: i32, dy: i32 },
    Key { code: String, down: bool },
    Text { text: String },
    ReleaseAll,
}

#[cfg(feature = "share-webrtc")]
pub(crate) fn parse_input_message(
    bytes: &[u8],
    expected_epoch: u64,
) -> Result<InputFrame, &'static str> {
    if bytes.is_empty() || bytes.len() > MAX_INPUT_MESSAGE_BYTES {
        return Err("input-size-invalid");
    }
    let envelope: InputEnvelope =
        serde_json::from_slice(bytes).map_err(|_| "input-json-invalid")?;
    if envelope.v != 5 || envelope.kind != "input" {
        return Err("input-version-invalid");
    }
    if envelope.epoch == 0 || envelope.epoch != expected_epoch {
        return Err("input-epoch-invalid");
    }
    if envelope.seq == 0 {
        return Err("input-sequence-invalid");
    }
    if envelope.source_revision.is_empty()
        || envelope.source_revision.len() > 64
        || envelope.source_revision.chars().any(char::is_control)
    {
        return Err("input-source-invalid");
    }
    let event = match envelope.event {
        WireInputEvent::PointerMove { x, y } => {
            if !x.is_finite() || !y.is_finite() {
                return Err("input-pointer-invalid");
            }
            InputEvent::PointerMove {
                x: x.clamp(0.0, 1.0),
                y: y.clamp(0.0, 1.0),
            }
        }
        WireInputEvent::PointerDelta { dx, dy } => InputEvent::PointerDelta {
            dx: dx.clamp(-4096, 4096),
            dy: dy.clamp(-4096, 4096),
        },
        WireInputEvent::PointerButton { button, down } if button <= 4 => {
            InputEvent::PointerButton { button, down }
        }
        WireInputEvent::PointerButton { .. } => return Err("input-button-invalid"),
        WireInputEvent::Wheel { dx, dy } => InputEvent::Wheel {
            dx: dx.clamp(-4096, 4096),
            dy: dy.clamp(-4096, 4096),
        },
        WireInputEvent::Key { code, down }
            if !code.is_empty() && code.len() <= 64 && !code.chars().any(char::is_control) =>
        {
            InputEvent::Key { code, down }
        }
        WireInputEvent::Key { .. } => return Err("input-key-invalid"),
        WireInputEvent::Text { text } if text.len() <= 4096 => InputEvent::Text { text },
        WireInputEvent::Text { .. } => return Err("input-text-too-large"),
        WireInputEvent::ReleaseAll => InputEvent::ReleaseAll,
    };
    Ok(InputFrame {
        controller_id: "authenticated-viewer".into(),
        epoch: envelope.epoch,
        seq: envelope.seq,
        source_revision: envelope.source_revision,
        sent_at: Instant::now(),
        event,
    })
}

#[cfg(feature = "share-webrtc")]
fn default_source_revision() -> String {
    "screen".into()
}

#[cfg(feature = "share-webrtc")]
#[derive(Deserialize)]
struct InputPriorityProbe {
    event: InputPriorityEvent,
}

#[cfg(feature = "share-webrtc")]
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum InputPriorityEvent {
    PointerMove,
    PointerDelta,
    PointerButton,
    Wheel,
    Key,
    Text,
    ReleaseAll,
}

/// Key and button transitions must survive transport backpressure. Losing a
/// release frame would leave a key or mouse button held on the shared desktop.
#[cfg(feature = "share-webrtc")]
pub(crate) fn wire_input_is_critical(bytes: &[u8]) -> bool {
    serde_json::from_slice::<InputPriorityProbe>(bytes).is_ok_and(|probe| {
        matches!(
            probe.event,
            InputPriorityEvent::PointerButton
                | InputPriorityEvent::Key
                | InputPriorityEvent::ReleaseAll
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(seq: u64, event: InputEvent, now: Instant) -> InputFrame {
        InputFrame {
            controller_id: "controller-a".into(),
            epoch: 7,
            seq,
            source_revision: "1920x1080:1".into(),
            sent_at: now,
            event,
        }
    }

    #[cfg(feature = "share-webrtc")]
    #[test]
    fn parses_bounded_data_channel_input() {
        let message = br#"{"v":5,"type":"input","epoch":3,"seq":7,"sourceRevision":"screen","event":{"type":"pointer-move","x":0.5,"y":1.2}}"#;
        let parsed = parse_input_message(message, 3).expect("input");
        assert_eq!(parsed.seq, 7);
        assert_eq!(parsed.event, InputEvent::PointerMove { x: 0.5, y: 1.0 });
        assert_eq!(
            parse_input_message(message, 4).unwrap_err(),
            "input-epoch-invalid"
        );
    }

    #[test]
    fn stale_epoch_and_duplicate_sequence_never_enter_queue() {
        let now = Instant::now();
        let mut gate = InputGate::new();
        gate.activate("controller-a", 7, "1920x1080:1");
        assert_eq!(
            gate.submit(frame(1, InputEvent::Wheel { dx: 0, dy: 1 }, now), now),
            InputAdmission::Queued
        );
        assert_eq!(
            gate.submit(frame(1, InputEvent::Wheel { dx: 0, dy: 1 }, now), now),
            InputAdmission::Duplicate
        );
        let mut stale = frame(2, InputEvent::Wheel { dx: 0, dy: 1 }, now);
        stale.epoch = 6;
        assert_eq!(gate.submit(stale, now), InputAdmission::StaleEpoch);
        assert_eq!(gate.drain(10).len(), 1);
    }

    #[test]
    fn high_frequency_pointer_moves_are_coalesced() {
        let now = Instant::now();
        let mut gate = InputGate::new();
        gate.activate("controller-a", 7, "1920x1080:1");
        gate.submit(
            frame(1, InputEvent::PointerMove { x: 1.0, y: 1.0 }, now),
            now,
        );
        assert_eq!(
            gate.submit(
                frame(
                    2,
                    InputEvent::PointerMove { x: 2.0, y: 2.0 },
                    now + Duration::from_millis(5)
                ),
                now + Duration::from_millis(5),
            ),
            InputAdmission::Coalesced
        );
        let drained = gate.drain(10);
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].event, InputEvent::PointerMove { x: 2.0, y: 2.0 });
    }

    #[test]
    fn queue_is_bounded_and_key_release_is_preserved() {
        let now = Instant::now();
        let mut gate = InputGate::new();
        gate.activate("controller-a", 7, "1920x1080:1");
        for seq in 1..=INPUT_QUEUE_CAP as u64 {
            let event = if seq == 1 {
                InputEvent::Key {
                    code: "KeyA".into(),
                    down: true,
                }
            } else {
                InputEvent::Wheel { dx: 0, dy: 1 }
            };
            gate.submit(
                frame(seq, event, now + Duration::from_millis(seq)),
                now + Duration::from_millis(seq),
            );
        }
        let seq = INPUT_QUEUE_CAP as u64 + 1;
        let admission = gate.submit(
            frame(
                seq,
                InputEvent::Key {
                    code: "KeyA".into(),
                    down: false,
                },
                now + Duration::from_millis(seq),
            ),
            now + Duration::from_millis(seq),
        );
        assert_eq!(admission, InputAdmission::Queued);
        let drained = gate.drain(INPUT_QUEUE_CAP);
        assert_eq!(drained.len(), INPUT_QUEUE_CAP);
        assert!(drained.iter().any(|frame| {
            matches!(
                &frame.event,
                InputEvent::Key { code, down: false } if code == "KeyA"
            )
        }));
    }

    #[test]
    fn stale_frames_are_dropped_at_drain_time() {
        let now = Instant::now();
        let mut gate = InputGate::new();
        gate.activate("controller-a", 7, "1920x1080:1");
        gate.submit(frame(1, InputEvent::Wheel { dx: 0, dy: 1 }, now), now);
        // 入队时刻不做陈旧判定(解析与提交同步相邻, 恒假 —— 深检 P2-49);
        // 出队时刻按队列滞留时长过滤: 超过 INPUT_MAX_AGE 的帧被静默丢弃
        let stale_sent_at = Instant::now().checked_sub(INPUT_MAX_AGE + Duration::from_millis(50));
        if let Some(past) = stale_sent_at {
            let stale = frame(2, InputEvent::Wheel { dx: 0, dy: -1 }, past);
            assert_eq!(gate.submit(stale, now), InputAdmission::Queued);
            let drained = gate.drain(INPUT_QUEUE_CAP);
            assert_eq!(drained.len(), 1);
            assert_eq!(drained[0].seq, 1);
            assert!(gate.stats().dropped >= 1);
        }
    }
}
