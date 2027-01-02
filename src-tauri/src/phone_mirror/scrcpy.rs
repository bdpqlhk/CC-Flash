use super::adb::AdbRuntime;
use super::events::{emit_status, update_and_emit, update_status, MirrorEventSink};
use super::input::{ControlCapabilities, InputEvent, InputHandle, TouchPhase};
use super::model::{AdaptiveProfile, CaptureControl, RuntimeStatus};
use super::process::{decode_zstd, lock_recover};
use super::provider::{mark_waiting_keyframe, service_keyframe_request, InputSlot};
use crate::media::h264::contains_idr;
use crate::media::webrtc_video::VideoWriter;
use std::collections::HashSet;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

// scrcpy-server 双源：组件目录优先（按需下载形态），缺失回落内嵌（dist-full 形态）。
#[cfg(feature = "embed-scrcpy-server")]
const SCRCPY_SERVER_ZST: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/scrcpy-server.zst"));
fn scrcpy_server_bytes(app_data_dir: &Path) -> Result<Vec<u8>, String> {
    let component = super::component_store::component_path(
        app_data_dir,
        &super::component_store::ANDROID_SCRCPY_SERVER,
    );
    if let Ok(bytes) = std::fs::read(&component) {
        return decode_zstd(&bytes)
            .map_err(|error| format!("安卓投屏组件解码失败: {error}"));
    }
    // 双源互斥 cfg 块各自作为函数尾表达式(clippy: 互斥块尾部的 return 属多余)
    #[cfg(feature = "embed-scrcpy-server")]
    {
        decode_zstd(SCRCPY_SERVER_ZST)
            .map_err(|error| format!("scrcpy-server 内嵌资源损坏: {error}"))
    }
    #[cfg(not(feature = "embed-scrcpy-server"))]
    {
        // 手动按需下载模型(2026-12-24): 非 embed 构建不再自动下载, 拦下并指引。
        // 发布构建走 embed 特性分支(内嵌即"已安装"), 不经过此处。
        super::component_store::require_components(
            app_data_dir,
            &[super::component_store::ANDROID_SCRCPY_SERVER],
        )?;
        let bytes = std::fs::read(&component)
            .map_err(|error| format!("读取安卓投屏组件失败: {error}"))?;
        decode_zstd(&bytes)
            .map_err(|error| format!("安卓投屏组件解码失败: {error}"))
    }
}
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const SESSION_FLAG: u64 = 1 << 63;
const CONFIG_FLAG: u64 = 1 << 62;
const KEY_FLAG: u64 = 1 << 61;
const MAX_LOG_BYTES: usize = 16 * 1024;
/// 读取轮询周期：让切档重启、停止与关键帧请求在静态画面下也能及时响应。
const CAPTURE_POLL_INTERVAL: Duration = Duration::from_millis(250);

pub(crate) struct AndroidCapture {
    pub(crate) data_dir: PathBuf,
    pub(crate) adb: AdbRuntime,
    pub(crate) serial: String,
    pub(crate) writer: VideoWriter,
    pub(crate) status: Arc<Mutex<RuntimeStatus>>,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) events: Arc<dyn MirrorEventSink>,
    pub(crate) session_id: String,
    pub(crate) control: Arc<CaptureControl>,
    pub(crate) input: InputSlot,
}

pub(crate) struct PreparedCapture {
    pub(crate) stream: TcpStream,
    control: Option<TcpStream>,
    pub(crate) child: Arc<Mutex<Option<Child>>>,
    pub(crate) adb: AdbRuntime,
    pub(crate) serial: String,
    pub(crate) forward_port: u16,
    pub(crate) remote_path: String,
    pub(crate) device_name: String,
    pub(crate) level: u8,
    cleaned: AtomicBool,
}

impl PreparedCapture {
    pub(crate) fn shutdown_handle(&self) -> Result<TcpStream, String> {
        self.stream
            .try_clone()
            .map_err(|error| format!("创建手机视频停止句柄失败: {error}"))
    }

