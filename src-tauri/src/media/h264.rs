/// Three-byte Annex-B start codes are common on Android and Harmony. A four-byte
/// start code still contains the three-byte pattern at its second zero byte.
pub(crate) fn contains_idr(data: &[u8]) -> bool {
    data.windows(4)
        .any(|window| window[..3] == [0, 0, 1] && window[3] & 0x1f == 5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_three_and_four_byte_start_codes() {
        assert!(contains_idr(&[0, 0, 1, 0x65, 0x88]));
        assert!(contains_idr(&[0, 0, 0, 1, 0x65, 0x88]));
        assert!(!contains_idr(&[0, 0, 1, 0x41, 0x88]));
    }
}
