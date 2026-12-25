//! What a pull leaves of its network in the daemon: nothing once its session ends, and a body read through a fixed
//! set of buffers.

use std::io::{Read, Write};
use std::time::Duration;

/// A body of `len` bytes that are not all alike, so a piece read twice or skipped shows.
fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

/// A reader that hands out its bytes `step` at a time, whatever is asked for.
struct Trickle {
    bytes: Vec<u8>,
    at: usize,
    step: usize,
}

impl Read for Trickle {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.step.min(buf.len()).min(self.bytes.len() - self.at);
        buf[..n].copy_from_slice(&self.bytes[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

#[test]
fn a_body_read_through_the_stall_guard_comes_out_whole_however_it_is_cut() {
    let body = pattern(3 * 1024 * 1024 + 17);
    for (step, ask) in [
        (16 * 1024, 64 * 1024),
        (100_000, 4096),
        (1, 7),
        (1 << 20, 1 << 20),
    ] {
        let len = if step == 1 { 200_000 } else { body.len() };
        let source = Trickle {
            bytes: body[..len].to_vec(),
            at: 0,
            step,
        };
        let mut guard =
            crate::transport::StallGuard::new(source, "cdn.test", Duration::from_secs(5));
        let mut got = Vec::new();
        let mut buf = vec![0u8; ask];
        loop {
            let n = guard.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        assert!(got == body[..len], "pieces of {step} read {ask} at a time");
    }
}

/// A server on loopback that answers every request on a connection with `{}` and keeps it open.
#[cfg(feature = "tls")]
fn keep_alive_server() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { return };
            std::thread::spawn(move || {
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while conn.read(&mut byte).is_ok_and(|n| n == 1) {
                    head.push(byte[0]);
                    if head.ends_with(b"\r\n\r\n") {
                        head.clear();
                        let answer = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
                        if conn.write_all(answer).is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    port
}

#[cfg(feature = "tls")]
fn get(wire: &dyn crate::remote::Wire, port: u16) {
    let url = format!("http://127.0.0.1:{port}/v2/");
    let request = crate::remote::WireRequest {
        method: "GET",
        url: &url,
        headers: Vec::new(),
        body: None,
    };
    let mut response = wire.send(request).unwrap();
    let mut body = String::new();
    response.body.read_to_string(&mut body).unwrap();
    assert_eq!((response.status, body.as_str()), (200, "{}"));
}

/// ureq lets an idle connection go only when its pool is next used: an agent kept for the daemon's life held the
/// last pull's connections, each with 256 KiB of buffers, until the next pull. The agent now lives while sessions do.
#[cfg(feature = "tls")]
#[test]
fn the_registry_transport_lets_its_connections_go_when_the_last_session_ends() {
    use crate::remote::Wire;
    let port = keep_alive_server();
    let https = crate::transport::Https::new();
    get(&https, port);
    assert!(
        !https.holds_agent(),
        "a request outside a session keeps nothing"
    );
    https.begin();
    https.begin();
    get(&https, port);
    get(&https, port);
    assert!(
        https.holds_agent(),
        "sessions share one agent while they last"
    );
    https.end();
    assert!(https.holds_agent(), "one session is still open");
    https.end();
    assert!(
        !https.holds_agent(),
        "the last session took the agent and its pool with it"
    );
    {
        let _session = crate::remote::Session::new(
            &https,
            "127.0.0.1",
            doze_dockerapi::body::RegistryAuth::Anonymous,
        );
        get(&https, port);
        assert!(https.holds_agent());
    }
    assert!(
        !https.holds_agent(),
        "a session that ends ends its connections"
    );
}
