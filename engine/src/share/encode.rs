#[cfg(not(target_os = "macos"))]
use openh264::encoder::{Encoder, EncoderConfig, FrameType, RateControlMode};
#[cfg(not(target_os = "macos"))]
use openh264::formats::{RgbaSliceU8, YUVBuffer};
#[cfg(not(target_os = "macos"))]
use openh264::{OpenH264API, Timestamp};

// macOS: VideoToolbox 硬件编码后端(encode_vt.rs); 其余平台: openh264 软编(接口一致)
#[cfg(target_os = "macos")]
pub(crate) use super::encode_vt::H264Pipeline;
#[cfg(not(target_os = "macos"))]
use std::time::Instant;
#[cfg(not(target_os = "macos"))]
use xcap::image::imageops::{resize, FilterType};
#[cfg(not(target_os = "macos"))]
use xcap::image::RgbaImage;

use crate::protocol::model::{
    MediaQuality, SHARE_TARGET_BITRATE_BPS, SHARE_TARGET_FPS, SHARE_TARGET_HEIGHT,
    SHARE_TARGET_WIDTH,
};

#[derive(Clone, Copy, Debug)]
pub(crate) struct EncodeOptions {
    pub(crate) max_width: u32,
    pub(crate) max_height: u32,
    pub(crate) bitrate_bps: u32,
    pub(crate) max_fps: f32,
}

impl Default for EncodeOptions {
    fn default() -> Self {
        Self {
            max_width: SHARE_TARGET_WIDTH,
            max_height: SHARE_TARGET_HEIGHT,
            bitrate_bps: SHARE_TARGET_BITRATE_BPS,
            max_fps: SHARE_TARGET_FPS as f32,
        }
    }
}

impl EncodeOptions {
    pub(crate) fn from_quality(quality: MediaQuality) -> Self {
        Self {
            max_width: quality.width,
            max_height: quality.height,
            bitrate_bps: quality.bitrate_bps,
            max_fps: quality.fps as f32,
        }
    }
}

#[derive(Debug)]
#[allow(dead_code)]
pub(crate) struct EncodedPacket {
    pub(crate) data: Vec<u8>,
    pub(crate) keyframe: bool,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) encode_us: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct EncodeStats {
    pub(crate) frames: u64,
    pub(crate) bytes: u64,
    pub(crate) keyframes: u64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) last_encode_us: u64,
}

#[cfg(not(target_os = "macos"))]
pub(crate) struct H264Pipeline {
    encoder: Encoder,
    options: EncodeOptions,
    stats: EncodeStats,
}

#[cfg(not(target_os = "macos"))]
impl H264Pipeline {
    pub(crate) fn new(options: EncodeOptions) -> Result<Self, String> {
        // 超上限(>4K)不再拒绝而是钳制: 帧侧 fit_even_dimensions 本就按纵横比下采样到
        // max 之内, 拒绝只会把"原画档+高分辨率显示器"变成创建期被吞错的僵尸会话。
        // (2026-12-22 深检 P2-45)
        let max_width = even_dimension(options.max_width.min(3840));
        let max_height = even_dimension(options.max_height.min(2160));
        if max_width < 2 || max_height < 2 {
            return Err("H.264 目标分辨率无效".into());
        }
        let config = EncoderConfig::new()
            .set_bitrate_bps(options.bitrate_bps)
            .max_frame_rate(options.max_fps)
            .rate_control_mode(RateControlMode::Bitrate)
            .enable_skip_frame(true);
        let encoder = Encoder::with_api_config(OpenH264API::from_source(), config)
            .map_err(|error| format!("初始化 H.264 编码器失败: {error}"))?;
        Ok(Self {
            encoder,
            options: EncodeOptions {
                max_width,
                max_height,
                ..options
            },
            stats: EncodeStats::default(),
        })
    }

    pub(crate) fn encode_rgba(
        &mut self,
        raw: &[u8],
        width: u32,
        height: u32,
        timestamp_ms: u64,
    ) -> Result<Option<EncodedPacket>, String> {
        if width == 0 || height == 0 || raw.len() != width as usize * height as usize * 4 {
            return Err("RGBA 帧尺寸与数据长度不一致".into());
        }
        let started = Instant::now();
        let (target_width, target_height) = fit_even_dimensions(
            width,
            height,
            self.options.max_width,
            self.options.max_height,
        );
        // from_raw 消耗 Vec: 借用入参需此拷贝(Windows 软编路径; VT 主路径已零拷贝)
        let image = RgbaImage::from_raw(width, height, raw.to_vec())
            .ok_or_else(|| "无法创建 RGBA 帧".to_string())?;
        let image = if target_width != width || target_height != height {
            resize(&image, target_width, target_height, FilterType::Triangle)
        } else {
            image
        };
        let rgba = RgbaSliceU8::new(
            image.as_raw(),
            (image.width() as usize, image.height() as usize),
        );
        let yuv = YUVBuffer::from_rgb_source(rgba);
        let bitstream = self
            .encoder
            .encode_at(&yuv, Timestamp::from_millis(timestamp_ms))
            .map_err(|error| format!("H.264 编码失败: {error}"))?;
        let frame_type = bitstream.frame_type();
        if frame_type == FrameType::Invalid {
            return Err("H.264 编码器返回无效帧".into());
        }
        if frame_type == FrameType::Skip {
            return Ok(None);
        }
        let data = bitstream.to_vec();
        if data.is_empty() {
            return Ok(None);
        }
        let keyframe = matches!(frame_type, FrameType::IDR | FrameType::I);
        let encode_us = started.elapsed().as_micros().min(u64::MAX as u128) as u64;
        self.stats.frames = self.stats.frames.saturating_add(1);
        self.stats.bytes = self.stats.bytes.saturating_add(data.len() as u64);
        self.stats.keyframes = self.stats.keyframes.saturating_add(u64::from(keyframe));
        self.stats.width = image.width();
        self.stats.height = image.height();
        self.stats.last_encode_us = encode_us;
        Ok(Some(EncodedPacket {
            data,
            keyframe,
            width: image.width(),
            height: image.height(),
            encode_us,
        }))
    }

