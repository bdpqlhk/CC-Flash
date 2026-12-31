// 直接引 protocol 单一来源: share::model 的 re-export 挂在 share-desktop 门控下,
// 安卓精简构建(无该 feature)编译 audit 时取不到 —— 绕开 re-export(2026-12-31 CI 实锤)
use crate::protocol::model::{unix_ms, AuditEvent};
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

const AUDIT_CAP: usize = 256;
const AUDIT_QUEUE_CAP: usize = 512;
const AUDIT_MAX_BYTES: u64 = 5 * 1024 * 1024;
const AUDIT_ROTATIONS: u8 = 3;
const FLUSH_TIMEOUT: Duration = Duration::from_millis(800);

enum AuditCommand {
    Event(AuditEvent),
    Flush(mpsc::Sender<()>),
    Shutdown,
}

pub(crate) struct AuditSink {
    tx: SyncSender<AuditCommand>,
    dropped: Arc<AtomicU64>,
    path: PathBuf,
    worker: Option<JoinHandle<()>>,
}

impl AuditSink {
    /// 入队 Flush 命令并等待写线程落盘(最长 FLUSH_TIMEOUT): 调用方必须在
    /// supervisor 全局锁之外调用, 否则 800ms 落盘等待会串行卡死整个共享域。
    pub(crate) fn flush(&self) {
        let (done_tx, done_rx) = mpsc::channel();
        if self.tx.try_send(AuditCommand::Flush(done_tx)).is_ok() {
            let _ = done_rx.recv_timeout(FLUSH_TIMEOUT);
        }
    }
}

pub(crate) struct AuditRing {
    entries: VecDeque<AuditEvent>,
    sink: Option<Arc<AuditSink>>,
}

impl Default for AuditRing {
    fn default() -> Self {
        Self::memory()
    }
}

impl AuditRing {
    pub(crate) fn memory() -> Self {
        Self {
            entries: VecDeque::with_capacity(AUDIT_CAP),
            sink: None,
        }
    }

    pub(crate) fn persistent(path: PathBuf) -> Self {
        let dropped = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::sync_channel(AUDIT_QUEUE_CAP);
        let worker = thread::Builder::new()
            .name("share-audit-writer".into())
            .spawn({
                let path = path.clone();
                let dropped = dropped.clone();
                move || audit_writer_loop(path, rx, dropped)
            })
            .ok();
        let sink = worker.map(|worker| AuditSink {
            tx,
            dropped,
            path,
            worker: Some(worker),
        });
        Self {
            entries: VecDeque::with_capacity(AUDIT_CAP),
            sink: sink.map(Arc::new),
        }
    }

