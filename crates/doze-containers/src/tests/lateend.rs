//! The end of a container's old run is told late, or takes long, and its next run has begun or is about to: nothing of
//! the old end touches the new run.

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use doze_containers_proto::StreamTicket;
use doze_containers_proto::control::Sleep;
use doze_fs::sim::SimFs;
use doze_runspec::{NetworkMode, RestartPolicy};

use super::life::log_text;
use super::net::{on, up};
use super::ports::{PORTS, free_port};
use super::waking::sleeper;
use crate::engine::Engine;
use crate::engine::Trigger;
use crate::engine::hub::Output;
use crate::state::Phase;
use crate::streams::{LogOptions, send_logs};
use crate::testkit::{World, eventually, joined, within};

/// Long enough for a thread to have gone on, had nothing held it.
const A_WHILE: Duration = Duration::from_millis(100);

/// A container that went to sleep is started while its old run's network is still being let go of.
#[test]
fn a_start_waits_until_the_last_run_has_left_the_network() {
    let _ports = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    let id = sleeper(&engine, &world, "db", &format!("{}:5432", free_port()));
    // Its own exit takes its mark away last, and would take the one that is set here.
    eventually("its exit is through", || {
        !engine.lock().ports_closing.contains(&id)
    });
    engine.lock().ports_closing.insert(id.clone());
    let (starting, name) = (Arc::clone(&engine), id.clone());
    let start = std::thread::spawn(move || starting.start(&name).map(|_| ()));
    std::thread::sleep(A_WHILE);
    // The rest of the old run's exit.
    engine.net_leave(&id);
    engine.lock().ports_closing.remove(&id);
    engine.changed.notify_all();
    joined(start, "the start").unwrap();
    let inner = engine.lock();
    let net = &inner.store.net.state;
    assert_eq!(net.endpoints_of(&id).len(), 1, "the new run's address");
    assert!(
        net.published.iter().any(|p| p.container == id),
        "the new run's published port"
    );
}

/// The process's exit is told, and waits for its last output; meanwhile the VM goes away, which ends the run too, and
/// the container is started again. The exit that waited is the old run's.
#[test]
fn an_exit_that_waited_for_its_output_does_not_end_the_next_run() {
    let (_, _, engine) = up();
    let id = on(&engine, "db", NetworkMode::Bridge, "", Sleep::Never);
    let ticket = engine.inspect(&id).unwrap().ticket.unwrap();
    let (telling, name) = (Arc::clone(&engine), id.clone());
    let late = std::thread::spawn(move || {
        telling.exited(&name, Some(&StreamTicket(ticket)), 0, false);
    });
    std::thread::sleep(A_WHILE);
    assert_eq!(
        engine.inspect(&id).unwrap().phase,
        Phase::Running,
        "it waits"
    );
    engine.exited(&id, None, 255, false);
    engine.start(&id).unwrap();
    engine.hub(&id).end();
    joined(late, "the late exit");
    assert_eq!(engine.inspect(&id).unwrap().phase, Phase::Running);
    let inner = engine.lock();
    assert!(inner.runtime[&id].ticket.is_some(), "the new run's process");
    assert_eq!(inner.store.net.state.endpoints_of(&id).len(), 1);
}

/// Something of the last run is still ending when the next one starts: the start waits for it, whoever asks for it. A
/// restart failed with it, and a restart policy gave the container up for good.
#[test]
fn a_start_waits_for_the_last_runs_processes_to_end() {
    let (_, world, engine) = up();
    let id = super::life::made(&engine, "api", RestartPolicy::Always);
    engine.start(&id).unwrap();
    let starts = || world.state.lock().unwrap().started.len();
    let refuse = || world.state.lock().unwrap().refuses_start = 3;
    refuse();
    engine.restart(&id, None).unwrap();
    assert_eq!(starts(), 2, "a restart");
    refuse();
    world.exit(&id, 1);
    eventually("its policy starts it", || starts() == 3);
    eventually("and it runs", || {
        engine.inspect(&id).unwrap().phase == Phase::Running
    });
    engine.sleep_now(&id).unwrap();
    refuse();
    engine.rouse(&id, Trigger::Start).unwrap();
    assert_eq!(starts(), 4, "a wake");
}

