#![no_main]
//! Any head and payload, read as a frame, without a panic; what is read lies inside the payload.

use doze_h2::frame::{Frame, HEAD_LEN, Head, parse};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((head, payload)) = data.split_first_chunk::<HEAD_LEN>() else {
        return;
    };
    let mut head = Head::parse(head);
    head.length = payload.len() as u32;
    match parse(head, payload) {
        Ok(Frame::Data { data, flow, .. }) => {
            assert!(data.len() <= payload.len());
            assert_eq!(flow as usize, payload.len());
        }
        Ok(Frame::Headers { fragment, .. } | Frame::Continuation { fragment, .. }) => {
            assert!(fragment.len() <= payload.len());
        }
        Ok(Frame::WindowUpdate { increment, .. }) => assert!(increment > 0 && increment < 1 << 31),
        Ok(Frame::Settings { entries, .. }) => assert_eq!(entries.len() * 6, payload.len()),
        _ => {}
    }
});
