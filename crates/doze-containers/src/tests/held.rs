//! Clients held for a container that is not ready: over both roads (the agent's `dial`, and sessions on its dial port as
//! on a Mac), how many at most, and what ends their wait before the bound.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::control::{ReadyState, Sleep};
use doze_containers_proto::labels::{READY, READY_WITHIN};
use doze_fs::sim::SimFs;
use doze_runspec::{NetworkMode, RestartPolicy};

use super::net::{on, up};
use super::ports::{PORTS, ask, free_port};
use super::ready::{is, listens, log_text, spec, started};
use crate::engine::Engine;
use crate::testkit::{World, eventually, joined};

const MS: fn(u64) -> Duration = Duration::from_millis;

/// Runs `test` with an agent that has no dial port, and with one that has, from before windows on sessions and with them.
fn on_both_roads(name: &str, test: impl Fn(&Arc<World>, &Arc<Engine<SimFs>>)) {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for dial_port in [None, Some(false), Some(true)] {
        let (_, world, engine) = up();
        if let Some(windows) = dial_port {
            let dir = std::env::temp_dir().join(format!("dzheld-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            world.give_dial_port(&dir, windows);
        }
        test(&world, &engine);
        world.end_dial_port();
    }
}

fn client(port: u16) -> TcpStream {
    let client = TcpStream::connect(("127.0.0.1", port)).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    client
}

fn end_of(mut client: TcpStream) -> std::io::Result<Vec<u8>> {
    let mut answer = Vec::new();
    client.read_to_end(&mut answer).map(|_| answer)
}

#[test]
fn clients_wait_for_the_port_and_are_answered_by_either_road() {
    on_both_roads("carried", |world, engine| {
        listens(world, MS(700));
        let port = free_port();
        let id = started(engine, spec("pg", port, Sleep::Never, &[]));
        let clients: Vec<_> = (0..8)
            .map(|_| std::thread::spawn(move || ask(port)))
            .collect();
        eventually("they wait", || engine.holds.count(&id) == 8);
        for client in clients {
            assert_eq!(joined(client, "a held client").unwrap(), b"pong");
        }
        assert_eq!(engine.holds.count(&id), 0);
        eventually("nothing dials", || {
            world.state.lock().unwrap().dialling == 0
        });
        assert_eq!(ask(port).unwrap(), b"pong", "and once it is ready");
    });
}

#[test]
fn past_the_bound_and_after_an_exit_they_read_an_end_by_either_road() {
    on_both_roads("ends", |world, engine| {
        listens(world, Duration::from_secs(60));
        let port = free_port();
        let within = [(READY_WITHIN, "500ms")];
        started(engine, spec("late", port, Sleep::Never, &within));
        assert_eq!(ask(port).unwrap(), b"", "an end and not a reset");

        let port = free_port();
        let id = started(engine, spec("crash", port, Sleep::Never, &[]));
        let waits = std::thread::spawn(move || ask(port));
        eventually("it waits", || !engine.holds.waiting(&id).is_empty());
        let began = Instant::now();
        world.exit(&id, 1);
        assert_eq!(joined(waits, "it is let go").unwrap(), b"");
        assert!(began.elapsed() < Duration::from_secs(5), "not at the bound");
    });
}

/// More clients than may wait: the rest read an end at once, and the log says so in one line.
#[test]
fn no_more_than_so_many_wait_and_the_log_says_so_once() {
    on_both_roads("many", |world, engine| {
        listens(world, MS(4_000));
        let port = free_port();
        let id = started(engine, spec("busy", port, Sleep::Never, &[]));
        let held: Vec<_> = (0..64).map(|_| client(port)).collect();
        eventually("as many wait as may", || engine.holds.count(&id) == 64);
        for _ in 0..10 {
            let began = Instant::now();
            assert_eq!(end_of(client(port)).unwrap(), b"", "closed cleanly");
            assert!(began.elapsed() < MS(1_500), "at once");
            // One whose request comes just after it was refused, as most do.
            let mut sends = client(port);
            std::thread::sleep(MS(20));
            sends.write_all(b"ping").unwrap();
            std::thread::sleep(MS(20));
            assert_eq!(end_of(sends).unwrap(), b"", "an end, and no reset");
        }
        let line = "doze: 64 connections wait for this container to be ready: more are closed until it is\n";
        assert_eq!(log_text(engine, &id), line);
        for mut one in held {
            one.write_all(b"ping").unwrap();
            assert_eq!(
                end_of(one).unwrap(),
                b"pong",
                "those that waited are carried"
            );
        }
        assert!(world.state.lock().unwrap().dialling_most <= 64);
    });
}

/// A client that has gone gives its place back at once; one that sent its request and is done writing is still
/// answered.
#[test]
fn a_client_that_leaves_gives_its_place_back() {
    on_both_roads("leaves", |world, engine| {
        listens(world, Duration::from_secs(60));
        let port = free_port();
        let id = started(engine, spec("pg", port, Sleep::Never, &[]));
        let gone: Vec<_> = (0..64).map(|_| client(port)).collect();
        eventually("they wait", || engine.holds.count(&id) == 64);
        drop(gone);
        eventually("their places are free", || engine.holds.count(&id) == 0);
        eventually("nothing dials for them", || {
            world.state.lock().unwrap().dialling == 0
        });
        let mut half = client(port);
        half.write_all(b"ping").unwrap();
        half.shutdown(Shutdown::Write).unwrap();
        std::thread::sleep(MS(600));
        assert_eq!(engine.holds.count(&id), 1, "it still waits");
        listens(world, Duration::ZERO);
        assert_eq!(end_of(half).unwrap(), b"pong", "it only stopped writing");
        assert_eq!(log_text(engine, &id), "", "nobody was turned away");
    });
}

/// A program on the container's loopback alone is never reached: its clients are let go after a moment and told why in
/// the log, once, and later ones are not held; when it opens its port after all, they are carried.
#[test]
fn a_port_on_the_loopback_alone_holds_nobody_for_long() {
    on_both_roads("loopback", |world, engine| {
        listens(world, Duration::ZERO);
        let heard = |open: &[u16], loopback: &[u16]| {
            let mut state = world.state.lock().unwrap();
            state.listening = Some(open.to_vec());
            state.loopback = Some(loopback.to_vec());
        };
        heard(&[], &[5432]);
        let port = free_port();
        let id = started(engine, spec("dev", port, Sleep::Never, &[]));
        let began = Instant::now();
        let clients: Vec<_> = (0..3)
            .map(|_| std::thread::spawn(move || ask(port)))
            .collect();
        for client in clients {
            assert_eq!(joined(client, "it is let go").unwrap(), b"");
        }
        let took = began.elapsed();
        assert!((MS(4_500)..MS(10_000)).contains(&took), "{took:?}");
        let again = Instant::now();
        assert_eq!(ask(port).unwrap(), b"");
        assert!(again.elapsed() < MS(1_000), "not held");
        let line = "doze: port 5432 listens on the container's loopback alone, where no connection from outside reaches it: have the program listen on 0.0.0.0\n";
        assert_eq!(log_text(engine, &id), line);
        heard(&[5432], &[5432]);
        eventually("the open port is heard", || {
            let agent = engine.lock().agent.clone().unwrap();
            engine.look_listening(&*agent, std::slice::from_ref(&id), true);
            is(engine, &id, ReadyState::Ready)
        });
        assert_eq!(ask(port).unwrap(), b"pong");
    });
}

/// The same while a named probe is what they wait for: no dial is made yet, and the wait still ends.
#[test]
fn a_client_that_leaves_while_the_probe_is_waited_for_gives_its_place_back() {
    on_both_roads("probe", |world, engine| {
        listens(world, Duration::ZERO);
        let port = free_port();
        let id = started(
            engine,
            spec("pg", port, Sleep::Never, &[(READY, "log:ready")]),
        );
        let gone = client(port);
        let stays = std::thread::spawn(move || ask(port));
        eventually("they wait", || engine.holds.count(&id) == 2);
        drop(gone);
        eventually("its place is free", || engine.holds.count(&id) == 1);
        assert_eq!(world.state.lock().unwrap().dialling_most, 0);
        eventually("its stream is carried", || {
            !world.state.lock().unwrap().streams.is_empty()
        });
        world.output(&id, 1, b"ready\n");
        assert_eq!(joined(stays, "the other one").unwrap(), b"pong");
        assert!(is(engine, &id, ReadyState::Ready));
    });
}

/// A run that ends is not the next one's: its client reads an end, and one that comes to the run the restart policy
/// began waits for that, and is carried.
#[test]
fn a_restart_by_policy_lets_go_of_the_clients_of_the_run_before() {
    on_both_roads("restarts", |world, engine| {
        listens(world, MS(1_500));
        let port = free_port();
        let mut asked = spec("crash", port, Sleep::Never, &[]);
        asked.request.restart = RestartPolicy::Always;
        let id = started(engine, asked);
        let first = std::thread::spawn(move || ask(port));
        eventually("it waits", || !engine.holds.waiting(&id).is_empty());
        let generation = |engine: &Engine<SimFs>| engine.lock().runtime[&id].generation;
        let before = generation(engine);
        world.exit(&id, 1);
        assert_eq!(joined(first, "it is let go").unwrap(), b"");
        eventually("it is started again", || {
            generation(engine) > before && is(engine, &id, ReadyState::Starting)
        });
        let next = std::thread::spawn(move || ask(port));
        assert_eq!(joined(next, "the next one").unwrap(), b"pong");
        assert_eq!(engine.holds.count(&id), 0);
    });
}

/// A datagram to a container that has not bound its port yet is kept until it has, and answered; one whose container
/// ends first is dropped, and nothing waits on.
#[test]
fn a_datagram_waits_for_the_port_and_no_longer_than_its_container() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    let dns = |name: &str, after: Duration| {
        listens(&world, after);
        world.state.lock().unwrap().listening = Some(vec![53]);
        let port = free_port();
        let published = format!("127.0.0.1:{port}:53/udp");
        let id = on(&engine, name, NetworkMode::Bridge, &published, Sleep::Never);
        let client = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        client.send_to(b"one", ("127.0.0.1", port)).unwrap();
        (id, port, client)
    };
    let (_, _, client) = dns("dns", MS(700));
    let (began, mut buf) = (Instant::now(), [0u8; 64]);
    let n = client.recv(&mut buf).unwrap();
    assert_eq!(&buf[..n], b"echo:one");
    assert!(began.elapsed() > MS(400), "it waited for the port");

    let (id, port, _client) = dns("never", Duration::from_secs(60));
    eventually("it waits", || world.state.lock().unwrap().dialling == 1);
    world.exit(&id, 1);
    eventually("nothing dials", || {
        world.state.lock().unwrap().dialling == 0
    });
    eventually("the port is given back", || {
        std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok()
    });
}
