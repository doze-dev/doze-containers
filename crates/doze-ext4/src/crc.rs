//! CRC32C (Castagnoli), the checksum of every ext4 structure under `metadata_csum`.
//!
//! ext4 uses the raw register: no inversion going in beyond the seed the caller gives, none coming out. The usual
//! CRC32C of a message is `!raw(!0, message)`.

const POLY: u32 = 0x82F6_3B78;

/// The table of the reflected polynomial, made at compile time (where `i` is below 256 by the loop, and an index out
/// of range would fail the build, not a format).
#[allow(clippy::indexing_slicing)]
static TABLE: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 { (c >> 1) ^ POLY } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};

/// Continues a checksum over `data`, as the kernel's `crc32c(seed, data, len)`.
pub(crate) fn raw(seed: u32, data: &[u8]) -> u32 {
    data.iter().fold(seed, |crc, byte| {
        let slot = usize::from((crc as u8) ^ byte);
        (crc >> 8) ^ TABLE.get(slot).copied().unwrap_or(0)
    })
}

#[cfg(test)]
mod tests {
    use super::raw;

    #[test]
    fn the_well_known_vector() {
        assert_eq!(!raw(!0, b"123456789"), 0xE306_9283);
    }

    #[test]
    fn continuing_is_the_same_as_one_pass() {
        let whole = raw(!0, b"hello, world");
        assert_eq!(raw(raw(!0, b"hello,"), b" world"), whole);
        assert_eq!(raw(7, b""), 7);
    }

    #[test]
    fn thirty_two_zero_bytes() {
        // RFC 3720, B.4.
        assert_eq!(!raw(!0, &[0u8; 32]), 0x8A91_36AA);
        assert_eq!(!raw(!0, &[0xffu8; 32]), 0x62A8_AB43);
    }
}
