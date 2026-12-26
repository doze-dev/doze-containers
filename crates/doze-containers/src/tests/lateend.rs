//! The end of a container's old run is told late, or takes long, and its next run has begun or is about to: nothing of
//! the old end touches the new run.

use std::sync::Arc;
use std::time::Duration;

use doze_containers_proto::StreamTicket;
use doze_containers_proto::control::Sleep;
use doze_runspec::NetworkMode;

use super::net::{on, up};
use super::ports::{PORTS, free_port};
use super::waking::sleeper;
use crate::state::Phase;
use crate::testkit::joined;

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
    let began = std::time::Instant::now();
    engine.stop(&id, Some(1)).unwrap();
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
    engine.start(&id).unwrap();
    let hub = engine.hub(&id);
    let (runs, next) = (hub.runs(), hub.subscribe());
    drop(unread);
    std::thread::sleep(A_WHILE);
    assert_eq!(hub.runs(), runs, "the next run goes on");
    world.output(&id, 1, b"hello");
    let first = next.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(first.ends_with(b"hello"), "{first:?}");
}
