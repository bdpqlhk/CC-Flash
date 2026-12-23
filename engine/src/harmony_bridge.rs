//! 鸿蒙视频桥(纯 Rust, 替代 harmony-video-bridge Swift 二进制)。
//!
//! 由 Java 编排器(HarmonyMirror.jar)以 `ProcessBuilder(videoBridge, quality, tempDir)`
//! 拉起; stdin 框架协议与 Swift 版逐字对齐:
//!   头 12 字节 = kind u32 BE + time_or_mode u64 BE
//!   kind & 0x8000_0000 → JPEG 引导帧(len = 低 31 位, ≤4MB; time_or_mode = 缩放除数)
//!   kind == 0 → 观察快照(time_or_mode = 会话 id), 写 `<tempDir>/snapshot-<id>.jpeg`
//!   其余 → 鸿蒙 H.264(Annex-B, ≤16MB): openh264 软解 → RGBA → 软编(画质缩放/IDR)
//! stdout: [len u32 BE][pts u64 BE(微秒)][Annex-B], 关键帧前置流内 SPS/PPS。
//! stderr 错误契约: "CCFLASH_HARMONY {json}" + exit(1)。
//!
//! 线程模型: 编码器(VT 会话持原生指针, 非 Send)独占编码线程; 主循环只解码与
//! 投递; 静屏重发线程经共享状态投递 —— 编码调用单点化, 不跨线程。
//! 引擎二进制经 argv0 基名分发进入本模式(HarmonyMirror 以 `harmony-bridge` 文件名
//! 拉起引擎, 见 main.rs; 显式 `--harmony-bridge` 亦可)。

use std::io::{Read, Write};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::share::encode::H264Pipeline;

const MAX_FRAME: usize = 16 * 1024 * 1024;
const MAX_BOOTSTRAP: usize = 4 * 1024 * 1024;
const STATIC_REPEAT_SECS: f64 = 1.0;

struct QualityPlan {
    max_dim: u32,
    bitrate_bps: u32,
    fps: f32,
}

fn quality_plan(mode: u64) -> QualityPlan {
    match mode {
        1 => QualityPlan {
            max_dim: 3840,
            bitrate_bps: 24_000_000,
            fps: 60.0,
        },
        2 => QualityPlan {
            max_dim: 1280,
            bitrate_bps: 1_500_000,
            fps: 30.0,
        },
        _ => QualityPlan {
            max_dim: 1920,
            bitrate_bps: 8_000_000,
            fps: 30.0,
        },
    }
}

fn fail(message: &str) -> String {
    let value = serde_json::json!({ "type": "error", "message": message });
    format!("CCFLASH_HARMONY {value}")
}

/// 共享状态: 最新解码帧(静屏重发用) + 编码请求通道。
struct Shared {
    latest: Mutex<Option<(Vec<u8>, u32, u32)>>, // RGBA + 宽 + 高
    last_encode: Mutex<Instant>,
    encode_tx: mpsc::Sender<EncodeMsg>,
}

enum EncodeMsg {
    Frame { rgba: Vec<u8>, width: u32, height: u32, pts_ms: u64 },
    StaticRepeat { rgba: Vec<u8>, width: u32, height: u32 },
}

