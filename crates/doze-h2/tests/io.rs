//! The crate over real sockets with real threads: a client, the crate's relay and an echoing server, with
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

use std::collections::HashMap;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::thread;

use doze_h2::grpc::{Message, frame};
use doze_h2::io::connection;
use doze_h2::{Config, Event, Field, Role};
use doze_session::unix::{Waited, end};

const STREAMS: usize = 4;
const BODY: usize = 6 << 20;

fn body(seed: usize) -> Vec<u8> {
    (0..BODY)
        .map(|i| ((i * 31 + seed * 7 + (i >> 12)) % 251) as u8)
        .collect()
}

/// A server that answers every stream with what it is sent, releasing each piece once it has written it back.
fn echo(socket: UnixStream) {
    let (handle, mut reader) = connection(
        Role::Server,
        Config::default(),
        Waited(socket.try_clone().unwrap()),
    );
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
    end(&socket);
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
        let shut_down = move || drop(d2.shutdown(Shutdown::Write));
        let shut_up = move || drop(u2.shutdown(Shutdown::Write));
        doze_h2::relay::relay(
            (Waited(relay_down), dw),
            (Waited(relay_up), uw),
            (&shut_down, &shut_up),
            &doze_h2::relay::Bytes,
        )
    });

    let (handle, mut reader) = connection(
        Role::Client,
        Config::default(),
        Waited(client_end.try_clone().unwrap()),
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
    end(&client_end);
    let (client_why, _) = relay.join().unwrap();
    assert_eq!(client_why, "closed");
    server.join().unwrap();
}

/// Turns every request message round and puts a mark after every response.
struct Turn;

impl doze_h2::relay::Tap for Turn {
    fn wants(&self, _stream: u32, fields: &[Field]) -> bool {
        doze_h2::grpc::header(fields, b":path") == Some(b"/tapped")
    }
    fn request(&self, _stream: u32, mut message: Message) -> Message {
        message.bytes.reverse();
        message
    }
    fn response(&self, _stream: u32, mut message: Message) -> Message {
        message.bytes.push(b'!');
        message
    }
}

#[test]
fn a_tapped_stream_is_carried_as_messages_and_rewritten_both_ways() {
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
        let shut_down = move || drop(d2.shutdown(Shutdown::Write));
        let shut_up = move || drop(u2.shutdown(Shutdown::Write));
        doze_h2::relay::relay(
            (Waited(relay_down), dw),
            (Waited(relay_up), uw),
            (&shut_down, &shut_up),
            &Turn,
        )
    });
    let (handle, mut reader) = connection(
        Role::Client,
        Config::default(),
        Waited(client_end.try_clone().unwrap()),
    );
    let writer = handle.clone();
    let out = client_end.try_clone().unwrap();
    let w = thread::spawn(move || writer.run_writer(out, |_| {}));
    let mut fields = common::request();
    fields.retain(|f| f.name != b":path");
    fields.push(Field::new(":path", "/tapped"));
    let id = handle.open(&fields, false).unwrap();
    // Two messages, cut across DATA frames anywhere.
    let wire = [
        frame(&Message {
            compressed: false,
            bytes: b"abc".to_vec(),
        }),
        frame(&Message {
            compressed: false,
            bytes: b"hello".to_vec(),
        }),
    ]
    .concat();
    for piece in wire.chunks(3) {
        assert!(handle.send_data(id, piece.to_vec(), false));
    }
    assert!(handle.send_data(id, Vec::new(), true));
    let (mut got, mut messages) = (Vec::new(), doze_h2::grpc::Messages::new(1 << 10));
    loop {
        match reader.event().unwrap().expect("the relay closed early") {
            Event::Data { stream, data, .. } => {
                handle.release(stream, data.len());
                messages.push(&data, &mut got).unwrap();
            }
            Event::Headers {
                end_stream: true, ..
            } => break,
            Event::Headers { .. } => {}
            other => panic!("{other:?}"),
        }
    }
    let bodies: Vec<&[u8]> = got.iter().map(|m| m.bytes.as_slice()).collect();
    assert_eq!(bodies, [&b"cba!"[..], b"olleh!"]);
    handle.close();
    w.join().unwrap().unwrap();
    end(&client_end);
    relay.join().unwrap();
    server.join().unwrap();
}
