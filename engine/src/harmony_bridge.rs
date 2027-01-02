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

/// 共享状态: 最新解码帧(静屏重发用, Arc 免 1080p≈8MB/帧的整帧 memcpy) +
/// 编码请求通道 + 最近出帧时刻(静屏重发节流门)。
/// 最新帧三元组(Arc 免整帧 memcpy)
type LatestFrame = (std::sync::Arc<Vec<u8>>, u32, u32);

struct Shared {
    latest: Mutex<Option<LatestFrame>>,
    last_encode: Arc<Mutex<Instant>>,
    encode_tx: mpsc::SyncSender<EncodeMsg>,
}

enum EncodeMsg {
    Frame { rgba: std::sync::Arc<Vec<u8>>, width: u32, height: u32, pts_ms: u64 },
    StaticRepeat { rgba: std::sync::Arc<Vec<u8>>, width: u32, height: u32 },
}

/// 编码线程主体: 消费编码请求(实时帧 + 静屏重发), 独占编码器。
/// 出帧成功即刷新 last_encode(静屏重发 0.8s 节流门的唯一写入点);
/// 致命错误经 stderr CCFLASH_HARMONY 契约上报后退出 —— 主循环检测到通道
/// 关闭会同步退出进程, 不再静默冻结画面(2026-12-24 深检 P2-4)。
fn encode_worker(
    rx: mpsc::Receiver<EncodeMsg>,
    stdout: Arc<Mutex<std::io::Stdout>>,
    last_encode: Arc<Mutex<Instant>>,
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
        let emitted = |stdout: &Arc<Mutex<std::io::Stdout>>, packet: &[u8]| -> bool {
            // 线协议单层封装由 emit 完成([len u32][pts u64][AnnexB], 与模块头注释和
            // 主进程 harmony.rs 读取侧一致)。此前先 framed 再 emit 造成双重封装,
            // 每帧 payload 前多 12 字节内头 → 鸿蒙画面数据错乱(2027-01-01 深检 P0)。
            let mut out = stdout.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if emit(&mut out, packet).is_err() {
                return false;
            }
            *last_encode.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Instant::now();
            true
        };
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
                match encoder.encode_rgba(&rgba, width, height, pts_ms) {
                    Ok(Some(packet)) => {
                        if !emitted(&stdout, &packet.data) {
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
                match encoder.encode_rgba(&rgba, width, height, pts_ms) {
                    Ok(Some(packet)) => {
                        if !emitted(&stdout, &packet.data) {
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

/// 桥主入口(引擎 main 按 argv0 基名/`--harmony-bridge` 分发进入)。
pub fn run(quality_mode: u64, snapshot_dir: &str) -> Result<(), String> {
    let plan = quality_plan(quality_mode);
    // 有界通道 + 丢新帧: VT 编码停滞(GPU 争抢/假死, 1 帧/s)时旧实现以手机侧
    // 30fps × 8-64MB/帧无界积压 → 引擎 OOM(2027-01-01 深检 P1)。容量 4 = 约
    // 133ms @30fps 的编码缓冲, 队列满即丢最新帧(静屏重发会补关键帧)。
    let (encode_tx, encode_rx) = mpsc::sync_channel::<EncodeMsg>(4);
    let start = Instant::now();
    let stdout = Arc::new(Mutex::new(std::io::stdout()));

    // 编码线程(独占编码器): 消费实时帧与静屏重发请求; 错误契约上 stderr
    let last_encode = Arc::new(Mutex::new(Instant::now()));
    let _encode_handle = {
        let stdout = Arc::clone(&stdout);
        let last_encode = Arc::clone(&last_encode);
        std::thread::Builder::new()
            .name("harmony-encode".into())
            .spawn(move || {
                let result = encode_worker(encode_rx, stdout, last_encode, plan);
                if let Err(message) = &result {
                    eprintln!("{}", fail(message));
                }
                result
            })
            .map_err(|error| format!("编码线程启动失败: {error}"))?
    };

    let shared = Arc::new(Shared {
        latest: Mutex::new(None),
        last_encode,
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
            let _ = tick_shared.encode_tx.try_send(EncodeMsg::StaticRepeat { rgba, width, height });
        })
        .map_err(|error| format!("静屏重发线程启动失败: {error}"))?;

    let mut decoder = openh264::decoder::Decoder::new()
        .map_err(|error| format!("初始化鸿蒙解码器失败: {error}"))?;

    let mut stdin = std::io::stdin().lock();
    loop {
        let Some((kind, time_or_mode)) =
            read_header(&mut stdin).map_err(|error| format!("视频管道读取失败: {error}"))?
        else {
            return Ok(()); // EOF: 正常退出(宿主收尾)
        };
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
        // 记录最新帧: 静屏重发线程与观察快照共享(2026-12-24 深检 P2-3:
        // 此前 latest 只读不写, 两条契约从未生效)
        let rgba = std::sync::Arc::new(rgba);
        *shared.latest.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some((std::sync::Arc::clone(&rgba), width as u32, height as u32));
        let pts_ms = start.elapsed().as_millis() as u64;
        if shared
            .encode_tx
            .send(EncodeMsg::Frame {
                rgba,
                width: width as u32,
                height: height as u32,
                pts_ms,
            })
            .is_err()
        {
            // 编码线程已死亡: 静默吞掉会让画面永久冻结且无任何上报, 带错误契约退出
            return Err(fail("编码线程已退出，视频输出终止"));
        }
    }
}

/// 扫描 JPEG 段结构取 SOF0/1/2 声明的宽高(解压前预检; 解析失败返回 None 按拒收处理)
fn jpeg_dimensions(jpeg: &[u8]) -> Option<(u32, u32)> {
    if jpeg.len() < 4 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
        return None; // 非 SOI 开头
    }
    let mut i = 2usize;
    while i + 4 <= jpeg.len() {
        if jpeg[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = jpeg[i + 1];
        if marker == 0xD8 || (0xD0..=0xD7).contains(&marker) {
            i += 2; // SOI/RST 无长度段
            continue;
        }
        let len = u16::from_be_bytes([jpeg[i + 2], jpeg[i + 3]]) as usize;
        if len < 2 || i + 2 + len > jpeg.len() {
            return None;
        }
        if (0xC0..=0xCF).contains(&marker) && ![0xC4, 0xC8, 0xCC].contains(&marker) {
            if i + 9 > jpeg.len() {
                return None;
            }
            let height = u16::from_be_bytes([jpeg[i + 5], jpeg[i + 6]]) as u32;
            let width = u16::from_be_bytes([jpeg[i + 7], jpeg[i + 8]]) as u32;
            return Some((width, height));
        }
        i += 2 + len;
    }
    None
}

fn bootstrap(shared: &Arc<Shared>, jpeg: &[u8], scale: usize) -> Result<(), String> {
    // 解压炸弹预检: 先扫 JPEG SOF 段拿真实宽高, 超 8192 直接拒绝 —— 不让声明
    // 超大尺寸的压缩后小 JPEG 进解码器(2027-01-01 深检 P2; image 0.25 默认
    // Limits 非严格且无公开的 with_limits)
    match jpeg_dimensions(jpeg) {
        Some((w, h)) if w <= 8192 && h <= 8192 => {}
        _ => return Err(fail("鸿蒙引导帧尺寸无效")),
    }
    let image = image::load_from_memory(jpeg)
        .map_err(|error| fail(&format!("鸿蒙引导帧解码失败: {error}")))?;
    if !(2..=8192).contains(&image.width()) || !(2..=8192).contains(&image.height()) {
        return Err(fail("鸿蒙引导帧尺寸无效"));
    }
    let width = (image.width() / scale as u32 / 2) * 2;
    let height = (image.height() / scale as u32 / 2) * 2;
    let scaled = image.resize_exact(width.max(2), height.max(2), image::imageops::FilterType::Triangle);
    let rgba = std::sync::Arc::new(scaled.to_rgba8().into_raw());
    *shared.latest.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
        Some((std::sync::Arc::clone(&rgba), scaled.width(), scaled.height()));
    // 满即丢该帧(解码→编码有界通道的背压): 静屏重发 IDR 会补画面, 不阻塞解码主循环
            let _ = shared.encode_tx.try_send(EncodeMsg::Frame { rgba, width: scaled.width(), height: scaled.height(), pts_ms: 0 });
    Ok(())
}

fn snapshot(shared: &Arc<Shared>, id: u64, dir: &str) -> Result<(), String> {
    let latest = shared.latest.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
    let Some((rgba, width, height)) = latest else { return Ok(()) };
    let Some(image) = image::RgbaImage::from_raw(width, height, rgba.as_ref().clone()) else {
        return Err(fail("观察画面尺寸无效"));
    };
    let path = std::path::Path::new(dir).join(format!("snapshot-{id}.jpeg"));
    image
        .save_with_format(&path, image::ImageFormat::Jpeg)
        .map_err(|error| fail(&format!("无法保存观察画面: {error}")))
}

fn read_header(reader: &mut impl Read) -> std::io::Result<Option<(u32, u64)>> {
    let mut header = [0u8; 12];
    match reader.read_exact(&mut header) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let [a, b, c, d, e, f, g, h, i, j, k, l] = header;
    Ok(Some((
        u32::from_be_bytes([a, b, c, d]),
        u64::from_be_bytes([e, f, g, h, i, j, k, l]),
    )))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_wire_header_and_leaves_payload_unread() {
        let mut input: &[u8] = &[
            0x80, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 2, // bootstrap header: three bytes, scale two
            1, 2, 3, // payload
            0, 0, 0, 0, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, // snapshot header
        ];
        assert_eq!(read_header(&mut input).unwrap(), Some((0x8000_0003, 2)));
        assert_eq!(
            read_exact_or_none(&mut input, 3).unwrap().as_deref(),
            Some(&[1, 2, 3][..])
        );
        assert_eq!(
            read_header(&mut input).unwrap(),
            Some((0, 0x0123_4567_89ab_cdef))
        );
        assert_eq!(read_header(&mut input).unwrap(), None);
    }
}