/// 编码线程主体: 消费编码请求(实时帧 + 静屏重发), 独占编码器。
fn encode_worker(
    rx: mpsc::Receiver<EncodeMsg>,
    stdout: Arc<Mutex<std::io::Stdout>>,
    plan: QualityPlan,
) -> Result<(), String> {
    let mut encoder = H264Pipeline::new(crate::share::encode::EncodeOptions {
        max_width: plan.max_dim,
        max_height: plan.max_dim,
        bitrate_bps: plan.bitrate_bps,
        max_fps: plan.fps,
    })?;
    let mut last_keyframe = Instant::now() - Duration::from_secs(3600);
    let mut last_frame = Instant::now() - Duration::from_secs(3600);
    loop {
        match rx.recv() {
            Ok(EncodeMsg::StaticRepeat { rgba, width, height }) => {
                // 静屏重发: 强制 IDR(新观众立刻拿到关键帧), 帧率门跳过
                let pts_ms = 0u64;
                if last_keyframe.elapsed().as_secs_f64() < 0.9 {
                    // 不足 IDR 间隔则等下一轮
                    continue;
                }
                encoder.force_keyframe()?;
                last_keyframe = Instant::now();
                match encoder.encode_rgba(rgba, width, height, pts_ms) {
                    Ok(Some(packet)) => {
                        let frame = framed(&packet.data);
                        let mut out = stdout.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        if emit(&mut out, &frame).is_err() {
                            return Ok(());
                        }
                    }
                    Ok(None) => {}
                    Err(error) => return Err(format!("编码失败: {error}")),
                }
            }
            Ok(EncodeMsg::Frame { rgba, width, height, pts_ms }) => {
                // 实时帧按画质档节奏门控(openh264 无内部帧率门, 显式节流)
                let gap = Duration::from_secs_f64(1.0 / f64::from(plan.fps.max(1.0)));
                if last_frame.elapsed() < gap {
                    continue;
                }
                last_frame = Instant::now();
                if last_keyframe.elapsed().as_secs_f64() >= 0.9 {
                    encoder.force_keyframe()?;
                    last_keyframe = Instant::now();
                }
                match encoder.encode_rgba(rgba, width, height, pts_ms) {
                    Ok(Some(packet)) => {
                        let frame = framed(&packet.data);
                        let mut out = stdout.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        if emit(&mut out, &frame).is_err() {
                            return Ok(()); // 宿主收尾, 正常退出
                        }
                    }
                    Ok(None) => {}
                    Err(error) => return Err(format!("编码失败: {error}")),
                }
            }
            Err(_) => return Ok(()), // 通道关闭, 宿主收尾
        }
    }
}

fn emit(out: &mut std::io::Stdout, frame: &[u8]) -> std::io::Result<()> {
    let pts_us = 0u64;
    out.write_all(&(frame.len() as u32).to_be_bytes())?;
    out.write_all(&pts_us.to_be_bytes())?;
    out.write_all(frame)?;
    out.flush()
}

fn framed(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 12);
    let pts_us = 0u64;
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&pts_us.to_be_bytes());
    out.extend_from_slice(data);
    out
}

