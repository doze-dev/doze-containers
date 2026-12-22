//! What an engine costs while a client is attached and nothing happens: a stream's thread sleeps until there is
//! something to send or its client goes, and does not wake to look.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

use doze_containers_proto::control::{Frame, FrameBody, Greeting, Hello, Op, Request};
use doze_containers_proto::{CONTROL_PROTO, wire};
use doze_fs::sim::SimFs;

use super::doze::listening;
use crate::engine::Engine;
use crate::testkit::{PATIENCE, World, config, engine as open, eventually, wakes};

/// An engine whose VM sleeps, and a control connection to it with the hellos done.
fn attached(name: &str) -> (Arc<Engine<SimFs>>, BufReader<UnixStream>) {
    let engine = open(&SimFs::new(), &Arc::new(World::default()), config());
    let mut stream = UnixStream::connect(listening(&engine, name)).unwrap();
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    let hello = Greeting {
        hello: Hello {
            proto: CONTROL_PROTO,
            client: "top".into(),
            ..Hello::default()
        },
    };
    stream.write_all(&wire::encode(&hello).unwrap()).unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    (engine, reader)
}

fn ask(reader: &mut BufReader<UnixStream>, id: u64, op: Op) {
    let line = wire::encode(&Request { id, op }).unwrap();
    reader.get_mut().write_all(&line).unwrap();
}

fn frame(reader: &mut BufReader<UnixStream>) -> Frame {
    let mut line = String::new();
    assert!(
        reader.read_line(&mut line).unwrap() > 0,
        "the engine hung up"
    );
    wire::decode(line.as_bytes()).unwrap()
}

/// The owner's measurement, as a test: with the VM asleep, one client holding an `events` stream and a `stats`
/// stream (the live view) cost the daemon 14.6 context switches a second, and `events` alone 5, for as long as it
/// was attached. The two streams' threads woke 5 and 10 times a second to look at a cancel flag. They now wake
/// for nothing: the meter once, when its first interval is up, and then not again while the VM sleeps.
#[test]
fn an_attached_live_view_wakes_nothing_while_the_vm_sleeps_and_still_ends_at_once() {
    let (engine, mut reader) = attached("idle-view");
    let events = Op::Events {
        since: None,
        stock: false,
    };
    ask(&mut reader, 1, events);
    assert!(matches!(frame(&mut reader).body, FrameBody::Ok(_)));
    let stats = Op::Stats {
        interval_ms: Some(250),
    };
    ask(&mut reader, 2, stats);
    assert!(matches!(frame(&mut reader).body, FrameBody::Ok(_)));

    std::thread::sleep(Duration::from_millis(1500));
    let woke = (wakes::of(&engine, "events"), wakes::of(&engine, "stats"));
    println!(
        "wakes in 1.5 s with the VM asleep: events {}, stats {}",
        woke.0, woke.1
    );
    assert_eq!(
        woke.0, 0,
        "the events stream sleeps until there is an event"
    );
    assert!(
        woke.1 <= 1,
        "the meter sleeps while the VM does: {}",
        woke.1
    );

    // A cancel reaches each thread where it sleeps: both streams end, well inside the old 200 ms look.
    let began = std::time::Instant::now();
    for target in [1, 2] {
        ask(&mut reader, 0, Op::Cancel { target });
        let ended = frame(&mut reader);
        assert!(matches!(ended.body, FrameBody::End {}), "{ended:?}");
        assert_eq!(ended.id, target);
    }
    assert!(began.elapsed() < PATIENCE);
    eventually("the subscription is given back", || {
        engine.lock().subscribers.is_empty()
    });
}

/// A client that goes without cancelling takes its streams with it.
#[test]
fn a_client_that_hangs_up_ends_its_streams() {
    let (engine, mut reader) = attached("idle-gone");
    let events = Op::Events {
        since: None,
        stock: false,
    };
    ask(&mut reader, 1, events);
    assert!(matches!(frame(&mut reader).body, FrameBody::Ok(_)));
    ask(&mut reader, 2, Op::Stats { interval_ms: None });
    assert!(matches!(frame(&mut reader).body, FrameBody::Ok(_)));
    assert_eq!(engine.lock().subscribers.len(), 1);
    drop(reader);
    eventually("the subscription is given back", || {
        engine.lock().subscribers.is_empty()
    });
}

/// `docker events` (and a foreground `compose up`) woke four times a second to ask whether its client was still
/// there. It sleeps until an event or the client's end.
#[test]
fn docker_events_wakes_nothing_while_nothing_happens_and_ends_when_its_client_goes() {
    let engine = open(&SimFs::new(), &Arc::new(World::default()), config());
    let mut client = UnixStream::connect(listening(&engine, "idle-docker")).unwrap();
    client
        .write_all(b"GET /events HTTP/1.1\r\nHost: docker\r\n\r\n")
        .unwrap();
    eventually("the stream is open", || {
        engine.lock().subscribers.len() == 1
    });
    std::thread::sleep(Duration::from_millis(1000));
    let woke = wakes::of(&engine, "docker events");
    println!("wakes in 1 s: docker events {woke}");
    assert_eq!(woke, 0);
    drop(client);
    eventually("the subscription is given back", || {
        engine.lock().subscribers.is_empty()
    });
}
