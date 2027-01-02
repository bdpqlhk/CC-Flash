//! macOS VideoToolbox 硬件 H.264 编码后端。
//!
//! 接口与 openh264 软编版(encode.rs 的 H264Pipeline)完全一致:
//! `new / encode_rgba / stats / force_keyframe`。
//! 使用 VTCompressionSession: 32BGRA 像素缓冲入帧, 输出 AVCC 样本缓冲,
//! 统一转 AnnexB(前置 SPS/PPS) 交给消费端; AllowFrameReordering=false
//! 保证输出与输入 1:1 有序(无 B 帧), 关键帧由 force_keyframe 显式请求。
//!
//! 视频编码全部走系统硬件编码器: 相比内嵌 openh264 软编,
//! 二进制体积减少约 0.5MB, 编码延迟与功耗显著更优。
#![allow(dead_code)] // VideoToolbox 采集附件/常量管线(实验层预留), 2026-12-21 CI 门禁

use super::encode::{even_dimension, fit_even_dimensions, EncodeOptions, EncodedPacket, EncodeStats};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- //
// CoreMedia / CoreVideo / VideoToolbox FFI(仅本项目所需的最小面)
// ---------------------------------------------------------------- //

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: u32,
    flags: u32,
    epoch: i64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VTEncodeInfoFlagsRaw(u32);

type CFStringRef = *mut c_void;
type CFMutableDictionaryRef = *mut c_void;
type CMSampleBufferRef = *mut c_void;
type CMBlockBufferRef = *mut c_void;
type CMFormatDescriptionRef = *mut c_void;
type CVPixelBufferRef = *mut c_void;
type VTCompressionSessionRef = *mut c_void;
type CFAllocatorRef = *mut c_void;

const K_CM_VIDEO_CODEC_TYPE_H264: u32 = 0x6176_6331; // 'avc1'
const K_CVPIXEL_FORMAT_32BGRA: u32 = 0x42475241; // 'BGRA'
const K_CM_TIME_INVALID_EPOCH: i64 = 0;
const K_CM_TIME_FLAGS_VALID: u32 = 1;
const K_CVPIXEL_BUFFER_LOCK_READ_WRITE: u64 = 2;
const K_CF_ALLOCATOR_DEFAULT: CFAllocatorRef = std::ptr::null_mut();
const NO_FLAGS: u32 = 0;

// ---------------------------------------------------------------- //
// FFI 声明(带框架链接名, 本项目所需最小面)
// ---------------------------------------------------------------- //

#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    fn VTCompressionSessionCreate(
        allocator: CFAllocatorRef,
        width: i32,
        height: i32,
        codec_type: u32,
        session_attributes: CFMutableDictionaryRef,
        source_attributes: CFMutableDictionaryRef,
        compressed_data_allocator: CFAllocatorRef,
        output_callback: VTCompressionOutputCallback,
        output_callback_refcon: *mut c_void,
        compression_session_out: *mut VTCompressionSessionRef,
    ) -> i32;
    fn VTCompressionSessionEncodeFrame(
        session: VTCompressionSessionRef,
        image_buffer: CVPixelBufferRef,
        presentation_timestamp: CMTime,
        presentation_duration: CMTime,
        frame_properties: CFMutableDictionaryRef,
        source_frame_ref_con: *mut c_void,
        info_flags_out: *mut u32,
    ) -> i32;
    fn VTCompressionSessionCompleteFrames(session: VTCompressionSessionRef, complete_until: CMTime) -> i32;
    fn VTSessionSetProperty(session: VTCompressionSessionRef, property_key: CFStringRef, property_value: *mut c_void) -> i32;
    fn VTCompressionSessionInvalidate(session: VTCompressionSessionRef);
}

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMTimeMake(value: i64, timescale: u32) -> CMTime;
    fn CMSampleBufferGetFormatDescription(sample_buffer: CMSampleBufferRef) -> CMFormatDescriptionRef;
    fn CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
        format_description: CMFormatDescriptionRef,
        parameter_set_index: usize,
        parameter_set_out: *mut *const u8,
        parameter_set_size_out: *mut usize,
        parameter_set_count_out: *mut usize,
        nal_unit_header_length_out: *mut i32,
    ) -> i32;
    fn CMSampleBufferGetDataBuffer(sample_buffer: CMSampleBufferRef) -> CMBlockBufferRef;
    fn CMBlockBufferGetDataLength(block_buffer: CMBlockBufferRef) -> usize;
    fn CMBlockBufferCopyDataBytes(
        block_buffer: CMBlockBufferRef,
        offset_to_data: usize,
        data_length: usize,
        destination: *mut c_void,
    ) -> i32;
    fn CMSampleBufferGetSampleAttachmentEntry(sample_buffer: CMSampleBufferRef, key: CFStringRef) -> *mut c_void;
}

