#![no_main]
//! Any bytes, as an answer the Mac's resolver gave: no panic, the length kept, and only the 4 bytes of each A
//! record changed.

use std::net::Ipv4Addr;

use doze_guest::zonedns::loopback_to_router;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut message = data.to_vec();
    let changed = loopback_to_router(&mut message, Ipv4Addr::new(192, 168, 64, 1));
    assert_eq!(message.len(), data.len());
    let differing = message.iter().zip(data).filter(|(a, b)| a != b).count();
    assert!(differing <= changed * 4);
});