    pub(crate) fn stats(&self) -> EncodeStats {
        self.stats
    }

    pub(crate) fn force_keyframe(&mut self) -> Result<(), String> {
        let result = unsafe { self.encoder.raw_api().force_intra_frame(true) };
        if result < 0 {
            Err(format!("请求 H.264 关键帧失败: code={result}"))
        } else {
            Ok(())
        }
    }
}

pub(crate) fn fit_even_dimensions(width: u32, height: u32, max_width: u32, max_height: u32) -> (u32, u32) {
    let scale = (max_width as f64 / width as f64)
        .min(max_height as f64 / height as f64)
        .min(1.0);
    (
        even_dimension((width as f64 * scale).round() as u32).min(max_width),
        even_dimension((height as f64 * scale).round() as u32).min(max_height),
    )
}

pub(crate) fn even_dimension(value: u32) -> u32 {
    value.max(2) & !1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn gradient_rgba(width: u32, height: u32) -> Vec<u8> {
        let mut data = Vec::with_capacity(width as usize * height as usize * 4);
        for y in 0..height {
            for x in 0..width {
                data.extend_from_slice(&[
                    (x * 255 / width.max(1)) as u8,
                    (y * 255 / height.max(1)) as u8,
                    96,
                    255,
                ]);
            }
        }
        data
    }

    #[test]
    #[ignore = "release-mode 1080p30 encoder benchmark"]
    fn hd_1080p30_encode_benchmark() {
        use std::time::Duration;

        let mut pipeline =
            H264Pipeline::new(EncodeOptions::from_quality(MediaQuality::hd())).expect("HD encoder");
        let frame = gradient_rgba(1920, 1080);
        let frames = 90u64;
        let mut encoded = 0u64;
        let mut encode_samples = Vec::with_capacity(frames as usize);
        let started = Instant::now();
        for index in 0..frames {
            let packet = pipeline
                .encode_rgba(&frame.clone(), 1920, 1080, index * 33)
                .expect("encode HD frame");
            if let Some(packet) = packet {
                encoded += 1;
                encode_samples.push(packet.encode_us);
            }
        }
        let elapsed = started.elapsed();
        let stats = pipeline.stats();
        let fps = frames as f64 / elapsed.as_secs_f64();
        let first_encode_us = encode_samples.first().copied().unwrap_or_default();
        encode_samples.sort_unstable();
        let p95_index = encode_samples
            .len()
            .saturating_mul(95)
            .div_ceil(100)
            .saturating_sub(1);
        let p95_encode_us = encode_samples.get(p95_index).copied().unwrap_or_default();
        eprintln!(
            "HD_ENCODE_BENCHMARK frames={frames} encoded={encoded} elapsed_ms={} encode_fps={fps:.2} first_encode_us={first_encode_us} p95_encode_us={p95_encode_us} last_encode_us={}",
            elapsed.as_millis(),
            stats.last_encode_us
        );
        assert!(elapsed > Duration::ZERO);
        assert!(
            encoded >= frames * 4 / 5,
            "too few packets: {encoded}/{frames}"
        );
        assert!(
            fps >= 30.0,
            "1080p30 benchmark missed realtime throughput: {fps:.2} fps"
        );
        assert!(
            first_encode_us <= 2_000_000,
            "first HD frame exceeded 2s: {first_encode_us}us"
        );
        assert_eq!((stats.width, stats.height), (1920, 1080));
    }

    #[test]
    fn scales_to_even_dimensions_within_bounds() {
        let (w, h) = fit_even_dimensions(2880, 1800, 1280, 720);
        assert_eq!((w, h), (1152, 720));
        assert_eq!(w % 2, 0);
        assert_eq!(h % 2, 0);
    }

    #[test]
    fn encodes_synthetic_rgba_to_h264() {
        let mut pipeline = H264Pipeline::new(EncodeOptions::default()).expect("H.264 encoder");
        // VT 异步产出首帧受整机负载影响, 可能超生产路径 1s 等待窗(设计: 超时按
        // 丢帧返回 None, 管线自恢复)。测试重试至多 5 帧; 每帧强制关键帧,
        // 保证首个产出的包满足关键帧断言(2026-12-25 负载下 1/6 flake 实锤)。
        let mut packet = None;
        for frame in 0..5_u64 {
            pipeline.force_keyframe().expect("force keyframe");
            packet = pipeline
                .encode_rgba(&gradient_rgba(128, 72), 128, 72, frame * 33)
                .expect("encode");
            if packet.is_some() {
                break;
            }
        }
        let packet = packet.expect("packet within retries");
        assert!(!packet.data.is_empty());
        assert!(packet.keyframe);
        assert_eq!((packet.width, packet.height), (128, 72));
        assert!(packet.encode_us > 0);
        assert!(pipeline.stats().frames >= 1);
    }
}