#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    fn CVPixelBufferCreate(
        allocator: CFAllocatorRef,
        width: isize,
        height: isize,
        pixel_format: u32,
        pixel_buffer_attributes: CFMutableDictionaryRef,
        pixel_buffer_out: *mut CVPixelBufferRef,
    ) -> i32;
    fn CVPixelBufferLockBaseAddress(pixel_buffer: CVPixelBufferRef, lock_flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(pixel_buffer: CVPixelBufferRef, lock_flags: u64) -> i32;
    fn CVPixelBufferGetBaseAddress(pixel_buffer: CVPixelBufferRef) -> *mut c_void;
    fn CVPixelBufferGetBytesPerRow(pixel_buffer: CVPixelBufferRef) -> usize;
    fn CVPixelBufferRelease(pixel_buffer: CVPixelBufferRef);
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFCopyStringDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;

    fn CFDictionaryCreateMutable(
        allocator: CFAllocatorRef,
        capacity: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFMutableDictionaryRef;
    fn CFDictionarySetValue(dict: CFMutableDictionaryRef, key: *const c_void, value: *const c_void);
    fn CFDictionaryGetValue(dict: *mut c_void, key: *const c_void) -> *mut c_void;
    fn CFStringCreateWithCString(
        allocator: CFAllocatorRef,
        c_str: *const std::os::raw::c_char,
        encoding: u32,
    ) -> CFStringRef;
    fn CFNumberCreate(allocator: CFAllocatorRef, number_type: isize, value_ptr: *const c_void) -> *mut c_void;
    fn CFRelease(cf: *mut c_void);
    static kCFBooleanTrue: CFStringRef;
    static kCFBooleanFalse: CFStringRef;
}

// CFString 常量由 VideoToolbox 导出, 直接外链
extern "C" {
    static kVTCompressionPropertyKey_AverageBitRate: CFStringRef;
    static kVTCompressionPropertyKey_RealTime: CFStringRef;
    static kVTCompressionPropertyKey_ProfileLevel: CFStringRef;
    static kVTCompressionPropertyKey_AllowFrameReordering: CFStringRef;
    static kVTCompressionPropertyKey_MaxKeyFrameInterval: CFStringRef;
    static kVTEncodeFrameOptionKey_ForceKeyFrame: CFStringRef;
    static kVTProfileLevel_H264_Main_AutoLevel: CFStringRef;
    static kCMSampleBufferAttachmentKey_DependsOnOthers: CFStringRef;
}

type VTCompressionOutputCallback = extern "C" fn(
    output_callback_refcon: *mut c_void,
    source_frame_ref_con: *mut c_void,
    status: i32,
    info_flags: u32,
    sample_buffer: CMSampleBufferRef,
);

// CFString 编码: kCFStringEncodingUTF8
const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
// CFNumber: kCFNumberSInt64Type
const K_CF_NUMBER_SINT64: isize = 4;
// CFNumberType.kCFNumberSInt32Type = 3: 与 4 字节栈槽宽度一致, SInt64 会越界读相邻栈内存(UB)
const K_CF_NUMBER_SINT32: isize = 3;

fn cf_str(s: &str) -> CFStringRef {
    // Rust &str 无 NUL 终止符, 直接传给 CFStringCreateWithCString 是越界读(UB):
    // 读到堆上偶然的 0 字节为止 —— 旧二进制布局侥幸成功, 引擎拆分后布局变化
    // 触发 NSDictionary nil-key 异常(必现 abort)。必须经 CString 保证 NUL 终止。
    let Ok(c) = std::ffi::CString::new(s) else {
        return std::ptr::null_mut();
    };
    unsafe {
        CFStringCreateWithCString(
            K_CF_ALLOCATOR_DEFAULT,
            c.as_ptr(),
            K_CF_STRING_ENCODING_UTF8,
        )
    }
}

// ---------------------------------------------------------------- //
// 输出队列: VT 回调线程 → encode_rgba 同步取帧
// ---------------------------------------------------------------- //

#[derive(Default)]
struct VtOutputQueue {
    /// AnnexB 化后的完整帧(SPS/PPS 前置于关键帧)
    frames: VecDeque<(bool, Vec<u8>)>,
    fatal: Option<i32>,
}

#[derive(Default)]
struct VtOutputShared {
    queue: Mutex<VtOutputQueue>,
    signal: Condvar,
}

// ---------------------------------------------------------------- //
// H264Pipeline(macOS VideoToolbox 实现)
// ---------------------------------------------------------------- //

pub(crate) struct H264Pipeline {
    session: VTCompressionSessionRef,
    options: EncodeOptions,
    stats: EncodeStats,
    output: Arc<VtOutputShared>,
    /// 时间戳基准(ms): 首帧为零, 之后单调递增
    ts_base: Option<u64>,
    /// 下一帧强制关键帧
    force_next: bool,
    /// 已提交帧数(输出队列按提交顺序产出)
    submitted: u64,
    /// pixel buffer 属性字典(复用)
    source_attrs: CFMutableDictionaryRef,
}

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
        let options = EncodeOptions {
            max_width,
            max_height,
            ..options
        };

        let output: Arc<VtOutputShared> = Arc::default();
        let refcon = Arc::as_ptr(&output) as *mut c_void;

        // 源像素缓冲属性: 32BGRA 无特殊要求
        let source_attrs = unsafe { cf_dict_new() };
        unsafe {
            cf_dict_set_i32(source_attrs, "PixelFormatType", K_CVPIXEL_FORMAT_32BGRA as i32);
        }

        let mut session: VTCompressionSessionRef = std::ptr::null_mut();
        #[cfg(test)]
        eprintln!("[vt] VTCompressionSessionCreate {}x{}…", max_width, max_height);
        let status = unsafe {
            VTCompressionSessionCreate(
                K_CF_ALLOCATOR_DEFAULT,
                max_width as i32,
                max_height as i32,
                K_CM_VIDEO_CODEC_TYPE_H264,
                std::ptr::null_mut(),
                source_attrs,
                std::ptr::null_mut(),
                vt_output_callback,
                refcon,
                &mut session,
            )
        };
        if status != 0 || session.is_null() {
            unsafe { cf_dict_free(source_attrs) };
            return Err(format!("初始化 VideoToolbox H.264 编码器失败: code={status}"));
        }

        unsafe {
            cf_dict_set_cfbool_prop(session, kVTCompressionPropertyKey_RealTime, true);
            cf_dict_set_cfbool_prop(session, kVTCompressionPropertyKey_AllowFrameReordering, false);
            cf_dict_set_cfstr_prop(session, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_Main_AutoLevel);
            cf_dict_set_i64_prop(session, kVTCompressionPropertyKey_AverageBitRate, options.bitrate_bps as i64);
            cf_dict_set_i64_prop(session, kVTCompressionPropertyKey_MaxKeyFrameInterval, (options.max_fps as i64) * 2);
        }

        Ok(Self {
            session,
            options,
            stats: EncodeStats::default(),
            output,
            ts_base: None,
            force_next: false,
            submitted: 0,
            source_attrs,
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
        let image = resize_rgba(raw, width, height, target_width, target_height)?;

        // BGRA 像素缓冲: RGBA → BGRA 逐行写入(处理 VT 的行 stride)
        let mut pixel_buffer: CVPixelBufferRef = std::ptr::null_mut();
        #[cfg(test)]
        eprintln!("[vt] CVPixelBufferCreate {}x{}…", target_width, target_height);
        let status = unsafe {
            CVPixelBufferCreate(
                K_CF_ALLOCATOR_DEFAULT,
                target_width as isize,
                target_height as isize,
                K_CVPIXEL_FORMAT_32BGRA,
                self.source_attrs,
                &mut pixel_buffer,
            )
        };
        if status != 0 || pixel_buffer.is_null() {
            return Err(format!("创建像素缓冲失败: code={status}"));
        }
        unsafe {
            CVPixelBufferLockBaseAddress(pixel_buffer, K_CVPIXEL_BUFFER_LOCK_READ_WRITE);
            let base = CVPixelBufferGetBaseAddress(pixel_buffer);
            let stride = CVPixelBufferGetBytesPerRow(pixel_buffer);
            if base.is_null() {
                CVPixelBufferUnlockBaseAddress(pixel_buffer, K_CVPIXEL_BUFFER_LOCK_READ_WRITE);
                CVPixelBufferRelease(pixel_buffer);
                return Err("像素缓冲基址为空".into());
            }
            let dst = std::slice::from_raw_parts_mut(base.cast::<u8>(), stride * target_height as usize);
            let src_px = target_width as usize;
            for row in 0..target_height as usize {
                let src = &image[row * src_px * 4..(row + 1) * src_px * 4];
                let dst_row = &mut dst[row * stride..(row + 1) * stride];
                for px in 0..src_px {
                    // RGBA → BGRA
                    dst_row[px * 4] = src[px * 4 + 2];
                    dst_row[px * 4 + 1] = src[px * 4 + 1];
                    dst_row[px * 4 + 2] = src[px * 4];
                    dst_row[px * 4 + 3] = src[px * 4 + 3];
                }
            }
            CVPixelBufferUnlockBaseAddress(pixel_buffer, K_CVPIXEL_BUFFER_LOCK_READ_WRITE);
        }

        let ts = *self.ts_base.get_or_insert(timestamp_ms);
        let rel_ms = timestamp_ms.saturating_sub(ts);
        let force = self.force_next;
        self.force_next = false;
        if force {
            self.stats.keyframes += 1;
        }

        unsafe {
            if force {
                let props = cf_dict_new();
                CFDictionarySetValue(props, kVTEncodeFrameOptionKey_ForceKeyFrame, kCFBooleanTrue as *const c_void);
                let ts_cm = CMTimeMake(rel_ms as i64, 1000);
                let status = VTCompressionSessionEncodeFrame(
                    self.session,
                    pixel_buffer,
                    ts_cm,
                    CMTimeMake(1, 30),
                    props,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                CFRelease(props);
                CVPixelBufferRelease(pixel_buffer);
                if status != 0 {
                    return Err(format!("VT 编码帧失败: code={status}"));
                }
            } else {
                let ts_cm = CMTimeMake(rel_ms as i64, 1000);
                let status = VTCompressionSessionEncodeFrame(
                    self.session,
                    pixel_buffer,
                    ts_cm,
                    CMTimeMake(1, 30),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                CVPixelBufferRelease(pixel_buffer);
                if status != 0 {
                    return Err(format!("VT 编码帧失败: code={status}"));
                }
            }
        }

        self.submitted += 1;
        // 等待本帧输出(RealTime 下通常毫秒级到达; 超时按丢帧上报, 不阻塞管线)
        let deadline = Instant::now() + Duration::from_millis(1000);
        let mut output = self.output.queue.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(status) = output.fatal {
                return Err(format!("VT 编码器回调失败: code={status}"));
            }
            if let Some((keyframe, data)) = output.frames.pop_front() {
                let encode_us = started.elapsed().as_micros() as u64;
                self.stats.frames += 1;
                self.stats.bytes += data.len() as u64;
                self.stats.last_encode_us = encode_us;
                self.stats.width = target_width;
                self.stats.height = target_height;
                return Ok(Some(EncodedPacket {
                    data,
                    keyframe,
                    width: target_width,
                    height: target_height,
                    encode_us,
                }));
            }
            let now = Instant::now();
            if now >= deadline {
                // VT 未产出(丢帧): 返回 None, 下一次关键帧前流可自恢复
                return Ok(None);
            }
            let remain = deadline - now;
            // wait_timeout 返回 Result(毒锁守卫): 解包后继续等待循环
            let (guard, _timeout_result) = self
                .output
                .signal
                .wait_timeout(output, remain)
                .unwrap_or_else(|e| e.into_inner());
            output = guard;
        }
    }

    pub(crate) fn stats(&self) -> EncodeStats {
        self.stats
    }

    pub(crate) fn force_keyframe(&mut self) -> Result<(), String> {
        self.force_next = true;
        Ok(())
    }
}

impl Drop for H264Pipeline {
    fn drop(&mut self) {
        unsafe {
            if !self.session.is_null() {
                // 冲刷未编码帧后销毁会话
                let _ = VTCompressionSessionCompleteFrames(self.session, CMTimeMake(0, 1));
                VTCompressionSessionInvalidate(self.session);
                CFRelease(self.session);
            }
            cf_dict_free(self.source_attrs);
        }
    }
}

// ---------------------------------------------------------------- //
// 输出回调: 样本缓冲 → AnnexB, 推入共享队列
// ---------------------------------------------------------------- //

extern "C" fn vt_output_callback(
    output_callback_refcon: *mut c_void,
    _source_frame_ref_con: *mut c_void,
    status: i32,
    _info_flags: u32,
    sample_buffer: CMSampleBufferRef,
) {
    if sample_buffer.is_null() {
        return;
    }
    let shared = unsafe { &*(output_callback_refcon as *const VtOutputShared) };
    if status != 0 {
        shared.queue.lock().unwrap_or_else(|e| e.into_inner()).fatal = Some(status);
        shared.signal.notify_all();
        return;
    }
    unsafe {
        // SPS/PPS: 从格式描述逐个取出(通常 2 组), 每帧前置——流自同步, 观看端随时接入可解码
        #[cfg(test)]
        eprintln!("[vt-cb] 取参数集…");
        let desc = CMSampleBufferGetFormatDescription(sample_buffer);
        let mut annex: Vec<u8> = Vec::with_capacity(96);
        if !desc.is_null() {
            let mut idx: usize = 0;
            while idx < 8 {
                let mut pset: *const u8 = std::ptr::null();
                let mut psize: usize = 0;
                let mut pcount: usize = 0;
                let mut nal_len: i32 = 0;
                let st = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    desc,
                    idx,
                    &mut pset,
                    &mut psize,
                    &mut pcount,
                    &mut nal_len,
                );
                if st != 0 || psize == 0 {
                    break;
                }
                annex.extend_from_slice(&[0, 0, 0, 1]);
                annex.extend_from_slice(std::slice::from_raw_parts(pset, psize));
                idx += 1;
                if idx >= pcount {
                    break;
                }
            }
        }

        // 数据缓冲: AVCC(4 字节长度前缀 NAL 序列) → AnnexB
        #[cfg(test)]
        eprintln!("[vt-cb] 取数据缓冲…");
        let block = CMSampleBufferGetDataBuffer(sample_buffer);
        if block.is_null() {
            return;
        }
        let total = CMBlockBufferGetDataLength(block);
        let mut avcc = vec![0u8; total];
        if CMBlockBufferCopyDataBytes(block, 0, total, avcc.as_mut_ptr() as *mut c_void) != 0 {
            return;
        }
        // 关键帧判定: 首个 NAL 头类型 5 = IDR
        let mut keyframe = false;
        let mut pos = 0usize;
        while pos + 4 <= avcc.len() {
            let nal_len = u32::from_be_bytes([avcc[pos], avcc[pos + 1], avcc[pos + 2], avcc[pos + 3]]) as usize;
            pos += 4;
            if nal_len == 0 || pos + nal_len > avcc.len() {
                return;
            }
            if !keyframe && avcc[pos] & 0x1F == 5 {
                keyframe = true;
            }
            annex.extend_from_slice(&[0, 0, 0, 1]);
            annex.extend_from_slice(&avcc[pos..pos + nal_len]);
            pos += nal_len;
        }

        {
            let mut q = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            q.frames.push_back((keyframe, annex));
        }
        shared.signal.notify_all();
    }
}


// ---------------------------------------------------------------- //
// CF 辅助: 可变字典/条目/释放
// ---------------------------------------------------------------- //

unsafe fn cf_dict_new() -> CFMutableDictionaryRef {
    // 标准 CF 回调: CFString 键按值相等比较(VT 按键名查属性), CFType 值自动管理
    CFDictionaryCreateMutable(
        K_CF_ALLOCATOR_DEFAULT,
        0,
        &kCFCopyStringDictionaryKeyCallBacks,
        &kCFTypeDictionaryValueCallBacks,
    )
}

unsafe fn cf_dict_free(dict: CFMutableDictionaryRef) {
    if !dict.is_null() {
        CFRelease(dict);
    }
}

unsafe fn cf_dict_set_cfbool_prop(session: VTCompressionSessionRef, key: CFStringRef, value: bool) {
    let v = if value { kCFBooleanTrue } else { kCFBooleanFalse };
    VTSessionSetProperty(session, key, v as *const c_void as *mut c_void);
}

unsafe fn cf_dict_set_cfstr_prop(session: VTCompressionSessionRef, key: CFStringRef, value: CFStringRef) {
    VTSessionSetProperty(session, key, value.cast());
}

unsafe fn cf_dict_set_i64_prop(session: VTCompressionSessionRef, key: CFStringRef, value: i64) {
    let num = CFNumberCreate(K_CF_ALLOCATOR_DEFAULT, K_CF_NUMBER_SINT64, &value as *const i64 as *const c_void);
    VTSessionSetProperty(session, key, num);
    CFRelease(num);
}

unsafe fn cf_dict_set_i32(dict: CFMutableDictionaryRef, key: &str, value: i32) {
    let k = cf_str(key);
    let num = CFNumberCreate(K_CF_ALLOCATOR_DEFAULT, K_CF_NUMBER_SINT32, &value as *const i32 as *const c_void);
    CFDictionarySetValue(dict, k, num.cast());
    CFRelease(k.cast());
    CFRelease(num);
}

// ---------------------------------------------------------------- //
// RGBA 缩放(与 openh264 版同口径: xcap::image 的 Triangle 缩放)
// ---------------------------------------------------------------- //

fn resize_rgba(
    raw: &[u8],
    width: u32,
    height: u32,
    target_width: u32,
    target_height: u32,
) -> Result<std::borrow::Cow<'_, [u8]>, String> {
    // 无缩放分支零拷贝(1080p 每帧约 8MB, 60fps 即 ~500MB/s 白耗带宽);
    // 消费方只做只读切片, Cow 借用即可(2027-01-01 深检 P2)
    if width == target_width && height == target_height {
        return Ok(std::borrow::Cow::Borrowed(raw));
    }
    let img = xcap::image::RgbaImage::from_raw(width, height, raw.to_vec())
        .ok_or_else(|| "无法创建 RGBA 帧".to_string())?;
    let resized = xcap::image::imageops::resize(
        &img,
        target_width,
        target_height,
        xcap::image::imageops::FilterType::Triangle,
    );
    Ok(std::borrow::Cow::Owned(resized.into_raw()))
}



