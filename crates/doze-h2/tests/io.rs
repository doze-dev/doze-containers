//! The crate over real sockets with real threads: a client, the example's relay and an echoing server, with
//! bodies far over every window going both ways at once on several streams. A relay that held a lock over a
//! write, or waited for a window on a reading thread, would stop here.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
#[allow(dead_code, unreachable_pub)]
#[path = "../examples/relay/pair.rs"]
mod pair;

use std::collections::HashMap;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::thread;

use doze_h2::io::connection;
use doze_h2::{Config, Event, Field, Role};

const STREAMS: usize = 4;
const BODY: usize = 6 << 20;

fn body(seed: usize) -> Vec<u8> {
    (0..BODY)
        .map(|i| ((i * 31 + seed * 7 + (i >> 12)) % 251) as u8)
        .collect()
}

/// A server that answers every stream with what it is sent, releasing each piece once it has written it back.
fn echo(socket: UnixStream) {
    let (handle, mut reader) =
        connection(Role::Server, Config::default(), socket.try_clone().unwrap());
    let writer = handle.clone();
    let out = socket.try_clone().unwrap();
    let w = thread::spawn(move || {
        let releaser = writer.clone();
        let _ = writer.run_writer(out, |sent| releaser.release(sent.stream, sent.bytes));
    });
    while let Ok(Some(event)) = reader.event() {
        match event {
            Event::Headers {
                stream,
                end_stream: false,
                ..
            } => {
                handle.send_headers(stream, &[Field::new(":status", "200")], false);
            }
            Event::Data {
                stream,
                data,
                end_stream,
            } => {
                handle.send_data(stream, data, false);
                if end_stream {
                    handle.send_headers(stream, &[Field::new("grpc-status", "0")], true);
                }
            }
            _ => {}
        }
    }
    handle.close();
    w.join().unwrap();
    let _ = socket.shutdown(Shutdown::Both);
}

#[test]
fn bodies_both_ways_through_a_relay() {
    let (client_end, relay_down) = UnixStream::pair().unwrap();
    let (relay_up, server_end) = UnixStream::pair().unwrap();
    let server = thread::spawn(move || echo(server_end));
    let relay = thread::spawn(move || {
        let (dw, uw) = (
            relay_down.try_clone().unwrap(),
            relay_up.try_clone().unwrap(),
        );
        let (d2, u2) = (
            relay_down.try_clone().unwrap(),
            relay_up.try_clone().unwrap(),
        );
        pair::relay(
            (relay_down, dw),
            (relay_up, uw),
            move || drop(d2.shutdown(Shutdown::Write)),
            move || drop(u2.shutdown(Shutdown::Write)),
        )
    });

    let (handle, mut reader) = connection(
        Role::Client,
        Config::default(),
        client_end.try_clone().unwrap(),
    );
    let writer = handle.clone();
    let out = client_end.try_clone().unwrap();
    let w = thread::spawn(move || writer.run_writer(out, |_| {}));
    let mut sent = HashMap::new();
    for seed in 0..STREAMS {
        let id = handle.open(&common::request(), false).unwrap();
        let body = body(seed);
        for piece in body.chunks(100_000) {
            assert!(handle.send_data(id, piece.to_vec(), false));
        }
        assert!(handle.send_data(id, Vec::new(), true));
        sent.insert(id, body);
    }
    let mut got: HashMap<u32, Vec<u8>> = HashMap::new();
    let mut ended = 0;
    while ended < STREAMS {
        match reader.event().unwrap().expect("the relay closed early") {
            Event::Data { stream, data, .. } => {
                handle.release(stream, data.len());
                got.entry(stream).or_default().extend(data);
            }
            Event::Headers {
                end_stream: true,
                fields,
                ..
            } => {
                assert_eq!(fields, [Field::new("grpc-status", "0")]);
                ended += 1;
            }
            Event::Headers { .. } => {}
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(got.len(), STREAMS);
    for (id, body) in &sent {
        assert!(got[id] == *body, "stream {id} came back changed");
    }
    handle.close();
    w.join().unwrap().unwrap();
    client_end.shutdown(Shutdown::Both).unwrap();
    let (client_why, _) = relay.join().unwrap();
    assert_eq!(client_why, "closed");
    server.join().unwrap();
}
