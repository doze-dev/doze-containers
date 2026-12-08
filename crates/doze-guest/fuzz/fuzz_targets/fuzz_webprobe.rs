#![no_main]
//! Any bytes, as a port's answer to the probe and as a `/proc/net/tcp` table, without a panic.

use doze_guest::webprobe::{Speaks, classify, listening, probe_order};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let speaks = classify(data);
    if data.starts_with(b"HTTP/") {
        assert_eq!(speaks, Speaks::Http);
    }
    let ports = listening(&String::from_utf8_lossy(data));
    let order = probe_order(&ports, &[80, 443], 16);
    assert!(order.len() <= 16 && order.iter().all(|p| ports.contains(p)));
});