    pub(crate) fn stop_child(&self) {
        if let Some(mut child) = lock_recover(&self.child).take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub(crate) fn cleanup(&self) {
        if self.cleaned.swap(true, Ordering::AcqRel) {
            return;
        }
        self.stop_child();
        self.adb.remove_forward(&self.serial, self.forward_port);
        self.adb.remove_remote(&self.serial, &self.remote_path);
    }
}

impl Drop for PreparedCapture {
    fn drop(&mut self) {
        self.cleanup();
    }
}

pub(crate) fn prepare(
    app_data_dir: &Path,
    adb: &AdbRuntime,
    serial: &str,
    profile: AdaptiveProfile,
) -> Result<PreparedCapture, String> {
    prepare_inner(app_data_dir, adb, serial, profile, None)
}

fn prepare_inner(
    app_data_dir: &Path,
    adb: &AdbRuntime,
    serial: &str,
    profile: AdaptiveProfile,
    stop: Option<&AtomicBool>,
) -> Result<PreparedCapture, String> {
    if stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err("手机投屏已停止".into());
    }
    adb.start_server()?;
    adb.get_state(serial)?;
    let host_jar = write_server_resource(app_data_dir)?;
    let mut random = [0u8; 4];
    crate::server::fill_random(&mut random);
    let scid = format!("{:08x}", u32::from_le_bytes(random) & 0x7fff_ffff);
    let remote_path = format!("/data/local/tmp/ccflash-scrcpy-{scid}.jar");
    adb.push(serial, &host_jar, &remote_path)?;
    let socket = format!("localabstract:scrcpy_{scid}");
    let forward_port = match adb.forward(serial, &socket) {
        Ok(port) => port,
        Err(error) => {
            adb.remove_remote(serial, &remote_path);
            return Err(error);
        }
    };

