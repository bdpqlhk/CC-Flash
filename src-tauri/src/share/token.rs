use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use sha2::{Digest, Sha256};

pub(crate) fn random_token(bytes: usize) -> String {
    let mut data = vec![0u8; bytes];
    crate::server::fill_random(&mut data);
    URL_SAFE_NO_PAD.encode(data)
}

pub(crate) fn digest_text(parts: &[&str]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
    }
    hasher.finalize().into()
}

pub(crate) fn constant_time_eq(left: &[u8; 32], right: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

pub(crate) fn session_id() -> String {
    format!("sh_{}", random_token(18))
}

pub(crate) fn request_id() -> String {
    format!("rq_{}", random_token(12))
}

pub(crate) fn viewer_id() -> String {
    format!("vw_{}", random_token(12))
}

