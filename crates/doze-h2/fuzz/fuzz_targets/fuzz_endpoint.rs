#![no_main]
//! Any bytes from a peer, in any cut, to a server and to a client that also answer and send: no panic; what
//! it holds for the peer stays bounded; and once a connection has failed it stays failed with the same error.

use doze_h2::{Config, Endpoint, Event, Field, Reason, Role};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&mode, mut rest)) = data.split_first() else {
        return;
    };
    let role = if mode & 1 == 0 { Role::Server } else { Role::Client };
    let config = Config { stream_window: 4096, connection_window: 65_535, max_header_bytes: 4096, max_streams: 4 };
    let mut endpoint = Endpoint::new(role, config);
    let mut input = Vec::new();
    if mode & 2 == 0 && role == Role::Server {
        input.extend_from_slice(doze_h2::endpoint::PREFACE);
    }
    if mode & 4 == 0 {
        input.extend_from_slice(&[0, 0, 0, 4, 0, 0, 0, 0, 0]);
    }
    let _ = endpoint.receive(&input);
    if role == Role::Client {
        for _ in 0..2 {
            if let Ok(id) = endpoint.open(&[Field::new(":method", "POST")], false) {
                endpoint.send_data(id, vec![0; 100_000], mode & 8 == 0);
            }
        }
    }
    let step = usize::from(mode >> 4) * 7 + 1;
    let (mut out, mut sent) = (Vec::new(), Vec::new());
    while !rest.is_empty() {
        let (now, later) = rest.split_at(step.min(rest.len()));
        rest = later;
        if let Err(e) = endpoint.receive(now) {
            assert_eq!(endpoint.receive(b"x"), Err(e));
            break;
        }
        while let Some(event) = endpoint.event() {
            match event {
                Event::Headers { stream, end_stream, .. } if role == Role::Server => {
                    endpoint.send_headers(stream, &[Field::new(":status", "200")], false);
                    endpoint.send_data(stream, vec![1; 50_000], end_stream);
                }
                Event::Data { stream, data, .. } if data.len() % 2 == 0 => endpoint.release(stream, data.len()),
                Event::Data { stream, .. } if stream % 4 == 3 => endpoint.reset(stream, Reason::CANCEL),
                _ => {}
            }
        }
        assert!(endpoint.open_streams() <= 4);
        out.clear();
        sent.clear();
        endpoint.write(&mut out, 1 << 16, &mut sent);
        // A budget of 64 KiB is passed by one frame at most, and by the answers owed (under 1 MiB).
        assert!(out.len() < (2 << 20));
    }
});