    let child_slot = Arc::new(Mutex::new(None));
    let result = (|| {
        let mut command = adb.capture_shell_command();
        command
            .args(["-s", serial, "shell"])
            .arg(format!("CLASSPATH={remote_path}"))
            .args([
                "app_process",
                "/",
                "com.genymobile.scrcpy.Server",
                "4.0",
                &format!("scid={scid}"),
                "tunnel_forward=true",
                "display_id=0",
                "control=true",
                "audio=false",
                "video_codec=h264",
                &format!("video_bit_rate={}", profile.bitrate),
                &format!("max_size={}", profile.max_dimension),
                &format!("max_fps={}", profile.fps),
                // profile: Android CodecProfileLevel.AVCProfileHigh=8 (原 Baseline=1 压缩效率低, 同码率画质差)
                "video_codec_options=i-frame-interval:int=1,profile:int=8",
                "power_on=false",
                "power_off_on_close=false",
                "stay_awake=false",
                "keep_active=false",
                "clipboard_autosync=false",
                "cleanup=true",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| format!("启动手机投屏服务失败: {error}"))?;
        let log = Arc::new(Mutex::new(String::new()));
        if let Some(stderr) = child.stderr.take() {
            spawn_log_reader(stderr, Arc::clone(&log));
        }
        match child_slot.lock() {
            Ok(mut slot) => *slot = Some(child),
            Err(_) => {
                let mut child = child;
                let _ = child.kill();
                let _ = child.wait();
                return Err("手机投屏进程状态锁已损坏".into());
            }
        }
        let (device_name, stream, control) =
            connect_capture(forward_port, &child_slot, &log, stop)?;
        stream
            .set_read_timeout(Some(CAPTURE_POLL_INTERVAL))
            .map_err(|error| format!("设置视频读取超时失败: {error}"))?;
        Ok(PreparedCapture {
            stream,
            control: Some(control),
            child: Arc::clone(&child_slot),
            adb: adb.clone(),
            serial: serial.to_string(),
            forward_port,
            remote_path: remote_path.clone(),
            device_name,
            level: profile.level,
            cleaned: AtomicBool::new(false),
        })
    })();

    if result.is_err() {
        if let Some(mut child) = lock_recover(&child_slot).take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        adb.remove_forward(serial, forward_port);
        adb.remove_remote(serial, &remote_path);
    }
    result
}

impl PreparedCapture {
    pub(crate) fn take_input(&mut self) -> Result<Option<InputHandle>, String> {
        let Some(stream) = self.control.take() else {
            return Ok(None);
        };
        stream
            .set_write_timeout(Some(Duration::from_millis(500)))
            .map_err(|error| format!("设置 Android 输入超时失败: {error}"))?;
        stream
            .set_nodelay(true)
            .map_err(|error| format!("设置 Android 输入低延迟失败: {error}"))?;
        let mut input = AndroidInput::new(stream);
        InputHandle::spawn(
            format!(
                "android-input-{}",
                self.serial.chars().take(12).collect::<String>()
            ),
            ControlCapabilities::pointer(true, true),
            move |event| input.dispatch(event),
        )
        .map(Some)
    }
}

pub(crate) fn run_capture(initial: PreparedCapture, capture: AndroidCapture) {
    let AndroidCapture {
        data_dir,
        adb,
        serial,
        writer,
        status,
        stop,
        events,
        session_id,
        control,
        input,
    } = capture;
    update_and_emit(&events, &session_id, &serial, &status, |state| {
        state.state = "capturing".into();
    });
    let loop_ctx = CaptureLoopContext {
        writer: &writer,
        status: &status,
        stop: &stop,
        events: &events,
        session_id: &session_id,
        serial: &serial,
        control: control.as_ref(),
    };
    let mut current = Some(initial);
    let result = (|| -> Result<(), String> {
        while let Some(prepared) = current.as_ref() {
            match capture_loop(prepared, &loop_ctx) {
                Ok(CaptureExit::Stopped) => break,
                Ok(CaptureExit::Restart) => {
                    if let Some(done) = current.take() {
                        done.cleanup();
                    }
                    clear_input(&input);
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let next = loop {
                        if stop.load(Ordering::Acquire) {
                            break None;
                        }
                        let profile = AdaptiveProfile::for_level(control.target_level());
                        let mut candidate =
                            match prepare_inner(&data_dir, &adb, &serial, profile, Some(&stop)) {
                                Ok(candidate) => candidate,
                                Err(_) if stop.load(Ordering::Acquire) => break None,
                                Err(error) => return Err(error),
                            };
                        if stop.load(Ordering::Acquire) {
                            candidate.cleanup();
                            break None;
                        }
                        let handle = candidate.take_input()?;
                        if let Some(handle) = handle {
                            *lock_recover(&input) = Some(handle);
                        }
                        if control.target_level() == candidate.level {
                            break Some(candidate);
                        }
                        // 准备期间控制器再次切档：丢弃这一代，按最新目标重来。
                        candidate.cleanup();
                        clear_input(&input);
                    };
                    let Some(next) = next else {
                        break;
                    };
                    {
                        let mut state = lock_recover(&status);
                        state.width = 0;
                        state.height = 0;
                        // 重启空窗(≈1s)不是帧间隔样本: 清掉跨代基准, 避免抬高
                        // 自适应排队等待阈值、UI 显示假帧间隔
                        state.reset_stream_timing();
                    }
                    current = Some(next);
                }
                Err(error) => {
                    if let Some(done) = current.take() {
                        done.cleanup();
                    }
                    return Err(error);
                }
            }
        }
        Ok(())
    })();
    if let Some(prepared) = current.take() {
        prepared.cleanup();
    }
    clear_input(&input);
    if let Err(error) = result {
        if !stop.load(Ordering::Acquire) {
            update_and_emit(&events, &session_id, &serial, &status, |state| {
                state.state = "failed".into();
                state.error = Some(error);
                state.adaptive.switching = false;
            });
        }
    }
    let already_failed = status
        .lock()
        .is_ok_and(|state| state.state == "failed" || state.error.is_some());
    if stop.load(Ordering::Acquire) && !already_failed {
        update_and_emit(&events, &session_id, &serial, &status, |state| {
            state.state = "released".into();
            state.adaptive.switching = false;
        });
    }
}

fn clear_input(input: &InputSlot) {
    let old = lock_recover(input).take();
    drop(old);
}

/// 常见断流 io 错误的中文转写(用户可读、可行动); 未识别原文保留
fn friendly_stream_error(error: &std::io::Error) -> String {
    let text = error.to_string();
    if text.contains("failed to fill whole buffer") {
        return "手机连接已中断（数据线松开、设备休眠或投屏授权弹窗未确认），请重新插拔数据线后重试".into();
    }
    if text.contains("Connection reset") {
        return "手机连接被重置，请重新插拔数据线后重试".into();
    }
    if text.contains("timed out") {
        return "手机响应超时，请重新投屏".into();
    }
    text
}

enum CaptureExit {
    Stopped,
    Restart,
}

enum ReadFill {
    Filled,
    Stopped,
    Restart,
}

struct CaptureLoopContext<'a> {
    writer: &'a VideoWriter,
    status: &'a Arc<Mutex<RuntimeStatus>>,
    stop: &'a AtomicBool,
    events: &'a Arc<dyn MirrorEventSink>,
    session_id: &'a str,
    serial: &'a str,
    control: &'a CaptureControl,
}

