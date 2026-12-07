//! RFC 7541, Appendix C: every example decodes to the header list the RFC gives and leaves the dynamic table
//! at the size it gives. C.3 to C.6 are each three blocks on one connection.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::rfc7541_examples::EXAMPLES;
use doze_h2::Field;
use doze_h2::hpack::{Decoder, Encoder};

fn unhex(hex: &str) -> Vec<u8> {
    (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn fields(example: &common::rfc7541_examples::Example) -> Vec<Field> {
    example
        .fields
        .iter()
        .map(|(n, v)| Field::new(*n, *v))
        .collect()
}

#[test]
fn every_example_of_appendix_c_decodes() {
    assert_eq!(EXAMPLES.len(), 16);
    let mut decoder = Decoder::new(4096);
    for example in EXAMPLES {
        let group = &example.name[..2];
        if example.name.ends_with("_1") || group == "c2" {
            // C.5 and C.6 run with a table of 256 bytes, which is what makes them evict.
            decoder = Decoder::new(if matches!(group, "c5" | "c6") {
                256
            } else {
                4096
            });
        }
        let decoded = decoder.decode(&unhex(example.hex), 1 << 16).unwrap();
        assert_eq!(decoded, fields(example), "{}", example.name);
        assert_eq!(
            decoder.table_size(),
            example.table_size,
            "{}: table size",
            example.name
        );
    }
}

/// What our encoder writes for each example's list, a fresh decoder reads back, and it never grows a table.
#[test]
fn our_encoding_of_each_list_decodes() {
    for example in EXAMPLES {
        let mut block = Vec::new();
        Encoder::new().encode(&fields(example), &mut block);
        let mut decoder = Decoder::new(4096);
        assert_eq!(
            decoder.decode(&block, 1 << 16).unwrap(),
            fields(example),
            "{}",
            example.name
        );
        assert_eq!(decoder.table_size(), 0);
    }
}

#[test]
fn what_is_not_hpack_is_refused() {
    let refused = |block: &[u8]| Decoder::new(4096).decode(block, 1 << 16).is_err();
    assert!(refused(&[0x80]), "index 0");
    assert!(refused(&[0xbe]), "index 62 of an empty dynamic table");
    assert!(
        refused(&[0x82, 0x3f, 0xe1, 0x1f]),
        "a size update after a field"
    );
    assert!(
        refused(&[0x3f, 0xe2, 0x1f]),
        "a size update to 4097, over the setting"
    );
    assert!(refused(&[0x00, 0x05, b'a']), "a name longer than the block");
    assert!(refused(&[0x40]), "a literal with nothing after it");
    assert!(
        refused(&[0x00, 0x81, 0xff, 0x00]),
        "a Huffman name that is a whole byte of padding"
    );
    // A size update within the setting, then a field, is taken.
    assert!(!refused(&[0x3f, 0xe1, 0x1f, 0x82]));
    assert!(!refused(&[0x20, 0x82]));
}

#[test]
fn a_list_over_the_limit_is_refused() {
    let mut block = Vec::new();
    Encoder::new().encode(&[Field::new("a", "b"), Field::new("c", "d")], &mut block);
    assert!(Decoder::new(4096).decode(&block, 68).is_ok());
    assert!(Decoder::new(4096).decode(&block, 67).is_err());
}

/// An entry larger than the table empties it and is not kept (RFC 7541, 4.4).
#[test]
fn an_entry_larger_than_the_table_empties_it() {
    let mut decoder = Decoder::new(64);
    // "custom-key: custom-header" costs 55.
    decoder.decode(&unhex(EXAMPLES[0].hex), 1 << 16).unwrap();
    assert_eq!(decoder.table_size(), 55);
    let mut big = vec![0x40, 0x01, b'k', 0x40];
    big.extend_from_slice(&[b'v'; 64]);
    decoder.decode(&big, 1 << 16).unwrap();
    assert_eq!(decoder.table_size(), 0);
}

/// The peer lowers our table: the next block we write begins by saying our table is empty.
#[test]
fn a_changed_table_setting_is_answered_at_the_next_block() {
    let mut encoder = Encoder::new();
    encoder.peer_table_size(0);
    let (mut first, mut second) = (Vec::new(), Vec::new());
    encoder.encode(&[Field::new(":method", "GET")], &mut first);
    encoder.encode(&[Field::new(":method", "GET")], &mut second);
    assert_eq!(first, [0x20, 0x82]);
    assert_eq!(second, [0x82]);
    assert!(Decoder::new(0).decode(&first, 1 << 16).is_ok());
}