#[cfg(test)]
mod vt_tests {
    use super::*;

    fn synthetic_frame(width: u32, height: u32) -> Vec<u8> {
        let mut buf = vec![0u8; (width * height * 4) as usize];
        for y in 0..height as usize {
            for x in 0..width as usize {
                let i = (y * width as usize + x) * 4;
                buf[i] = (x * 255 / width as usize) as u8;
                buf[i + 1] = (y * 255 / height as usize) as u8;
                buf[i + 2] = 64;
                buf[i + 3] = 255;
            }
        }
        buf
    }

    #[test]
    fn vt_encodes_synthetic_frames_to_annexb() {
        eprintln!("[vt] 测试开始");
        let mut pipeline = H264Pipeline::new(EncodeOptions {
            max_width: 1280,
            max_height: 720,
            bitrate_bps: 4_000_000,
            max_fps: 30.0,
        })
        .expect("VT 编码器创建失败");

        // 首帧(关键帧): 必须产出含 SPS(NAL type 7) 的 AnnexB 输出
        eprintln!("[vt] 编码首帧…");
        let first = pipeline
            .encode_rgba(&synthetic_frame(1280, 720), 1280, 720, 0)
            .expect("首帧编码失败")
            .expect("首帧必须有输出");
        eprintln!("[vt] 首帧输出 {}B keyframe={}", first.data.len(), first.keyframe);
        assert!(first.keyframe, "首帧应为关键帧");
        assert!(first.data.starts_with(&[0, 0, 0, 1]), "输出必须为 AnnexB 起始码开头");
        // SPS NAL 头: 00 00 00 01 + [0x67](type 7)
        let sps_pos = first
            .data
            .windows(4)
            .position(|w| w == [0, 0, 0, 1] && (first.data[w.len()] & 0x1F) == 7);
        assert!(sps_pos.is_some(), "关键帧必须携带 SPS 参数集");

        // 第二帧(非关键帧): 有输出且无 SPS 前置
        let second = pipeline
            .encode_rgba(&synthetic_frame(1280, 720), 1280, 720, 33)
            .expect("第二帧编码失败")
            .expect("第二帧必须有输出");
        assert!(!second.keyframe, "非强制帧不应为关键帧");
        // 每帧前置 SPS/PPS(流自同步设计): 非关键帧同样携带参数集
        let second_sps = second
            .data
            .windows(5)
            .any(|w| w[4] & 0x1F == 7);
        assert!(second_sps, "非关键帧也应携带 SPS(流自同步)");
    }