/// 读满 buffer 或检测到停止/切档。读超时中断后保留已读进度，
/// 不会像 read_exact 那样在超时后丢掉半包进度。
fn read_exact_interruptible(
    mut stream: impl Read,
    buffer: &mut [u8],
    stop: &AtomicBool,
    control: &CaptureControl,
    level: u8,
    context: &str,
) -> Result<ReadFill, String> {
    let mut offset = 0;
    while offset < buffer.len() {
        if stop.load(Ordering::Acquire) {
            return Ok(ReadFill::Stopped);
        }
        if control.target_level() != level {
            return Ok(ReadFill::Restart);
        }
        match stream.read(&mut buffer[offset..]) {
            Ok(0) => {
                let error =
                    io::Error::new(ErrorKind::UnexpectedEof, "failed to fill whole buffer");
                return Err(format!("{context}: {}", friendly_stream_error(&error)));
            }
            Ok(read) => offset += read,
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(format!("{context}: {}", friendly_stream_error(&error))),
        }
    }
    Ok(ReadFill::Filled)
}

fn capture_loop(
    prepared: &PreparedCapture,
    ctx: &CaptureLoopContext<'_>,
) -> Result<CaptureExit, String> {
    let level = prepared.level;
    let stream = &prepared.stream;
    let mut config_packet = Vec::new();
    let mut previous_timestamp = None;
    let mut waiting_keyframe = true;
    let mut last_emit = Instant::now();
    while !ctx.stop.load(Ordering::Acquire) {
        if ctx.control.target_level() != level {
            return Ok(CaptureExit::Restart);
        }
        if service_keyframe_request(
            ctx.control,
            ctx.events,
            ctx.session_id,
            ctx.serial,
            ctx.status,
        ) {
            waiting_keyframe = true;
        }
        let mut header = [0u8; 12];
        match read_exact_interruptible(
            stream,
            &mut header,
            ctx.stop,
            ctx.control,
            level,
            "读取手机视频帧失败",
        )? {
            ReadFill::Filled => {}
            ReadFill::Stopped => return Ok(CaptureExit::Stopped),
            ReadFill::Restart => return Ok(CaptureExit::Restart),
        }
        let timestamp_flags = u64::from_be_bytes(
            header[0..8]
                .try_into()
                .map_err(|_| "视频时间戳头部无效".to_string())?,
        );
        let packet_size = u32::from_be_bytes(
            header[8..12]
                .try_into()
                .map_err(|_| "视频帧长度头部无效".to_string())?,
        );
        if timestamp_flags & SESSION_FLAG != 0 {
            let width = timestamp_flags as u32;
            let height = packet_size;
            if width == 0 || height == 0 || width > 16384 || height > 16384 {
                return Err("手机画面尺寸无效".into());
            }
            update_and_emit(
                ctx.events,
                ctx.session_id,
                ctx.serial,
                ctx.status,
                |state| {
                    state.width = width;
                    state.height = height;
                },
            );
            continue;
        }
        let length = packet_size as usize;
        if length == 0 || length > MAX_FRAME_BYTES {
            return Err("手机视频帧长度超出安全范围".into());
        }
        let mut data = vec![0u8; length];
        match read_exact_interruptible(
            stream,
            &mut data,
            ctx.stop,
            ctx.control,
            level,
            "读取手机视频数据失败",
        )? {
            ReadFill::Filled => {}
            ReadFill::Stopped => return Ok(CaptureExit::Stopped),
            ReadFill::Restart => return Ok(CaptureExit::Restart),
        }
        if timestamp_flags & CONFIG_FLAG != 0 {
            config_packet = data;
            waiting_keyframe = true;
            continue;
        }
        let timestamp_us = timestamp_flags & !(SESSION_FLAG | CONFIG_FLAG | KEY_FLAG);
        let keyframe = timestamp_flags & KEY_FLAG != 0 || contains_idr(&data);
        if waiting_keyframe && !keyframe {
            continue;
        }
        if keyframe && !config_packet.is_empty() {
            let mut combined = Vec::with_capacity(config_packet.len() + data.len());
            combined.extend_from_slice(&config_packet);
            combined.extend_from_slice(&data);
            data = combined;
        }
        let duration = previous_timestamp
            .and_then(|previous: u64| timestamp_us.checked_sub(previous))
            .map(|delta| Duration::from_micros(delta.clamp(1_000, 500_000)))
            .unwrap_or(Duration::from_millis(33));
        previous_timestamp = Some(timestamp_us);
        let outcome = ctx.writer.write_h264(data, duration);
        if !outcome.delivered || outcome.dropped {
            waiting_keyframe = true;
            mark_waiting_keyframe(ctx.events, ctx.session_id, ctx.serial, ctx.status);
            continue;
        }
        waiting_keyframe = false;
        // 逐帧点静默更新, 发射交给下方 1s 节流(深检 P2-9)
        update_status(ctx.status, |state| {
            RuntimeStatus::mark_frame(state);
            state.adaptive.switching = false;
        });
        if last_emit.elapsed() >= Duration::from_secs(1) {
            emit_status(ctx.events, ctx.session_id, ctx.serial, ctx.status);
            last_emit = Instant::now();
        }
    }
    Ok(CaptureExit::Stopped)
}

