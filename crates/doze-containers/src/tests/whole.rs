//! The whole wait of a sleeper's wake and its parts, on an injected clock: a wake of the VM takes 431 ms and a
//! container's start 271 ms, exactly, so the figures a client is sent are asserted to the millisecond.
//! Storyboard cli-08: `woke in 702 ms for a connection to :5432 · engine 431 ms, pg 271 ms`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::control::{EventKind, WakeView};
use doze_fs::sim::SimFs;

use super::net::up;
use super::ports::{PORTS, ask, free_port};
use super::waking::sleeper;
use crate::control::event_of;
use crate::engine::{CONTAINER, ENGINE, Engine, Trigger};
use crate::testkit::World;

const VM_MS: u64 = 431;
const START_MS: u64 = 271;

/// The engine's clock from here on: it stands still except that each boot of the fake VM moves it 431 ms and
/// each `start` the fake agent is asked moves it 271 ms.
pub(super) fn timed(engine: &Engine<SimFs>, world: &Arc<World>) {
    let (base, world) = (Instant::now(), Arc::clone(world));
    engine.clock.inject(move || {
        let state = world.state.lock().unwrap();
        let starts = state.calls.iter().filter(|c| *c == "start").count() as u64;
        base + Duration::from_millis(VM_MS * u64::from(state.boots) + START_MS * starts)
    });
}

/// The wakes sent since the last look, as a client of the control protocol reads them, with the container each
/// names.
fn sent(
    engine: &Arc<Engine<SimFs>>,
    live: &std::sync::mpsc::Receiver<Arc<crate::state::Happening>>,
) -> Vec<(Option<String>, WakeView)> {
    live.try_iter()
        .filter_map(|h| {
            let event = event_of(engine, &h)?;
            match event.kind {
                EventKind::Wake {
                    cause,
                    took_ms,
                    stages,
                    container,
                    client,
                } => Some((
                    container,
                    WakeView {
                        cause,
                        took_ms,
                        stages,
                        at_ms: event.at_ms,
                        client,
                    },
                )),
                _ => None,
            }
        })
        .collect()
}

fn part(wake: &WakeView, name: &str) -> Option<u64> {
    wake.stages
        .iter()
        .find(|(stage, _)| stage == name)
        .map(|(_, ms)| *ms)
}

fn names(wake: &WakeView) -> Vec<&str> {
    wake.stages.iter().map(|(n, _)| n.as_str()).collect()
}

#[test]
fn a_connection_to_a_sleeper_in_a_sleeping_vm_is_the_whole_wait_and_its_two_parts() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    timed(&engine, &world);
    let port = free_port();
    let id = sleeper(&engine, &world, "pg", &format!("127.0.0.1:{port}:80"));
    engine.stop_engine().unwrap();
    let (_, live) = engine.subscribe(None);

    assert_eq!(ask(port).unwrap(), b"pong");

    let short = &id[..12];
    let wakes = sent(&engine, &live);
    let [(None, of_vm), (Some(woken), whole)] = wakes.as_slice() else {
        panic!("the VM's wake, then the container's: {wakes:?}");
    };
    assert_eq!(woken, &id);
    // The VM's own wake, as before: what the engine's part is taken from.
    assert_eq!(
        (of_vm.cause.clone(), of_vm.took_ms),
        (format!("published port {port} of {short}"), VM_MS)
    );
    // The container's wake is the whole wait the connection had, and its parts add up to it.
    assert_eq!(
        (whole.cause.clone(), whole.took_ms),
        (format!("published port {port}"), 702)
    );
    assert_eq!(part(whole, ENGINE), Some(431));
    assert_eq!(part(whole, CONTAINER), Some(271));
    // `engine` first with the VM's own stages after it, then `container` with the start's.
    let names = names(whole);
    let at = |name: &str| names.iter().position(|n| *n == name).unwrap();
    assert_eq!(at(ENGINE), 0);
    assert_eq!(
        names[1..at(CONTAINER)],
        of_vm
            .stages
            .iter()
            .map(|(n, _)| n.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(names.last(), Some(&"process started"));
    assert_eq!(
        whole.stages[1],
        ("helper started, sockets bound".to_owned(), 431)
    );
    assert_eq!(whole.stages.last().unwrap().1, 271);

    // One event, one figure: `engine.status` and the container's view say the same wake, and the engine's names
    // the container as the VM's cause does.
    let of_engine = engine
        .engine_view()
        .last_wake
        .expect("the engine's last wake");
    let of_container = engine
        .view(&engine.inspect(&id).unwrap())
        .last_wake
        .expect("the container's last wake");
    assert_eq!(of_container.took_ms, 702);
    assert_eq!(of_engine.took_ms, of_container.took_ms);
    assert_eq!(of_engine.stages, of_container.stages);
    assert_eq!(of_engine.at_ms, of_container.at_ms);
    assert_eq!(of_engine.cause, format!("published port {port} of {short}"));
    assert_eq!(of_container.stages, whole.stages);
    // What a wake of the VM costs on this machine is still the VM's alone.
    assert_eq!(engine.engine_view().wakes_in_ms, Some(VM_MS));
}

#[test]
fn a_sleeper_woken_in_a_vm_that_is_awake_has_no_engine_part() {
    let (_, world, engine) = up();
    timed(&engine, &world);
    let id = sleeper(&engine, &world, "pg", "");
    let before = engine
        .engine_view()
        .last_wake
        .expect("the VM woke for its first start");
    assert_eq!(before.took_ms, VM_MS);
    let (_, live) = engine.subscribe(None);

    engine.rouse(&id, Trigger::Start).unwrap();

    let wakes = sent(&engine, &live);
    let [(Some(woken), whole)] = wakes.as_slice() else {
        panic!("the container's wake alone: {wakes:?}");
    };
    assert_eq!(woken, &id);
    assert_eq!((whole.cause.as_str(), whole.took_ms), ("start", START_MS));
    assert_eq!(
        part(whole, ENGINE),
        None,
        "the VM was awake: no engine part"
    );
    assert_eq!(part(whole, CONTAINER), Some(START_MS));
    assert_eq!(names(whole).first(), Some(&CONTAINER));
    let of_container = engine.view(&engine.inspect(&id).unwrap()).last_wake;
    assert_eq!(
        of_container.map(|w| (w.took_ms, w.stages)),
        Some((START_MS, whole.stages.clone()))
    );
    // The engine's last wake is still the VM's own: this wake was not one of the VM.
    assert_eq!(engine.engine_view().last_wake, Some(before));
}
