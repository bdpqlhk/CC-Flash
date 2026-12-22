//! 引擎侧手机投屏视频能力: WebRTC H.264 推流(本机 viewer + remote viewer 扇出)。

pub mod webrtc_video;

/// CSPRNG 随机填充(与主 crate server/paths.rs::fill_random 同实现): SSRC 等非安全
/// 敏感随机数用。CSPRNG 不可用时走 splitmix64 扩散兜底, 不让 panic=abort 杀进程。
pub(crate) fn fill_random(bytes: &mut [u8]) {
    if getrandom::getrandom(bytes).is_ok() {
        return;
    }
    static FALLBACK_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut x = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
        ^ (std::process::id() as u64)
        ^ FALLBACK_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    for chunk in bytes.chunks_mut(8) {
        x = x.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = x;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^= z >> 31;
        for (i, b) in chunk.iter_mut().enumerate() {
            *b = (z >> (i * 8)) as u8;
        }
    }
}
