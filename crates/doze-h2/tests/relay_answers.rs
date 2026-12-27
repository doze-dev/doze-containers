//! The relay's own answers: a slow answer on one stream holds up no other, and a server that could not be had
//! answers every call UNAVAILABLE with the reason.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines
)] // WHY: tests of whole conversations, read top to bottom; `common` indexes fixed frames

mod common;

use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::{Duration, Instant};

use doze_h2::grpc::{Message, frame, header};
use doze_h2::io::connection;
use doze_h2::relay::{Tap, relay};
use doze_h2::{Config, Event, Field, Role};
use doze_session::unix::{Waited, end};

/// Echoes every stream's DATA back, then ends it with grpc-status 0.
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
    let _ = w.join();
}

fn opened(path: &str) -> Vec<Field> {
    let mut fields = common::request();
    fields.retain(|f| f.name != b":path");
    fields.push(Field::new(":path", path));
    fields
}

/// `/slow` streams answer after 400 ms; the server can be said to be unavailable.
struct Slow {
    paths: std::sync::Mutex<std::collections::HashMap<u32, Vec<u8>>>,
    unavailable: Option<String>,
}

impl Tap for Slow {
    fn wants(&self, stream: u32, fields: &[Field]) -> bool {
        let path = header(fields, b":path").unwrap_or_default().to_vec();
        self.paths.lock().unwrap().insert(stream, path);
        true
    }
    fn request(&self, _stream: u32, message: Message) -> Message {
        message
    }
    fn response(&self, stream: u32, message: Message) -> Message {
        if self.slow(stream) {
            thread::sleep(Duration::from_millis(400));
        }
        message
    }
    fn slow(&self, stream: u32) -> bool {
        self.paths
            .lock()
            .unwrap()
            .get(&stream)
            .is_some_and(|p| p == b"/slow")
    }
    fn unavailable(&self) -> Option<String> {
        self.unavailable.clone()
    }
}

fn message(bytes: &[u8]) -> Vec<u8> {
    frame(&Message {
        compressed: false,
        bytes: bytes.to_vec(),
    })
}

#[test]
fn a_slow_answer_holds_up_no_other_stream_and_its_trailers_wait_for_it() {
    let (client_end, relay_down) = UnixStream::pair().unwrap();
    let (relay_up, server_end) = UnixStream::pair().unwrap();
    let server = thread::spawn(move || echo(server_end));
    let tap = Slow {
        paths: Default::default(),
        unavailable: None,
    };
    let relayed = thread::spawn(move || {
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
        relay(
            (Waited(relay_down), dw),
            (Waited(relay_up), uw),
            (&shut_down, &shut_up),
            &tap,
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
    let began = Instant::now();
    let slow = handle.open(&opened("/slow"), false).unwrap();
    handle.send_data(slow, message(b"s"), true);
    thread::sleep(Duration::from_millis(50));
    let fast = handle.open(&opened("/fast"), false).unwrap();
    handle.send_data(fast, message(b"f"), true);
    let mut ended = Vec::new();
    let mut slow_data_before_end = false;
    while ended.len() < 2 {
        match reader.event().unwrap().expect("closed early") {
            Event::Data { stream, data, .. } => {
                handle.release(stream, data.len());
                if stream == slow && !ended.iter().any(|(s, _)| *s == slow) {
                    slow_data_before_end = true;
                }
            }
            Event::Headers {
                stream,
                end_stream: true,
                ..
            } => ended.push((stream, began.elapsed())),
            _ => {}
        }
    }
    assert_eq!(ended.first().map(|e| e.0), Some(fast), "{ended:?}");
    assert!(
        ended
            .first()
            .is_some_and(|e| e.1 < Duration::from_millis(300)),
        "{ended:?}"
    );
    assert!(
        slow_data_before_end,
        "the slow stream's trailers came before its answer"
    );
    handle.close();
    w.join().unwrap().unwrap();
    end(&client_end);
    relayed.join().unwrap();
    server.join().unwrap();
}

/// A server side that is never had: reads fail at once, writes go nowhere.
struct Gone;

impl io::Read for Gone {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other("no builder"))
    }
}

impl io::Write for Gone {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("no builder"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_server_that_could_not_be_had_answers_every_call_unavailable_with_why() {
    let (client_end, relay_down) = UnixStream::pair().unwrap();
    let tap = Slow {
        paths: Default::default(),
        unavailable: Some("the builder could not start: no disk".into()),
    };
    let relayed = thread::spawn(move || {
        let dw = relay_down.try_clone().unwrap();
        let d2 = relay_down.try_clone().unwrap();
        let shut_down = move || drop(d2.shutdown(Shutdown::Write));
        relay(
            (Waited(relay_down), dw),
            (Gone, Gone),
            (&shut_down, &|| {}),
            &tap,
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
    let first = handle
        .open(&opened("/moby.buildkit.v1.Control/ListWorkers"), false)
        .unwrap();
    handle.send_data(first, message(b""), true);
    let mut answered = Vec::new();
    while answered.len() < 2 {
        if let Event::Headers {
            stream,
            fields,
            end_stream: true,
        } = reader.event().unwrap().expect("closed early")
        {
            assert_eq!(header(&fields, b"grpc-status"), Some(&b"14"[..]));
            assert_eq!(
                header(&fields, b"grpc-message"),
                Some(&b"the builder could not start: no disk"[..])
            );
            answered.push(stream);
            if answered.len() == 1 {
                // A call opened after the failure is answered the same way.
                let later = handle
                    .open(&opened("/moby.buildkit.v1.Control/Solve"), false)
                    .unwrap();
                handle.send_data(later, message(b""), true);
            }
        }
    }
    assert_eq!(answered.first(), Some(&first));
    handle.close();
    w.join().unwrap().unwrap();
    end(&client_end);
    relayed.join().unwrap();
}