    pub(crate) fn record(
        &mut self,
        session_id: &str,
        action: &str,
        outcome: &str,
        detail: impl Into<String>,
    ) {
        let event = AuditEvent {
            at_ms: unix_ms(),
            session_id: clean_field(session_id, 96),
            action: clean_field(action, 48),
            outcome: clean_field(outcome, 24),
            detail: clean_field(&detail.into(), 512),
        };
        if self.entries.len() >= AUDIT_CAP {
            self.entries.pop_front();
        }
        self.entries.push_back(event.clone());
        if let Some(sink) = self.sink.as_ref() {
            if sink.tx.try_send(AuditCommand::Event(event)).is_err() {
                sink.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn recent(&self, session_id: Option<&str>, limit: usize) -> Vec<AuditEvent> {
        self.entries
            .iter()
            .rev()
            .filter(|event| session_id.is_none_or(|id| event.session_id == id))
            .take(limit.min(AUDIT_CAP))
            .cloned()
            .collect()
    }

    /// 锁外 flush 句柄(遍2 低-9): 调用方在锁内取 Arc, drop 锁后再调 sink.flush(),
    /// 落盘等待不再占住 supervisor 全局锁。
    pub(crate) fn sink_handle(&self) -> Option<Arc<AuditSink>> {
        self.sink.clone()
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.sink
            .as_ref()
            .map(|sink| sink.dropped.load(Ordering::Relaxed))
            .unwrap_or(0)
    }

    pub(crate) fn path(&self) -> Option<&Path> {
        self.sink.as_ref().map(|sink| sink.path.as_path())
    }
}

impl Drop for AuditSink {
    fn drop(&mut self) {
        if self.tx.try_send(AuditCommand::Shutdown).is_ok() {
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        } else if let Some(worker) = self.worker.take() {
            // The writer is backpressured or disconnected; do not block shutdown.
            drop(worker);
        }
    }
}

fn audit_writer_loop(
    path: PathBuf,
    commands: mpsc::Receiver<AuditCommand>,
    dropped: Arc<AtomicU64>,
) {
    while let Ok(command) = commands.recv() {
        match command {
            AuditCommand::Event(event) => {
                let Ok(mut line) = serde_json::to_vec(&event) else {
                    dropped.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                line.push(b'\n');
                if append_audit_line(&path, &line).is_err() {
                    dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            AuditCommand::Flush(done) => {
                let _ = done.send(());
            }
            AuditCommand::Shutdown => break,
        }
    }
}

fn append_audit_line(path: &Path, line: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let current_size = fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    if current_size.saturating_add(line.len() as u64) > AUDIT_MAX_BYTES {
        rotate_audit(path)?;
    }
    let mut file = open_private_append(path)?;
    file.write_all(line)?;
    file.sync_data()
}

fn open_private_append(path: &Path) -> std::io::Result<fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        Ok(file)
    }
    #[cfg(not(unix))]
    {
        OpenOptions::new().create(true).append(true).open(path)
    }
}

fn rotate_audit(path: &Path) -> std::io::Result<()> {
    for index in (1..=AUDIT_ROTATIONS).rev() {
        let target = rotated_path(path, index);
        if index == AUDIT_ROTATIONS {
            let _ = fs::remove_file(&target);
        }
        let source = if index == 1 {
            path.to_path_buf()
        } else {
            rotated_path(path, index - 1)
        };
        if source.exists() {
            if target.exists() {
                let _ = fs::remove_file(&target);
            }
            fs::rename(source, target)?;
        }
    }
    Ok(())
}

fn rotated_path(path: &Path, index: u8) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("share-audit-v5.jsonl");
    path.with_file_name(format!("{name}.{index}"))
}

fn clean_field(value: &str, max_chars: usize) -> String {
    value
        .chars()
        .filter(|ch| !ch.is_control())
        .take(max_chars)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_audit_path(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "ccflash-audit-{label}-{}-{nonce}.jsonl",
            std::process::id()
        ))
    }

    #[test]
    fn audit_fields_strip_newlines_and_cap_length() {
        let mut ring = AuditRing::memory();
        ring.record("session\nforge", "approve\rview", "ok\n", "x".repeat(900));
        let recent = ring.recent(None, 1);
        assert_eq!(recent[0].session_id, "sessionforge");
        assert_eq!(recent[0].action, "approveview");
        assert_eq!(recent[0].outcome, "ok");
        assert_eq!(recent[0].detail.chars().count(), 512);
    }

    #[test]
    fn persistent_ring_writes_jsonl_and_flushes() {
        let path = temp_audit_path("write");
        let mut ring = AuditRing::persistent(path.clone());
        ring.record("sh_test", "create", "ok", "source=screen");
        if let Some(sink) = ring.sink_handle() {
            sink.flush();
        }
        let content = fs::read_to_string(&path).expect("audit file");
        let event: AuditEvent = serde_json::from_str(content.trim()).expect("jsonl");
        assert_eq!(event.session_id, "sh_test");
        assert_eq!(event.action, "create");
        drop(ring);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn rotation_keeps_bounded_generations() {
        let path = temp_audit_path("rotate");
        fs::write(&path, vec![b'x'; AUDIT_MAX_BYTES as usize]).expect("seed audit");
        append_audit_line(&path, b"{\"ok\":true}\n").expect("rotate append");
        assert!(path.exists());
        assert!(rotated_path(&path, 1).exists());
        assert!(!rotated_path(&path, 4).exists());
        for candidate in [
            path.clone(),
            rotated_path(&path, 1),
            rotated_path(&path, 2),
            rotated_path(&path, 3),
        ] {
            let _ = fs::remove_file(candidate);
        }
    }
}
