//! HPACK's Huffman code (RFC 7541, 5.2 and Appendix B), decoded. Nothing here encodes with it.

use std::sync::OnceLock;

use super::Malformed;
use super::huffman_table::CODES;

/// A leaf holds a symbol; an inner node holds its two children. 0 is "no node".
const LEAF: u16 = 0x8000;
const EOS: u16 = 256;

/// The code as a binary tree: `[child on a 0 bit, child on a 1 bit]`, the root first. Built at the first use.
fn tree() -> &'static [[u16; 2]] {
    static TREE: OnceLock<Vec<[u16; 2]>> = OnceLock::new();
    TREE.get_or_init(build)
}

fn build() -> Vec<[u16; 2]> {
    let mut nodes: Vec<[u16; 2]> = vec![[0, 0]];
    for (symbol, &(code, bits)) in (0u16..).zip(CODES.iter()) {
        let mut at = 0usize;
        for bit in (0..bits).rev() {
            let one = usize::from(code >> bit & 1 == 1);
            let next = u16::try_from(nodes.len()).unwrap_or(0);
            let Some(slot) = nodes.get_mut(at).and_then(|pair| pair.get_mut(one)) else {
                return nodes;
            };
            if bit == 0 {
                *slot = LEAF | symbol;
            } else if *slot == 0 {
                *slot = next;
                at = usize::from(next);
                nodes.push([0, 0]);
            } else {
                at = usize::from(*slot);
            }
        }
    }
    nodes
}

/// Decodes a Huffman-coded string.
///
/// # Errors
/// A code that is no symbol, the end-of-string symbol inside the string, or padding that is not the first
/// bits of that symbol (more than 7 bits, or a 0 among them).
pub(super) fn decode(input: &[u8]) -> Result<Vec<u8>, Malformed> {
    let tree = tree();
    let mut out = Vec::with_capacity(input.len() * 2);
    let mut at = 0usize;
    let mut pending = 0u8;
    let mut all_ones = true;
    for byte in input {
        for bit in (0..8).rev() {
            let one = byte >> bit & 1 == 1;
            let next = tree
                .get(at)
                .map_or(0, |&[zero, other]| if one { other } else { zero });
            pending += 1;
            all_ones &= one;
            if next == 0 {
                return Err(Malformed("a Huffman code that is no symbol"));
            }
            if next & LEAF == 0 {
                at = usize::from(next);
                continue;
            }
            let symbol = next & !LEAF;
            if symbol == EOS {
                return Err(Malformed("the end-of-string symbol inside a string"));
            }
            out.push(u8::try_from(symbol).unwrap_or(0));
            at = 0;
            pending = 0;
            all_ones = true;
        }
    }
    if pending > 7 || !all_ones {
        return Err(Malformed(
            "Huffman padding that is not the end-of-string prefix",
        ));
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) fn encode(input: &[u8]) -> Vec<u8> {
    let (mut out, mut acc, mut n) = (Vec::new(), 0u64, 0u32);
    for &b in input {
        let (code, bits) = CODES[usize::from(b)];
        acc = acc << bits | u64::from(code);
        n += u32::from(bits);
        while n >= 8 {
            out.push((acc >> (n - 8)) as u8);
            n -= 8;
        }
    }
    if n > 0 {
        out.push(((acc << (8 - n)) as u8) | (0xff >> n));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A complete prefix code: the lengths fill the code space exactly (Kraft's sum is 1), no code is the
    /// start of another, and every symbol has a leaf.
    #[test]
    fn the_table_is_a_complete_prefix_code() {
        let sum: u64 = CODES
            .iter()
            .map(|&(_, bits)| 1u64 << (32 - u32::from(bits)))
            .sum();
        assert_eq!(sum, 1 << 32);
        let tree = tree();
        let leaves = tree.iter().flatten().filter(|n| **n & LEAF != 0).count();
        assert_eq!(leaves, 257);
        assert!(tree.iter().all(|pair| pair.iter().all(|n| *n != 0)));
        assert_eq!(CODES[256], (0x3fff_ffff, 30));
    }

    #[test]
    fn every_byte_goes_round() {
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(decode(&encode(&all)).unwrap(), all);
        for b in 0..=255u8 {
            assert_eq!(decode(&encode(&[b])).unwrap(), [b]);
        }
        assert_eq!(decode(&[]).unwrap(), b"");
    }

    /// RFC 7541, C.4.1: "www.example.com".
    #[test]
    fn the_rfcs_string() {
        let coded = [
            0xf1, 0xe3, 0xc2, 0xe5, 0xf2, 0x3a, 0x6b, 0xa0, 0xab, 0x90, 0xf4, 0xff,
        ];
        assert_eq!(decode(&coded).unwrap(), b"www.example.com");
        assert_eq!(encode(b"www.example.com"), coded);
    }

    #[test]
    fn bad_padding_and_eos_are_refused() {
        // 'a' is 00011 (5 bits): padded with zeros, and with a whole byte of ones after valid padding.
        assert!(decode(&[0b0001_1000]).is_err());
        assert!(decode(&[0b0001_1111, 0xff]).is_err());
        // The end-of-string symbol, whole.
        assert!(decode(&[0xff, 0xff, 0xff, 0xff]).is_err());
        assert_eq!(decode(&[0b0001_1111]).unwrap(), b"a");
    }
}
