use crate::protocol::model::{MediaQuality, WorkerCapabilityState};
use super::platform::CapturedFrame;
use std::time::{Duration, Instant};

#[cfg(feature = "share-encode")]
use super::encode::{EncodeOptions, EncodedPacket, H264Pipeline};

#[cfg(feature = "share-encode")]
const KEYFRAME_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug)]
pub(crate) struct EncodeSummary {
    pub(crate) frames: u64,
    pub(crate) bytes: u64,
    pub(crate) keyframes: u64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) last_encode_us: u64,
}

pub(crate) struct PipelineOutput {
    #[cfg(feature = "share-encode")]
    #[cfg_attr(not(feature = "share-webrtc"), allow(dead_code))]
    pub(crate) packet: Option<EncodedPacket>,
    pub(crate) stats: Option<EncodeSummary>,
}

impl PipelineOutput {
    fn empty() -> Self {
        Self {
            #[cfg(feature = "share-encode")]
            packet: None,
            stats: None,
        }
    }
}

pub(crate) struct MediaPipeline {
    quality: MediaQuality,
    #[cfg(feature = "share-encode")]
    encoder: Option<H264Pipeline>,
    #[cfg(feature = "share-encode")]
    last_encode_at: Option<Instant>,
    #[cfg(feature = "share-encode")]
    last_stats_at: Option<Instant>,
    #[cfg(feature = "share-encode")]
    last_keyframe_at: Option<Instant>,
    #[cfg(feature = "share-encode")]
    encoder_error: Option<String>,
    /// 传输层丢帧后的补帧请求(深检 P2-43): 下一帧强制 IDR, 把慢消费者花屏窗口
    /// 从"等周期性 IDR(≤2s)"缩到"下一帧"。
    #[cfg(feature = "share-encode")]
    force_keyframe_next: bool,
}

impl MediaPipeline {
    pub(crate) fn new(quality: MediaQuality) -> Self {
        #[cfg(feature = "share-encode")]
        {
            // 创建失败不得静默吞掉(深检 P2-46): 记入 encoder_error 后, enrich_capabilities
            // 的既有分支会把真实原因上报主进程, 而非误导性的"屏幕与窗口采集可用"。
            let mut encoder_error = None;
            let encoder = match H264Pipeline::new(EncodeOptions::from_quality(quality)) {
                Ok(encoder) => Some(encoder),
                Err(error) => {
                    encoder_error = Some(error);
                    None
                }
            };
            Self {
                quality,
                encoder,
                last_encode_at: None,
                last_stats_at: None,
                last_keyframe_at: None,
                encoder_error,
                force_keyframe_next: false,
            }
        }
        #[cfg(not(feature = "share-encode"))]
        {
            Self { quality }
        }
    }

    pub(crate) fn encoder_available(&self) -> bool {
        #[cfg(feature = "share-encode")]
        {
            self.encoder.is_some()
        }
        #[cfg(not(feature = "share-encode"))]
        {
            false
        }
    }

    #[cfg_attr(not(any(feature = "share-encode", test)), allow(dead_code))]
    pub(crate) fn frame_interval(&self) -> Duration {
        self.quality.frame_interval()
    }

    #[allow(unused_mut)]
    pub(crate) fn enrich_capabilities(
        &self,
        mut capabilities: WorkerCapabilityState,
        webrtc_connected: bool,
    ) -> WorkerCapabilityState {
        #[cfg(feature = "share-encode")]
        if let Some(error) = self.encoder_error.as_deref() {
            capabilities.encode = false;
            capabilities.webrtc = false;
            capabilities.reason = format!("H.264 编码不可用: {error}");
        } else if capabilities.capture && self.encoder_available() {
            capabilities.encode = true;
            capabilities.webrtc = webrtc_connected;
            capabilities.reason = if webrtc_connected {
                "屏幕采集、H.264、WebRTC 已就绪".into()
            } else {
                "屏幕采集与 H.264 可用；等待宿主批准后建立 WebRTC".into()
            };
        }
        #[cfg(not(feature = "share-encode"))]
        let _ = webrtc_connected;
        capabilities
    }

