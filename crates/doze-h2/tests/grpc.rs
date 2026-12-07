//! gRPC messages cut out of DATA in any cut, and protocol buffers read field by field and written back.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use doze_h2::grpc::proto::{self, Field, Value};
use doze_h2::grpc::{Message, Messages, TooLarge, frame};
use proptest::prelude::*;

fn message(bytes: &[u8]) -> Message {
    Message {
        compressed: false,
        bytes: bytes.to_vec(),
    }
}

#[test]
fn a_message_comes_out_once_whole_and_not_before() {
    let wire = [
        frame(&message(b"hello")),
        frame(&message(b"")),
        frame(&message(b"x")),
    ]
    .concat();
    let mut messages = Messages::new(1 << 10);
    let mut out = Vec::new();
    messages.push(&wire[..7], &mut out).unwrap();
    assert!(out.is_empty() && messages.partial());
    messages.push(&wire[7..], &mut out).unwrap();
    assert_eq!(out, [message(b"hello"), message(b""), message(b"x")]);
    assert!(!messages.partial());
}

#[test]
fn a_message_longer_than_allowed_is_refused_from_its_prefix() {
    let mut messages = Messages::new(4);
    let mut out = Vec::new();
    assert_eq!(messages.push(&[0, 0, 0, 0, 5], &mut out), Err(TooLarge(5)));
    let compressed = frame(&Message {
        compressed: true,
        bytes: b"zz".to_vec(),
    });
    assert_eq!(compressed[0], 1);
    Messages::new(4).push(&compressed, &mut out).unwrap();
    assert!(out[0].compressed);
}

#[test]
fn fields_are_read_in_order_and_written_back_byte_for_byte() {
    // field 1 varint 150 (the protobuf guide's example), field 2 "testing", field 3 fixed32, field 4 fixed64
    let mut wire = vec![0x08, 0x96, 0x01, 0x12, 0x07];
    wire.extend_from_slice(b"testing");
    wire.extend_from_slice(&[0x1d, 1, 2, 3, 4, 0x21, 1, 2, 3, 4, 5, 6, 7, 8]);
    let fields = proto::fields(&wire).unwrap();
    assert_eq!(
        fields,
        [
            Field {
                number: 1,
                value: Value::Varint(150)
            },
            Field {
                number: 2,
                value: Value::Bytes(b"testing")
            },
            Field {
                number: 3,
                value: Value::Fixed32([1, 2, 3, 4])
            },
            Field {
                number: 4,
                value: Value::Fixed64([1, 2, 3, 4, 5, 6, 7, 8])
            },
        ]
    );
    let mut back = Vec::new();
    fields.iter().for_each(|f| proto::put(&mut back, f));
    assert_eq!(back, wire);
}

#[test]
fn what_is_not_a_message_is_refused() {
    for bad in [
        &[0x08][..],         // a varint that does not end
        &[0x12, 0x05, b'a'], // a field longer than its message
        &[0x0b],             // a group
        &[0x00, 0x00],       // field number 0
        &[0x0d, 1, 2],       // a cut fixed32
        &[
            0x08, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f,
        ], // over 64 bits
    ] {
        assert!(proto::fields(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_string_map_is_read_and_written_as_entries() {
    let mut wire = Vec::new();
    proto::put_map_entry(&mut wire, 7, b"name", b"web:latest");
    proto::put_map_entry(&mut wire, 7, b"push", b"true");
    proto::put_bytes(&mut wire, 1, b"ref");
    let fields = proto::fields(&wire).unwrap();
    assert_eq!(
        proto::string_map(&fields, 7),
        [(&b"name"[..], &b"web:latest"[..]), (b"push", b"true")]
    );
    assert_eq!(proto::first_bytes(&fields, 1), Some(&b"ref"[..]));
}

proptest! {
    #[test]
    fn any_cut_gives_the_same_messages(
        bodies in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..64), 0..6),
        cuts in proptest::collection::vec(1usize..17, 1..40),
    ) {
        let wire: Vec<u8> = bodies.iter().flat_map(|b| frame(&message(b))).collect();
        let (mut messages, mut out, mut at) = (Messages::new(1 << 10), Vec::new(), 0);
        for cut in cuts.iter().cycle() {
            if at >= wire.len() { break; }
            let end = (at + cut).min(wire.len());
            messages.push(&wire[at..end], &mut out).unwrap();
            at = end;
        }
        let expected: Vec<Message> = bodies.iter().map(|b| message(b)).collect();
        prop_assert_eq!(out, expected);
    }

    #[test]
    fn any_bytes_read_as_fields_write_back_as_they_were(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
        if let Ok(fields) = proto::fields(&bytes) {
            let mut back = Vec::new();
            fields.iter().for_each(|f| proto::put(&mut back, f));
            // A varint may be written shorter than it came (a non-minimal encoding); read again, it is the same.
            prop_assert_eq!(proto::fields(&back).unwrap(), fields);
        }
    }
}
