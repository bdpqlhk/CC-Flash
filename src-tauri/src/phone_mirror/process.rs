#![cfg_attr(target_os = "linux", allow(dead_code))] // Linux 目标: 消费端在其他平台门控内(2026-12-21 CI)
use super::provider::StopMode;
use std::io::Read;
use std::process::{Child, Command};
use std::sync::Arc;
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub(crate) struct CommandOutput {
    pub(crate) success: bool,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

pub(crate) fn lock_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) fn decode_zstd(compressed: &[u8]) -> Result<Vec<u8>, String> {
    let mut output = Vec::new();
    let mut decoder = zstd::stream::read::Decoder::new(compressed)
        .map_err(|error| format!("初始化内嵌资源解压失败: {error}"))?;
    decoder
        .read_to_end(&mut output)
        .map_err(|error| format!("解压内嵌资源失败: {error}"))?;
    Ok(output)
}

pub(crate) fn terminate_child(child: &mut Child, mode: StopMode) {
    if child.try_wait().ok().flatten().is_some() {
        return;
    }
    match mode {
        StopMode::Immediate => {
            let _ = child.kill();
            let _ = child.wait();
        }
        StopMode::Graceful(timeout) => {
            #[cfg(unix)]
            if let Ok(pid) = i32::try_from(child.id()) {
                // SAFETY: the PID belongs to this owned Child and is still running.
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
            }
            let deadline = Instant::now() + timeout;
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(25));
                    }
                    Ok(None) | Err(_) => break,
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub(crate) fn terminate_child_slot(child: &Arc<Mutex<Option<Child>>>, mode: StopMode) {
    if let Some(mut child) = lock_recover(child).take() {
        terminate_child(&mut child, mode);
    }
}

/// Drain both pipes while waiting. Draining only after `try_wait` can deadlock
/// when a child writes more than the OS pipe buffer before exiting.
pub(crate) fn run_with_timeout(
    mut command: Command,
    timeout: Duration,
    timeout_message: &'static str,
) -> Result<CommandOutput, String> {
    let mut child = command
        .spawn()
        .map_err(|error| format!("启动子进程失败: {error}"))?;
    let stdout = child
        .stdout
        .take()
        .map(|stream| thread::spawn(move || drain(stream, 8 * 1024 * 1024)));
    let stderr = child
        .stderr
        .take()
        .map(|stream| thread::spawn(move || drain(stream, 64 * 1024)));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout.and_then(|reader| reader.join().ok());
                let _ = stderr.and_then(|reader| reader.join().ok());
                return Err(format!("等待子进程失败: {error}"));
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout.and_then(|reader| reader.join().ok());
            let _ = stderr.and_then(|reader| reader.join().ok());
            return Err(timeout_message.into());
        }
        thread::sleep(Duration::from_millis(30));
    };
    let stdout = stdout
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
    let stderr = stderr
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
    Ok(CommandOutput {
        success: status.success(),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Stdio;

    #[test]
    fn drains_large_output_without_deadlock() {
        let mut command = Command::new("sh");
        command
            .args([
                "-c",
                "i=0; while [ $i -lt 5000 ]; do printf x; i=$((i+1)); done; printf ERR >&2",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = run_with_timeout(command, Duration::from_secs(2), "timeout")
            .expect("command should finish");
        assert!(output.success);
        assert_eq!(output.stdout.len(), 5000);
        assert_eq!(output.stderr, "ERR");
    }

    #[test]
    fn bounded_timeout_returns_without_waiting_for_child() {
        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 5"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let started = Instant::now();
        let error = run_with_timeout(command, Duration::from_millis(50), "timeout")
            .expect_err("must time out");
        assert_eq!(error, "timeout");
        assert!(started.elapsed() < Duration::from_secs(8));
    }

    #[test]
    fn graceful_termination_waits_for_sigterm_cleanup() {
        let mut command = Command::new("sh");
        command
            .args(["-c", "trap 'exit 0' TERM; while :; do sleep 0.05; done"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = command.spawn().expect("spawn child");
        let started = Instant::now();
        terminate_child(&mut child, StopMode::Graceful(Duration::from_secs(2)));
        assert!(started.elapsed() < Duration::from_secs(8));
        assert!(child.try_wait().expect("child status").is_some());
    }

    #[test]
    fn graceful_termination_falls_back_to_kill() {
        let mut command = Command::new("sh");
        command
            .args(["-c", "trap '' TERM; while :; do sleep 0.05; done"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = command.spawn().expect("spawn child");
        let started = Instant::now();
        terminate_child(&mut child, StopMode::Graceful(Duration::from_millis(100)));
        assert!(started.elapsed() < Duration::from_secs(8));
        assert!(child.try_wait().expect("child status").is_some());
    }
}

fn drain(mut stream: impl Read + Send + 'static, limit: usize) -> Vec<u8> {
    let mut output = Vec::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                if output.len() < limit {
                    let remaining = limit - output.len();
                    output.extend_from_slice(&buffer[..count.min(remaining)]);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    output
}

#[cfg(test)]
mod resilience_tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn output_cap_discards_excess_without_growing() {
        let output = drain(Cursor::new(vec![b'x'; 4096]), 1024);
        assert_eq!(output.len(), 1024);
    }

    #[test]
    fn poisoned_mutex_still_exposes_its_value() {
        let mutex = Mutex::new(7);
        let poisoned = std::panic::catch_unwind(|| {
            let _guard = mutex.lock().expect("mutex");
            panic!("poison mutex");
        });
        assert!(poisoned.is_err());
        assert_eq!(*lock_recover(&mutex), 7);
    }
}
