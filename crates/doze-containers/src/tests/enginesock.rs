//! A container's connection to the engine's socket (`engine/vm.rs`, the agent's `socket-connection` event): the
//! stream is a framed session, its bytes reach the API's server through `Framed::unix`'s socket pair, and the
//! program's end arrives there as a half-close of that pair. macOS can leave a blocking read asleep through such
//! a half-close (`crate::readable`); the connection's thread and its hold on the daemon's idle exit must end
//! all the same. The tests speak the agent's side of the session themselves, in frames.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::frames::{Deframer, push_frame};
use doze_fs::sim::SimFs;

use crate::engine::Engine;
use crate::testkit::{IMAGE, World, config, engine, eventually};

const PING: &[u8] = b"GET /_ping HTTP/1.1\r\nHost: docker\r\n\r\n";

/// An engine with its VM up and a running container.
fn up() -> (Arc<World>, Arc<Engine<SimFs>>) {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let spec = crate::engine::CreateSpec {
        name: Some("box".to_owned()),
        image: IMAGE.to_owned(),
        ..crate::engine::CreateSpec::default()
    };
    engine.create(spec).unwrap();
    engine.start("box").unwrap();
    (world, engine)
}

/// The engine's frames from `agent` until `enough` says so of the payload so far or the end frame comes, each
/// read waited for until `until`. The payload, and whether the end frame came; `None` when time ran out.
fn frames(
    agent: &UnixStream,
    deframer: &mut Deframer,
    until: Instant,
    enough: impl Fn(&[u8]) -> bool,
) -> Option<Vec<u8>> {
    let (mut got, mut chunk) = (Vec::new(), [0u8; 4096]);
    while !deframer.ended() && !enough(&got) {
        let left = until.checked_duration_since(Instant::now())?;
        if !crate::readable::wait(agent, Some(left)).unwrap() {
            return None;
        }
        let n = (&mut &*agent).read(&mut chunk).unwrap();
        assert!(n > 0, "the session's connection was closed");
        deframer
            .feed(&chunk[..n], |p| {
                got.extend_from_slice(p);
                Ok::<(), ()>(())
            })
            .unwrap()
            .unwrap();
    }
    Some(got)
}

/// One connection from a program in a container: a ping, and the program's end the moment the answer is read,
/// which is when the API's server has just gone back to read (a half-close that lands as a read goes to sleep
/// is the one macOS loses). Whether the engine ended the session (its end frame) within `patience`: it does
/// only once the server has seen the program's end and let the connection go.
fn one(world: &World, ticket: &str, patience: Duration) -> bool {
    let agent = world.socket_connection(ticket);
    let mut request = Vec::new();
    push_frame(&mut request, PING);
    (&agent).write_all(&request).unwrap();
    world.announce(ticket);
    let until = Instant::now() + crate::testkit::PATIENCE;
    let mut deframer = Deframer::new();
    let answer = frames(&agent, &mut deframer, until, |got| {
        got.ends_with(b"\r\n\r\nOK")
    });
    assert!(
        answer.is_some_and(|a| a.starts_with(b"HTTP/1.1 200 OK")),
        "{ticket}: no answer to the ping"
    );
    let mut end = Vec::new();
    push_frame(&mut end, b"");
    (&agent).write_all(&end).unwrap();
    frames(&agent, &mut deframer, Instant::now() + patience, |_| false).is_some()
}

#[test]
fn a_connection_from_a_container_is_served_and_gives_back_its_hold_when_the_program_ends() {
    let (world, engine) = up();
    let before = engine.lock().busy;
    for n in 0..50 {
        assert!(
            one(
                &world,
                &format!("engine-socket.{n}"),
                Duration::from_secs(10)
            ),
            "connection {n}: not ended 10 s after the program's end"
        );
    }
    eventually("every connection gave back its hold", || {
        engine.lock().busy == before
    });
}

/// The end is there before the server reads at all, with no event left to come for it: what a reader whose
/// wake-up was lost is left with. The connection is served to its end and gives back its hold.
#[test]
fn a_connection_whose_end_came_before_any_read_still_gives_back_its_hold() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    let (client, served) = UnixStream::pair().unwrap();
    (&client).write_all(PING).unwrap();
    client.shutdown(std::net::Shutdown::Write).unwrap();
    // Longer than any wake-up could be late by: nothing more will happen on the socket.
    std::thread::sleep(Duration::from_millis(50));
    crate::serve::connection(&engine, served);
    let answer = crate::testkit::read_to_end(&client, "the answer and the connection's end");
    assert!(answer.starts_with(b"HTTP/1.1 200 OK"), "{answer:?}");
    eventually("the connection gave back its hold", || !engine.in_use());
    assert!(engine.may_exit(), "an idle daemon may exit");
}

/// The stress behind `crate::readable`: connections from containers, 6 at a time, each ended as its answer is
/// read. Run with (`notes/HISTORY.md`, 7 Dec):
/// `cargo test -p doze-containers --lib -- --ignored --nocapture a_program_s_end_never_strands`
/// and with `DOZE_CONTAINERS_UNBOUNDED_READS=1` before it to take the waits away and see connections stranded
/// (9 of 2,400,000, each with its hold, when this was written). `ROUNDS` is the count for each of the 6 threads.
#[test]
#[ignore = "stress: 2,400,000 connections, about five minutes"]
fn a_program_s_end_never_strands_its_connection_under_stress() {
    let rounds = std::env::var("ROUNDS").map_or(400_000, |v| v.parse().unwrap());
    let (world, engine) = up();
    let before = engine.lock().busy;
    let threads: Vec<_> = (0..6)
        .map(|t| {
            let world = Arc::clone(&world);
            std::thread::spawn(move || {
                (0..rounds)
                    .filter(|n| {
                        !one(
                            &world,
                            &format!("engine-socket.{t}.{n}"),
                            Duration::from_secs(2),
                        )
                    })
                    .count()
            })
        })
        .collect();
    let stranded: usize = threads.into_iter().map(|t| t.join().unwrap()).sum();
    let held = engine.lock().busy - before;
    println!(
        "stranded {stranded} of {}; holds still held {held}",
        rounds * 6
    );
    assert_eq!(
        (stranded, held),
        (0, 0),
        "connections not ended 2 s after the program's end, and their holds"
    );
}

/// The daemon's main thread sleeps until the idle exit may be due (`Engine::idle_exit_in`), and is rung awake by
/// `engine.stop` with `exit`: no look every 100 ms.
#[test]
fn the_daemon_sleeps_until_its_idle_exit_and_engine_stop_rings_it() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut settings = config();
    settings.idle_exit_ms = Some(30_000);
    let engine = engine(&fs, &world, settings);
    let left = engine.idle_exit_in().unwrap();
    assert!(
        left <= Duration::from_secs(30) && left >= Duration::from_millis(100),
        "{left:?}"
    );
    let (bell, ringer) = UnixStream::pair().unwrap();
    engine.set_exit_waker(Box::new(move || {
        let _ = (&ringer).write_all(b"x");
    }));
    engine.engine_stop(false, true).unwrap();
    bell.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut rung = [0u8; 1];
    assert_eq!(
        std::io::Read::read(&mut &bell, &mut rung).unwrap(),
        1,
        "engine.stop rang"
    );
    assert!(engine.exit_asked());

    let mut never = config();
    never.idle_exit_ms = None;
    assert_eq!(
        crate::testkit::engine(&fs, &world, never).idle_exit_in(),
        None
    );
}
