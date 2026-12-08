#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;

#[test]
fn an_answer_is_http_tls_or_neither() {
    assert_eq!(classify(b"HTTP/1.1 400 Bad Request\r\n"), Speaks::Http);
    assert_eq!(classify(b"HTTP/1.0 200 OK"), Speaks::Http);
    assert_eq!(classify(&[0x16, 0x03, 0x03, 0x00, 0x7a]), Speaks::Https);
    assert_eq!(
        classify(&[0x15, 0x03, 0x01, 0x00, 0x02, 0x02, 0x28]),
        Speaks::Https
    );
    assert_eq!(classify(b""), Speaks::Other);
    assert_eq!(classify(b"\x00\x00\x00\x08"), Speaks::Other);
    assert_eq!(classify(b"-ERR unknown command"), Speaks::Other);
    assert_eq!(classify(&[0x16]), Speaks::Other);
}

#[test]
fn the_client_hello_is_one_well_formed_record() {
    let hello = tls_client_hello("web.containers.doze");
    assert_eq!(&hello[..3], &[0x16, 0x03, 0x01]);
    let record = usize::from(u16::from_be_bytes([hello[3], hello[4]]));
    assert_eq!(record, hello.len() - 5);
    assert_eq!(hello[5], 0x01, "a client hello");
    let body = (usize::from(hello[6]) << 16) | (usize::from(hello[7]) << 8) | usize::from(hello[8]);
    assert_eq!(body, hello.len() - 9);
    // The extensions' lengths add up to their block's.
    let ext_at = 9 + 2 + 32 + 1 + 2 + 18 + 2;
    let ext_len = usize::from(u16::from_be_bytes([hello[ext_at], hello[ext_at + 1]]));
    assert_eq!(ext_len, hello.len() - ext_at - 2);
    let mut at = ext_at + 2;
    while at < hello.len() {
        let len = usize::from(u16::from_be_bytes([hello[at + 2], hello[at + 3]]));
        // Each list inside says the length its extension has left (key_share, supported_groups, ...).
        let kind = u16::from_be_bytes([hello[at], hello[at + 1]]);
        if [0x0000, 0x000a, 0x000d, 0x0033].contains(&kind) {
            let inner = usize::from(u16::from_be_bytes([hello[at + 4], hello[at + 5]]));
            assert_eq!(inner, len - 2, "extension {kind:#06x}");
        }
        at += 4 + len;
    }
    assert_eq!(at, hello.len());
    let text = String::from_utf8_lossy(&hello);
    assert!(text.contains("web.containers.doze"));
}

#[test]
fn the_plain_probe_names_itself() {
    let r = String::from_utf8(http_request("web.containers.doze")).unwrap();
    assert!(r.starts_with("GET / HTTP/1.0\r\nHost: web.containers.doze\r\n"));
    assert!(r.contains("User-Agent: doze-port-detection\r\n"));
    assert!(r.ends_with("\r\n\r\n"));
}

#[test]
fn listening_ports_leave_out_loopback_and_other_states() {
    let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000:0050 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 1 1 0 100 0 0 10 0
   1: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 2 1 0 100 0 0 10 0
   2: 020012AC:1538 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 3 1 0 100 0 0 10 0
   3: 020012AC:0050 0100A8C0:C350 01 00000000:00000000 00:00000000 00000000     0        0 4 1 0 100 0 0 10 0
";
    assert_eq!(listening(tcp), vec![80, 5432]);
    let tcp6 =
        "  sl  local_address                         remote_address                        st
   0: 00000000000000000000000000000000:0BB8 00000000000000000000000000000000:0000 0A
   1: 00000000000000000000000001000000:2382 00000000000000000000000000000000:0000 0A
   2: 0000000000000000FFFF00000100007F:1389 00000000000000000000000000000000:0000 0A
";
    assert_eq!(listening(tcp6), vec![3000]);
    assert!(listening("").is_empty());
    assert!(listening("header\nnonsense\n0: zz:zz 0 0A").is_empty());
}

#[test]
fn probes_go_named_ports_first_then_web_ports_then_the_rest() {
    let l = [5432, 3000, 80, 9229, 6379];
    assert_eq!(probe_order(&l, &[], 16), vec![80, 3000, 5432, 6379, 9229]);
    assert_eq!(
        probe_order(&l, &[9229, 1], 16),
        vec![9229, 80, 3000, 5432, 6379]
    );
    assert_eq!(probe_order(&l, &[], 2), vec![80, 3000]);
    assert!(probe_order(&[], &[80], 16).is_empty());
}