/// 桥主入口(引擎 main 按 argv0 基名/`--harmony-bridge` 分发进入)。
pub fn run(quality_mode: u64, snapshot_dir: &str) -> Result<(), String> {
    let plan = quality_plan(quality_mode);
    let (encode_tx, encode_rx) = mpsc::channel::<EncodeMsg>();
    let start = Instant::now();
    let stdout = Arc::new(Mutex::new(std::io::stdout()));

    // 编码线程(独占编码器): 消费实时帧与静屏重发请求
    let _encode_handle = {
        let stdout = Arc::clone(&stdout);
        std::thread::Builder::new()
            .name("harmony-encode".into())
            .spawn(move || encode_worker(encode_rx, stdout, plan))
            .map_err(|error| format!("编码线程启动失败: {error}"))?
    };

    let shared = Arc::new(Shared {
        latest: Mutex::new(None),
        last_encode: Mutex::new(Instant::now()),
        encode_tx,
    });
    // 静屏重发线程: 读共享 latest, 经 encode_tx 递编码线程(编/发单点)
    let tick_shared = Arc::clone(&shared);
    std::thread::Builder::new()
        .name("harmony-static".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_secs_f64(STATIC_REPEAT_SECS));
            let Some((rgba, width, height)) = tick_shared.latest.lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()).clone() else { continue };
            // 静屏重发走 0.8s 最小间隔门(与 Swift 原语义一致)
            if tick_shared.last_encode.lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()).elapsed()
                < Duration::from_secs_f64(0.8)
            {
                continue;
            }
            let _ = tick_shared.encode_tx.send(EncodeMsg::StaticRepeat { rgba, width, height });
        })
        .map_err(|error| format!("静屏重发线程启动失败: {error}"))?;

    let mut decoder = openh264::decoder::Decoder::new()
        .map_err(|error| format!("初始化鸿蒙解码器失败: {error}"))?;

    let mut stdin = std::io::stdin().lock();
    loop {
        let header = [0u8; 12];
        let read = read_exact_or_none(&mut stdin, header.len())
            .map_err(|error| format!("视频管道读取失败: {error}"))?;
        if read.is_none() {
            return Ok(()); // EOF: 正常退出(宿主收尾)
        }
        let kind = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        let time_or_mode = u64::from_be_bytes([
            header[4], header[5], header[6], header[7], header[8], header[9], header[10],
            header[11],
        ]);
        if kind & 0x8000_0000 != 0 {
            let length = (kind & 0x7fff_ffff) as usize;
            if length == 0 || length > MAX_BOOTSTRAP {
                return Err(fail("鸿蒙首帧数据无效"));
            }
            let jpeg = read_exact_or_none(&mut stdin, length)
                .map_err(|error| format!("视频管道读取失败: {error}"))?
                .ok_or_else(|| fail("鸿蒙首帧数据无效"))?;
            let scale = (time_or_mode as usize).clamp(1, 3);
            bootstrap(&shared, &jpeg, scale)?;
            continue;
        }
        if kind == 0 {
            snapshot(&shared, time_or_mode, snapshot_dir)?;
            continue;
        }
        let length = kind as usize;
        if length == 0 || length > MAX_FRAME {
            return Err(fail("输入帧大小无效或管道中断"));
        }
        let packet = read_exact_or_none(&mut stdin, length)
            .map_err(|error| format!("视频管道读取失败: {error}"))?
            .ok_or_else(|| fail("视频管道数据不完整"))?;
        let Some(decoded) = decoder
            .decode(&packet)
            .map_err(|error| fail(&format!("视频解码失败: {error}")))?
        else {
            continue;
        };
        let (width, height) = decoded.dimensions_uv();
        let (width, height) = (width * 2, height * 2);
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            return Err(fail("视频分辨率超出范围"));
        }
        let mut rgba = vec![0u8; width * height * 4];
        decoded.write_rgba8(&mut rgba);
        let pts_ms = start.elapsed().as_millis() as u64;
        let _ = shared.encode_tx.send(EncodeMsg::Frame { rgba, width: width as u32, height: height as u32, pts_ms });
    }
}

fn bootstrap(shared: &Arc<Shared>, jpeg: &[u8], scale: usize) -> Result<(), String> {
    let image = image::load_from_memory(jpeg)
        .map_err(|error| fail(&format!("鸿蒙引导帧解码失败: {error}")))?;
    if !(2..=8192).contains(&image.width()) || !(2..=8192).contains(&image.height()) {
        return Err(fail("鸿蒙引导帧尺寸无效"));
    }
    let width = (image.width() / scale as u32 / 2) * 2;
    let height = (image.height() / scale as u32 / 2) * 2;
    let scaled = image.resize_exact(width.max(2), height.max(2), image::imageops::FilterType::Triangle);
    let rgba = scaled.to_rgba8().into_raw();
    let _ = shared.encode_tx.send(EncodeMsg::Frame { rgba, width: scaled.width(), height: scaled.height(), pts_ms: 0 });
    Ok(())
}

fn snapshot(shared: &Arc<Shared>, id: u64, dir: &str) -> Result<(), String> {
    let latest = shared.latest.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
    let Some((rgba, width, height)) = latest else { return Ok(()) };
    let Some(image) = image::RgbaImage::from_raw(width, height, rgba) else {
        return Err(fail("观察画面尺寸无效"));
    };
    let path = std::path::Path::new(dir).join(format!("snapshot-{id}.jpeg"));
    image
        .save_with_format(&path, image::ImageFormat::Jpeg)
        .map_err(|error| fail(&format!("无法保存观察画面: {error}")))
}

fn read_exact_or_none(reader: &mut impl Read, size: usize) -> std::io::Result<Option<Vec<u8>>> {
    let mut data = vec![0u8; size];
    let mut filled = 0;
    while filled < size {
        match reader.read(&mut data[filled..])? {
            0 => return Ok(None),
            read => filled += read,
        }
    }
    Ok(Some(data))
}