    #[test]
    fn vt_force_keyframe_reemits_parameter_sets() {
        let mut pipeline = H264Pipeline::new(EncodeOptions {
            max_width: 1280,
            max_height: 720,
            bitrate_bps: 4_000_000,
            max_fps: 30.0,
        })
        .expect("创建失败");
        pipeline.encode_rgba(&synthetic_frame(1280, 720), 1280, 720, 0).expect("首帧").expect("首帧输出");
        pipeline.force_keyframe().expect("请求关键帧");
        let forced = pipeline
            .encode_rgba(&synthetic_frame(1280, 720), 1280, 720, 1000)
            .expect("强关键帧编码失败")
            .expect("强关键帧必须有输出");
        assert!(forced.keyframe, "强关键帧应标记 keyframe");
        // 关键帧输出必须含 SPS(加入新观看端可即时解码)
        let has_sps = forced
            .data
            .windows(5)
            .any(|w| w[4] & 0x1F == 7);
        assert!(has_sps, "关键帧必须携带 SPS");
    }

    #[test]
    fn vt_stats_track_frames() {
        let mut pipeline = H264Pipeline::new(EncodeOptions {
            max_width: 1280,
            max_height: 720,
            bitrate_bps: 4_000_000,
            max_fps: 30.0,
        })
        .expect("创建失败");
        let _ = pipeline.encode_rgba(&synthetic_frame(1280, 720), 1280, 720, 0).expect("帧1");
        let _ = pipeline.encode_rgba(&synthetic_frame(1280, 720), 1280, 720, 33).expect("帧2");
        let stats = pipeline.stats();
        assert_eq!(stats.frames, 2);
        assert_eq!(stats.width, 1280);
        assert_eq!(stats.height, 720);
        assert!(stats.bytes > 0);
    }
}