    pub(crate) fn submit_frame(
        &mut self,
        frame: CapturedFrame,
        now: Instant,
    ) -> Result<PipelineOutput, String> {
        #[cfg(feature = "share-encode")]
        {
            let Some(encoder) = self.encoder.as_mut() else {
                return Ok(PipelineOutput::empty());
            };
            if self.last_encode_at.is_some_and(|last| {
                now.saturating_duration_since(last) < self.quality.frame_interval()
            }) {
                return Ok(PipelineOutput::empty());
            }
            self.last_encode_at = Some(now);
            if self.force_keyframe_next
                || self
                    .last_keyframe_at
                    .is_none_or(|last| now.saturating_duration_since(last) >= KEYFRAME_INTERVAL)
            {
                encoder.force_keyframe()?;
                self.last_keyframe_at = Some(now);
                self.force_keyframe_next = false;
            }
            let timestamp_ms = frame.timestamp.as_millis().min(u64::MAX as u128) as u64;
            let packet = encoder.encode_rgba(&frame.raw, frame.width, frame.height, timestamp_ms)?;
            let packet_ready = packet.is_some();
            let stats = encoder.stats();
            let report_due = self
                .last_stats_at
                .is_none_or(|last| now.saturating_duration_since(last) >= Duration::from_secs(1));
            if report_due {
                self.last_stats_at = Some(now);
            }
            Ok(PipelineOutput {
                packet,
                stats: report_due
                    .then_some(EncodeSummary {
                        frames: stats.frames,
                        bytes: stats.bytes,
                        keyframes: stats.keyframes,
                        width: stats.width,
                        height: stats.height,
                        last_encode_us: stats.last_encode_us,
                    })
                    .filter(|_| packet_ready || stats.frames > 0),
            })
        }
        #[cfg(not(feature = "share-encode"))]
        {
            let _ = (frame, now);
            Ok(PipelineOutput::empty())
        }
    }

    /// 传输层报告媒体队列满丢帧(深检 P2-43): 置补帧标记, 下一帧强制 IDR。
    #[cfg(feature = "share-encode")]
    pub(crate) fn mark_stream_gap(&mut self) {
        self.force_keyframe_next = true;
    }

    pub(crate) fn reset_session(&mut self, quality: MediaQuality) {
        self.quality = quality;
        #[cfg(feature = "share-encode")]
        {
            // 与 new() 同口径(深检 P2-46): 重建失败也记入 encoder_error, reason 不误导
            let mut encoder_error = None;
            self.encoder = match H264Pipeline::new(EncodeOptions::from_quality(quality)) {
                Ok(encoder) => Some(encoder),
                Err(error) => {
                    encoder_error = Some(error);
                    None
                }
            };
            self.last_encode_at = None;
            self.last_stats_at = None;
            self.last_keyframe_at = None;
            self.encoder_error = encoder_error;
            self.force_keyframe_next = false;
        }
    }

    pub(crate) fn set_quality(&mut self, quality: MediaQuality) -> bool {
        if self.quality == quality {
            return false;
        }
        self.reset_session(quality);
        true
    }

    pub(crate) fn mark_failed(&mut self, error: impl Into<String>) {
        #[cfg(feature = "share-encode")]
        {
            self.encoder = None;
            self.encoder_error = Some(error.into());
            self.last_encode_at = None;
            self.last_stats_at = None;
            self.last_keyframe_at = None;
        }
        #[cfg(not(feature = "share-encode"))]
        {
            let _ = error.into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_interval_tracks_session_quality() {
        let mut pipeline = MediaPipeline::new(MediaQuality::saver());
        assert_eq!(pipeline.frame_interval(), Duration::from_nanos(66_666_666));
        assert!(pipeline.set_quality(MediaQuality::hd()));
        assert_eq!(pipeline.frame_interval(), Duration::from_nanos(16_666_666));
        assert!(pipeline.set_quality(MediaQuality::saver()));
        assert_eq!(pipeline.frame_interval(), Duration::from_nanos(66_666_666));
    }
}