fn read_capture_metadata(
    mut stream: TcpStream,
    log: &Arc<Mutex<String>>,
) -> Result<(String, TcpStream), String> {
    let mut metadata = [0u8; 68];
    stream
        .read_exact(&mut metadata)
        .map_err(|error| with_log(format!("读取手机投屏元数据失败: {error}"), log))?;
    if &metadata[64..68] != b"h264" {
        return Err("手机返回了不支持的视频格式".into());
    }
    let device_name = String::from_utf8_lossy(&metadata[..64])
        .trim_matches(char::from(0))
        .trim()
        .to_string();
    Ok((
        if device_name.is_empty() {
            "Android 手机".into()
        } else {
            device_name
        },
        stream,
    ))
}

fn connect_capture(
    port: u16,
    child: &Arc<Mutex<Option<Child>>>,
    log: &Arc<Mutex<String>>,
    stop: Option<&AtomicBool>,
) -> Result<(String, TcpStream, TcpStream), String> {
    let stopped = || stop.is_some_and(|flag| flag.load(Ordering::Acquire));
    let address = ("127.0.0.1", port)
        .to_socket_addrs()
        .map_err(|error| format!("解析手机投屏转发地址失败: {error}"))?
        .next()
        .ok_or_else(|| "手机投屏转发地址为空".to_string())?;
    for _ in 0..80 {
        if stopped() {
            return Err("手机投屏已停止".into());
        }
        if let Some(process) = lock_recover(child).as_mut() {
            if process
                .try_wait()
                .map_err(|error| format!("检查手机投屏进程失败: {error}"))?
                .is_some()
            {
                return Err(with_log(
                    "手机投屏服务提前退出，请确认设备已授权并保持解锁".into(),
                    log,
                ));
            }
        }
        if let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(250)) {
            stream
                .set_nodelay(true)
                .map_err(|error| format!("设置手机投屏低延迟失败: {error}"))?;
            stream
                .set_read_timeout(Some(Duration::from_millis(500)))
                .map_err(|error| format!("设置手机投屏握手超时失败: {error}"))?;
            // scrcpy may accept and immediately close a probe connection while
            // the server is still switching its display stream. Only a media
            // socket starts with one zero byte; retry everything else.
            let mut ready = [0u8; 1];
            if stream.read_exact(&mut ready).is_ok() && ready[0] == 0 {
                if stopped() {
                    return Err("手机投屏已停止".into());
                }
                let control = TcpStream::connect_timeout(&address, Duration::from_secs(1))
                    .map_err(|error| format!("连接 Android 输入通道失败: {error}"))?;
                control
                    .set_nodelay(true)
                    .map_err(|error| format!("设置 Android 输入低延迟失败: {error}"))?;
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .map_err(|error| format!("设置手机投屏元数据超时失败: {error}"))?;
                match read_capture_metadata(stream, log) {
                    Ok((name, stream)) => return Ok((name, stream, control)),
                    Err(error) => {
                        let mut output = lock_recover(log);
                        if output.len() >= MAX_LOG_BYTES {
                            output.clear();
                        }
                        output.push_str(&error);
                        output.push('\n');
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(with_log(
        "等待手机投屏服务握手超时，请确认手机已解锁并保持调试授权".into(),
        log,
    ))
}

fn write_server_resource(app_data_dir: &Path) -> Result<PathBuf, String> {
    let dir = app_data_dir.join("phone-mirror");
    std::fs::create_dir_all(&dir).map_err(|error| format!("创建手机投屏目录失败: {error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let path = dir.join("scrcpy-server-v4.0.jar");
    let server_bytes = scrcpy_server_bytes(app_data_dir)?;
    let current = std::fs::read(&path).unwrap_or_default();
    if current.as_slice() == server_bytes.as_slice() {
        return Ok(path);
    }
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temp = dir.join(format!(".scrcpy-server-{}-{seq}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temp)
        .map_err(|error| format!("创建 scrcpy-server 临时文件失败: {error}"))?;
    // tmp 已建后的失败路径必须清理残留(遍3缓办)
    if let Err(error) = file.write_all(server_bytes.as_slice()) {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("写入 scrcpy-server 失败: {error}"));
    }
    if let Err(error) = file.sync_all() {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("同步 scrcpy-server 失败: {error}"));
    }
    drop(file);
    #[cfg(windows)]
    if path.exists() {
        let backup = dir.join(format!(".scrcpy-server-{}.bak", std::process::id()));
        std::fs::rename(&path, &backup)
            .map_err(|error| format!("备份旧 scrcpy-server 失败: {error}"))?;
        if let Err(error) = std::fs::rename(&temp, &path) {
            let _ = std::fs::rename(&backup, &path);
            let _ = std::fs::remove_file(&temp);
            return Err(format!("发布 scrcpy-server 失败: {error}"));
        }
        let _ = std::fs::remove_file(&backup);
    } else {
        std::fs::rename(&temp, &path).map_err(|error| {
            let _ = std::fs::remove_file(&temp);
            format!("发布 scrcpy-server 失败: {error}")
        })?;
    }
    #[cfg(not(windows))]
    std::fs::rename(&temp, &path).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        format!("发布 scrcpy-server 失败: {error}")
    })?;
    Ok(path)
}

fn spawn_log_reader(mut stream: impl Read + Send + 'static, output: Arc<Mutex<String>>) {
    thread::spawn(move || {
        let mut reader = BufReader::new(&mut stream);
        let mut buf = Vec::new();
        loop {
            // 单行硬上限 4KB: read_line 会先把整行读进 String, 设备端一行无换行
            // 输出即可把宿主内存无界放大(2027-01-01 深检 P2, worker.rs take 同款教训)
            buf.clear();
            if reader.read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
                if buf.len() > 4096 {
                    buf.truncate(4096);
                }
                let mut text = lock_recover(&output);
                if text.len() >= MAX_LOG_BYTES {
                    text.clear();
                }
                text.push_str(String::from_utf8_lossy(&buf).chars().take(500).collect::<String>().trim_end());
                text.push('\n');
            } else {
                break;
            }
        }
    });
}

fn with_log(error: String, log: &Arc<Mutex<String>>) -> String {
    let detail = log
        .lock()
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    match detail {
        Some(detail) => format!("{error}；设备返回：{detail}"),
        None => error,
    }
}

struct AndroidInput {
    stream: TcpStream,
    held_touch: bool,
    held_keys: HashSet<u32>,
    width: u16,
    height: u16,
}

impl AndroidInput {
    fn new(stream: TcpStream) -> Self {
        Self {
            stream,
            held_touch: false,
            held_keys: HashSet::new(),
            width: 1,
            height: 1,
        }
    }

    fn dispatch(&mut self, event: InputEvent) -> Result<(), String> {
        let packet = match event {
            InputEvent::Touch {
                phase,
                x,
                y,
                width,
                height,
            } => {
                let (x, y, width, height) = android_point(x, y, width, height)?;
                self.width = width;
                self.height = height;
                match phase {
                    TouchPhase::Down => {
                        let mut packets = if self.held_touch {
                            android_cancel_touches(width, height)
                        } else {
                            Vec::new()
                        };
                        packets.extend(android_touch(0, x, y, width, height));
                        self.held_touch = true;
                        packets
                    }
                    TouchPhase::Move => {
                        if self.held_touch {
                            android_touch(2, x, y, width, height)
                        } else {
                            Vec::new()
                        }
                    }
                    TouchPhase::Up => {
                        if self.held_touch {
                            self.held_touch = false;
                            android_touch(1, x, y, width, height)
                        } else {
                            Vec::new()
                        }
                    }
                    TouchPhase::Cancel => self.release_keys(width, height),
                }
            }
            InputEvent::Scroll {
                x,
                y,
                width,
                height,
                horizontal,
                vertical,
            } => {
                let (x, y, width, height) = android_point(x, y, width, height)?;
                self.width = width;
                self.height = height;
                android_scroll(x, y, width, height, horizontal, vertical)
            }
            // 位移增量/指针按键仅供 ESP32 相对指针, 绝对触控路径忽略
            InputEvent::PointerDelta { .. } | InputEvent::PointerButton { .. } => Vec::new(),
            InputEvent::Key { code, down, meta } => {
                if down {
                    self.held_keys.insert(code);
                } else {
                    self.held_keys.remove(&code);
                }
                android_key(code, down, meta)
            }
            InputEvent::Text { text } => android_text(&text),
            InputEvent::Reset => self.release_keys(self.width, self.height),
        };
        if packet.is_empty() {
            return Ok(());
        }
        self.stream
            .write_all(&packet)
            .and_then(|_| self.stream.flush())
            .map_err(|error| format!("发送 Android 输入失败: {error}"))?;
        Ok(())
    }

    fn release_keys(&mut self, width: u16, height: u16) -> Vec<u8> {
        let mut packets = if self.held_touch {
            android_cancel_touches(width, height)
        } else {
            Vec::new()
        };
        self.held_touch = false;
        for code in self.held_keys.drain() {
            packets.extend(android_key(code, false, 0));
        }
        packets
    }
}

fn android_point(x: f64, y: f64, width: u32, height: u32) -> Result<(u32, u32, u16, u16), String> {
    if !(1..=16384).contains(&width) || !(1..=16384).contains(&height) {
        return Err("Android 画面尺寸无效".into());
    }
    let px = (x.clamp(0.0, 1.0) * f64::from(width.saturating_sub(1))).round() as u32;
    let py = (y.clamp(0.0, 1.0) * f64::from(height.saturating_sub(1))).round() as u32;
    Ok((px, py, width as u16, height as u16))
}

fn android_touch(action: u8, x: u32, y: u32, width: u16, height: u16) -> Vec<u8> {
    let mut packet = vec![2, action];
    packet.extend(u64::MAX.wrapping_sub(1).to_be_bytes());
    packet.extend(x.to_be_bytes());
    packet.extend(y.to_be_bytes());
    packet.extend(width.to_be_bytes());
    packet.extend(height.to_be_bytes());
    packet.extend(
        (if matches!(action, 1 | 3) {
            0u16
        } else {
            u16::MAX
        })
        .to_be_bytes(),
    );
    packet.extend([0u8; 8]);
    packet
}

fn android_cancel_touches(width: u16, height: u16) -> Vec<u8> {
    let mut packets = android_touch(3, 0, 0, width, height);
    let mut secondary = android_touch(1, 0, 0, width, height);
    secondary[2..10].copy_from_slice(&u64::MAX.wrapping_sub(2).to_be_bytes());
    packets.extend(secondary);
    packets.extend(android_touch(1, 0, 0, width, height));
    packets
}

fn android_key(code: u32, down: bool, meta: u32) -> Vec<u8> {
    let mut packet = vec![0, u8::from(!down)];
    packet.extend(code.to_be_bytes());
    packet.extend(0u32.to_be_bytes());
    packet.extend(meta.to_be_bytes());
    packet
}

fn android_scroll(
    x: u32,
    y: u32,
    width: u16,
    height: u16,
    horizontal: f64,
    vertical: f64,
) -> Vec<u8> {
    let fixed = |value: f64| {
        ((value / 16.0 * 32768.0).round().clamp(-32768.0, 32767.0) as i16).to_be_bytes()
    };
    let mut packet = vec![3];
    packet.extend(x.to_be_bytes());
    packet.extend(y.to_be_bytes());
    packet.extend(width.to_be_bytes());
    packet.extend(height.to_be_bytes());
    packet.extend(fixed(horizontal));
    packet.extend(fixed(vertical));
    packet.extend([0u8; 4]);
    packet
}

fn android_text(text: &str) -> Vec<u8> {
    if text.len() <= 300 && text.bytes().all(|byte| (0x20..=0x7e).contains(&byte)) {
        let mut packet = vec![1];
        packet.extend((text.len() as u32).to_be_bytes());
        packet.extend(text.as_bytes());
        packet
    } else {
        let mut packet = vec![9];
        packet.extend(0u64.to_be_bytes());
        packet.push(1);
        packet.extend((text.len() as u32).to_be_bytes());
        packet.extend(text.as_bytes());
        packet
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::Quality;
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn idr_import_is_available() {
        assert!(contains_idr(&[0, 0, 1, 0x65]));
    }

    #[test]
    fn handshake_retries_closed_and_invalid_probe_connections() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock scrcpy");
        let port = listener.local_addr().expect("mock address").port();
        let server = thread::spawn(move || {
            let (first, _) = listener.accept().expect("first probe");
            drop(first);
            let (mut invalid, _) = listener.accept().expect("invalid probe");
            invalid.write_all(&[1]).expect("invalid ready");
            drop(invalid);
            let (mut media, _) = listener.accept().expect("media connection");
            media.write_all(&[0]).expect("ready byte");
            let mut metadata = [0u8; 68];
            let name = b"Mock Android";
            metadata[..name.len()].copy_from_slice(name);
            metadata[64..68].copy_from_slice(b"h264");
            media.write_all(&metadata).expect("metadata");
            thread::sleep(Duration::from_millis(50));
        });
        let child = Arc::new(Mutex::new(None));
        let log = Arc::new(Mutex::new(String::new()));
        let (name, stream, control) =
            connect_capture(port, &child, &log, None).expect("valid media handshake");
        assert_eq!(name, "Mock Android");
        drop(stream);
        drop(control);
        server.join().expect("mock server");
    }

    #[test]
    fn touch_and_scroll_match_scrcpy_4_wire_format() {
        let touch = android_touch(0, 100, 200, 1080, 2400);
        assert_eq!(touch.len(), 32);
        assert_eq!(&touch[..2], &[2, 0]);
        assert_eq!(&touch[2..10], &u64::MAX.wrapping_sub(1).to_be_bytes());
        assert_eq!(&touch[10..14], &100u32.to_be_bytes());
        assert_eq!(&touch[14..18], &200u32.to_be_bytes());
        assert_eq!(&touch[18..20], &1080u16.to_be_bytes());
        assert_eq!(&touch[20..22], &2400u16.to_be_bytes());

        let scroll = android_scroll(100, 200, 1080, 2400, 0.0, -2.0);
        assert_eq!(scroll.len(), 21);
        assert_eq!(&scroll[15..17], &(-4096i16).to_be_bytes());
    }

    #[test]
    fn key_and_cancel_packets_match_scrcpy_4_wire_format() {
        let key = android_key(66, true, 4096);
        assert_eq!(key.len(), 14);
        assert_eq!(&key[..2], &[0, 0]);
        assert_eq!(&key[2..6], &66u32.to_be_bytes());
        assert_eq!(&key[6..10], &0u32.to_be_bytes());
        assert_eq!(&key[10..14], &4096u32.to_be_bytes());

        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock control");
        let stream = TcpStream::connect(listener.local_addr().expect("address"))
            .expect("connect mock control");
        let mut input = AndroidInput::new(stream);
        input.held_touch = true;
        input.held_keys.insert(4);
        let packets = input.release_keys(1080, 2400);
        assert_eq!(&packets[..2], &[2, 3]);
        assert!(!input.held_touch);
        assert!(input.held_keys.is_empty());
        assert!(packets.len() >= 32 + 14);
    }

    #[test]
    fn duplicate_down_recovers_instead_of_wedging_input() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock control");
        let stream = TcpStream::connect(listener.local_addr().expect("address"))
            .expect("connect mock control");
        let mut input = AndroidInput::new(stream);
        let touch = InputEvent::Touch {
            phase: TouchPhase::Down,
            x: 0.5,
            y: 0.5,
            width: 1080,
            height: 2400,
        };
        input.dispatch(touch.clone()).expect("first down");
        input
            .dispatch(touch)
            .expect("duplicate down cancels old touch");
        assert!(input.held_touch);
    }

    #[test]
    fn normalized_points_are_clamped_inside_the_video() {
        assert_eq!(
            android_point(0.0, 1.0, 1080, 2400).expect("point"),
            (0, 2399, 1080, 2400)
        );
        assert!(android_point(0.5, 0.5, 0, 2400).is_err());
    }

    #[test]
    #[ignore = "requires a connected Android device in CCFLASH_ANDROID_SERIAL"]
    fn live_android_prepare_completes_media_handshake() {
        let serial =
            std::env::var("CCFLASH_ANDROID_SERIAL").expect("CCFLASH_ANDROID_SERIAL is required");
        let root = std::env::temp_dir().join(format!(
            "ccflash-android-live-handshake-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("create test data directory");
        let adb = AdbRuntime::discover(&root).expect("discover adb");
        let mut capture = prepare(
            &root,
            &adb,
            &serial,
            AdaptiveProfile::for_level(Quality::Balanced.base_level()),
        )
        .expect("prepare Android media handshake");
        assert!(!capture.device_name.trim().is_empty());
        let input = capture
            .take_input()
            .expect("prepare Android input channel")
            .expect("scrcpy control socket");
        assert!(input.capabilities().pointer);
        input
            .send(InputEvent::Key {
                code: 0,
                down: true,
                meta: 0,
            })
            .expect("send no-op Android key down");
        input
            .send(InputEvent::Key {
                code: 0,
                down: false,
                meta: 0,
            })
            .expect("send no-op Android key up");
        thread::sleep(Duration::from_millis(100));
        input.reset();
        input
            .send(InputEvent::Reset)
            .expect("Android control worker remains healthy");
        capture
            .stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("set live stream timeout");
        let mut header = [0u8; 12];
        capture
            .stream
            .read_exact(&mut header)
            .expect("read live session metadata");
        let timestamp_flags = u64::from_be_bytes(header[..8].try_into().expect("timestamp header"));
        let height = u32::from_be_bytes(header[8..].try_into().expect("height header"));
        assert_ne!(timestamp_flags & SESSION_FLAG, 0);
        assert!(height > 0);
        drop(capture);
        std::fs::remove_dir_all(root).expect("remove test data directory");
    }
}
