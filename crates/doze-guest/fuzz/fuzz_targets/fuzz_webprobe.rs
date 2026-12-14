#![no_main]
//! Any bytes, as a port's answer to the probe and as a `/proc/net/tcp` table, without a panic.

use doze_guest::webprobe::{Speaks, classify, listeners, listening, probe_order};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let speaks = classify(data);
    if data.starts_with(b"HTTP/") {
        assert_eq!(speaks, Speaks::Http);
    }
    let table = String::from_utf8_lossy(data);
    let ports = listening(&table);
    // Split, the open ports are the same list, and a port is never in both.
    let split = listeners(&[&table], usize::MAX);
    let mut open = ports.clone();
    open.sort_unstable();
    open.dedup();
    assert_eq!(split.open, open);
    assert!(split.loopback.iter().all(|p| !split.open.contains(p)));
    let order = probe_order(&ports, &[80, 443], 16);
    assert!(order.len() <= 16 && order.iter().all(|p| ports.contains(p)));
});
