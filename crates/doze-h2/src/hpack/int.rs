//! HPACK's integers (RFC 7541, 5.1): a prefix of N bits, then 7 bits a byte.

use super::{Input, Malformed};

/// Reads an integer whose first byte, with an N-bit prefix, is the next byte of `input`.
pub(super) fn decode(input: &mut Input<'_>, prefix_bits: u8) -> Result<u32, Malformed> {
    let mask = (1u32 << prefix_bits) - 1;
    let first = u32::from(input.byte()?) & mask;
    if first < mask {
        return Ok(first);
    }
    let mut value = u64::from(first);
    let mut shift = 0u32;
    loop {
        let byte = input.byte()?;
        value += u64::from(byte & 0x7f) << shift;
        if value > u64::from(u32::MAX) {
            return Err(Malformed("an integer over 32 bits"));
        }
        if byte & 0x80 == 0 {
            return u32::try_from(value).map_err(|_| Malformed("an integer over 32 bits"));
        }
        shift += 7;
        if shift > 28 {
            return Err(Malformed("an integer of too many bytes"));
        }
    }
}

/// Writes `value` with an N-bit prefix; `flags` are the bits of the first byte above the prefix.
pub(super) fn encode(out: &mut Vec<u8>, prefix_bits: u8, flags: u8, value: usize) {
    let mask = (1usize << prefix_bits) - 1;
    if value < mask {
        out.push(flags | u8::try_from(value).unwrap_or(0));
        return;
    }
    out.push(flags | u8::try_from(mask).unwrap_or(u8::MAX));
    let mut rest = value - mask;
    while rest >= 0x80 {
        out.push(0x80 | u8::try_from(rest & 0x7f).unwrap_or(0));
        rest >>= 7;
    }
    out.push(u8::try_from(rest).unwrap_or(0));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(bytes: &[u8], prefix: u8) -> Result<u32, Malformed> {
        decode(&mut Input(bytes), prefix)
    }

    /// RFC 7541, C.1: 10 and 1337 with a 5-bit prefix, 42 with 8 bits.
    #[test]
    fn the_rfcs_examples() {
        assert_eq!(read(&[0b0000_1010], 5), Ok(10));
        assert_eq!(read(&[0b0001_1111, 0b1001_1010, 0b0000_1010], 5), Ok(1337));
        assert_eq!(read(&[42], 8), Ok(42));
        for (value, prefix, bytes) in [
            (10, 5, vec![10u8]),
            (1337, 5, vec![31, 154, 10]),
            (42, 8, vec![42]),
        ] {
            let mut out = Vec::new();
            encode(&mut out, prefix, 0, value);
            assert_eq!(out, bytes);
        }
    }

    #[test]
    fn every_size_goes_round() {
        for prefix in 1..=8u8 {
            for value in [
                0usize,
                1,
                30,
                31,
                127,
                128,
                255,
                256,
                16_383,
                1 << 20,
                u32::MAX as usize,
            ] {
                let mut out = Vec::new();
                encode(&mut out, prefix, 0, value);
                assert_eq!(
                    read(&out, prefix),
                    Ok(value as u32),
                    "{value} with {prefix} bits"
                );
            }
        }
    }

    #[test]
    fn too_large_or_cut_short_is_refused() {
        assert!(read(&[0xff, 0xff, 0xff, 0xff, 0xff, 0x7f], 8).is_err());
        assert!(read(&[0xff, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01], 8).is_err());
        assert!(read(&[0x1f, 0x80], 5).is_err());
        assert!(read(&[], 5).is_err());
    }
}
