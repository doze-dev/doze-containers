#![no_main]
//! Any bytes as a stream of gRPC messages in any cut, and as a protocol buffer message: no panic, a message
//! never longer than allowed, and fields written back read the same.

use doze_h2::grpc::{Messages, proto};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&cut, rest)) = data.split_first() else {
        return;
    };
    let mut messages = Messages::new(1 << 12);
    let mut out = Vec::new();
    for piece in rest.chunks(usize::from(cut).max(1)) {
        if messages.push(piece, &mut out).is_err() {
            break;
        }
    }
    assert!(out.iter().all(|m| m.bytes.len() <= 1 << 12));
    if let Ok(fields) = proto::fields(rest) {
        let mut back = Vec::new();
        fields.iter().for_each(|f| proto::put(&mut back, f));
        assert_eq!(proto::fields(&back).ok(), Some(fields));
        let _ = proto::string_map(&proto::fields(rest).unwrap_or_default(), 1);
    }
});