/// A client attached to a container that prints without end reads nothing of it. The container stops all the same, and
/// what comes of that client later is not the next run's.
#[test]
fn a_client_that_does_not_read_neither_keeps_its_container_from_stopping_nor_ends_the_next_run() {
    let (_, world, engine) = up();
    let id = on(&engine, "loud", NetworkMode::Bridge, "", Sleep::Never);
    let unread = engine.hub(&id).subscribe();
    for _ in 0..400 {
        world.output(&id, 1, b"more");
    }
    let follower = following(&engine, &id);
    let began = std::time::Instant::now();
    engine.stop(&id, Some(1)).unwrap();
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
    // The client is there still: whoever follows the log is told of the end all the same.
    let followed = joined(follower, "the follower of the stopped container");
    assert_eq!(followed, "more".repeat(400));
    next_run_is_its_own(&world, &engine, &id, unread, "more");
}

/// The same of a process that ends by itself, which nobody asked to: a restart policy, or a client's start, runs the next
/// one while the client has still not read. Nothing it printed is lost, to that client neither.
#[test]
fn a_client_that_does_not_read_does_not_join_its_run_to_the_next_when_the_process_ends_by_itself() {
    let (_, world, engine) = up();
    let id = on(&engine, "loud", NetworkMode::Bridge, "", Sleep::Never);
    let unread = engine.hub(&id).subscribe();
    for _ in 0..400 {
        world.output(&id, 1, b"more");
    }
    let began = std::time::Instant::now();
    world.exit(&id, 0);
    eventually("the exit is recorded", || {
        engine.inspect(&id).unwrap().phase == Phase::Exited
    });
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "it waits for no client: {:?}",
        began.elapsed()
    );
    next_run_is_its_own(&world, &engine, &id, unread, "more");
}

/// The end of a run's stream may be lost, and its thread come back when the next runs: what it brings is not the next
/// run's, in the log neither, and its end does not end the next run's log.
#[test]
fn what_comes_late_of_a_run_that_is_over_is_not_taken_for_the_next_runs() {
    let (_, world, engine) = up();
    let id = on(&engine, "db", NetworkMode::Bridge, "", Sleep::Never);
    let ticket = engine.inspect(&id).unwrap().ticket.unwrap();
    world.output(&id, 1, b"first\n");
    eventually("it is in the log", || log_text(&engine, &id) == "first\n");
    let old = world.state.lock().unwrap().streams.remove(&ticket).unwrap();
    // Its VM has gone, and nothing ends the stream.
    engine.exited(&id, None, 255, false);
    engine.start(&id).unwrap();
    let follower = following(&engine, &id);
    let next = engine.hub(&id).subscribe();
    // Docker's frame: standard output, six bytes.
    let _ = (&old).write_all(b"\x01\0\0\0\0\0\0\x06stale\n");
    drop(old);
    std::thread::sleep(A_WHILE);
    assert!(!follower.is_finished(), "the next run's log is live");
    world.output(&id, 1, b"second\n");
    let got = next.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(got.ends_with(b"second\n"), "{got:?}");
    world.exit(&id, 0);
    assert_eq!(joined(follower, "the follower"), "first\nsecond\n");
}

/// `docker logs -f` of a container: what it was sent, once it ends.
fn following(engine: &Arc<Engine<SimFs>>, id: &str) -> std::thread::JoinHandle<String> {
    let (engine, id) = (Arc::clone(engine), id.to_owned());
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let options = LogOptions {
            follow: true,
            framed: false,
            ..LogOptions::default()
        };
        send_logs(&engine, &id, &options, &mut out, &|| false).unwrap();
        String::from_utf8(out).unwrap()
    })
}

/// The container starts again beside `unread`, a client of its last run that has read nothing of the 400 pieces it
/// printed. That client finds them all and then the end, and its leaving ends neither the next run's clients nor its log.
fn next_run_is_its_own(
    world: &Arc<World>,
    engine: &Arc<Engine<SimFs>>,
    id: &str,
    unread: Output,
    piece: &str,
) {
    assert_eq!(
        log_text(engine, id),
        piece.repeat(400),
        "the last run's log"
    );
    engine.start(id).unwrap();
    let next = engine.hub(id).subscribe();
    let follower = following(engine, id);
    world.output(id, 1, b"hello");
    let first = next.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(first.ends_with(b"hello"), "{first:?}");
    let read = within("the last run's client", move || unread.collect::<Vec<_>>());
    assert_eq!(read.len(), 400);
    assert!(read.iter().all(|p| p.ends_with(piece.as_bytes())));
    std::thread::sleep(A_WHILE);
    assert!(!follower.is_finished(), "the next run's log is live");
    world.output(id, 1, b" again");
    let more = next.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(more.ends_with(b" again"), "{more:?}");
    world.exit(id, 0);
    let followed = joined(follower, "the follower of the next run");
    assert_eq!(followed, piece.repeat(400) + "hello again");
}
