//! The end of the warm window against a start: the decision to stop the VM and a start in flight are one after
//! the other, never across each other. No test here waits for a race to happen: what stops the VM is done in the
//! middle of the agent's request (`State::at_call`) or of the helper's stop (`State::at_stop`).

use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::Duration;

use doze_containers_policy::Pressure;
use doze_fs::sim::SimFs;
use doze_runspec::RestartPolicy;

use super::life::{made, phase, up};
use crate::engine::Engine;
use crate::state::Phase;
use crate::testkit::{IMAGE, World, config, engine, eventually, joined};

/// What `the_vm_stops_after_its_warm_window_and_the_next_start_boots_it_again` met on a slow machine: the window
/// (40 ms there) ended between the boot and the process's start, the VM was stopped under the start, and the start
/// answered "unexpected EOF: the guest powered off". Here the window has ended, and its tick is run, while the
/// agent prepares the root.
#[test]
fn a_start_in_flight_holds_the_vm_past_the_end_of_its_warm_window() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut settings = config();
    settings.warm_ms = 1;
    let engine = engine(&fs, &world, settings);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let id = made(&engine, "slow", RestartPolicy::No);
    let ticking = Arc::clone(&engine);
    world.state.lock().unwrap().at_call = Some((
        "prepare",
        Box::new(move || {
            // The window is 1 ms from the boot, which is behind us: after this it is over, whatever the machine.
            std::thread::sleep(Duration::from_millis(5));
            ticking.vm_tick();
        }),
    ));
    engine
        .start(&id)
        .unwrap_or_else(|f| panic!("the start across the window's end: {}", f.message));
    held_through(&engine, &world, &id);
    // The hold is the process's now: its exit lets it go and the window, counted from there, ends.
    world.exit(&id, 0);
    eventually("the VM stops", || !world.state.lock().unwrap().vm_up);
}

/// The same under the Mac's memory pressure: "critical" stops an idle VM now, and a VM with a start in flight is
/// not idle.
#[test]
fn a_start_in_flight_holds_the_vm_under_critical_memory_pressure() {
    let (_, world, engine) = up();
    let id = made(&engine, "pressed", RestartPolicy::No);
    let pressed = Arc::clone(&engine);
    world.state.lock().unwrap().at_call = Some((
        "prepare",
        Box::new(move || pressed.host_pressure(Pressure::Critical)),
    ));
    engine
        .start(&id)
        .unwrap_or_else(|f| panic!("the start under pressure: {}", f.message));
    held_through(&engine, &world, &id);
}

fn held_through(engine: &Arc<Engine<SimFs>>, world: &Arc<World>, id: &str) {
    let state = world.state.lock().unwrap();
    assert!(state.vm_up, "the VM is up");
    assert_eq!(
        (state.boots, state.stops),
        (1, 0),
        "and is the one that was booted: nothing stopped it and nothing booted another"
    );
    drop(state);
    assert_eq!(phase(engine, id), Phase::Running);
    assert!(world.running().iter().any(|c| c == id));
}

/// The other order: the stop was decided first. A start that comes while the VM is going down waits for the stop
/// and boots a VM of its own; it is never given the agent of the VM that is going.
#[test]
fn a_start_that_meets_a_vm_going_down_waits_for_the_stop_and_boots_another() {
    let (_, world, engine) = up();
    let id = made(&engine, "late", RestartPolicy::No);
    engine.agent().unwrap();
    let (tx, rx) = channel();
    let (starting, name) = (Arc::clone(&engine), id.clone());
    world.state.lock().unwrap().at_stop = Some(Box::new(move || {
        let _ = tx.send(std::thread::spawn(move || starting.start(&name)));
    }));
    engine.stop_engine().unwrap();
    joined(rx.recv().unwrap(), "the start beside the stop")
        .unwrap_or_else(|f| panic!("the start beside the stop: {}", f.message));
    let state = world.state.lock().unwrap();
    assert!(state.vm_up, "the VM is up again");
    assert_eq!((state.boots, state.stops), (2, 1));
    drop(state);
    assert_eq!(phase(&engine, &id), Phase::Running);
}

/// A start that fails gives its hold back: the VM it woke is idle again, and sleeps when its window ends.
#[test]
fn a_start_that_fails_lets_go_of_the_vm() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut settings = config();
    settings.warm_ms = 40;
    let engine = engine(&fs, &world, settings);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let id = made(&engine, "refused", RestartPolicy::No);
    // The agent has no root for it when `start` comes: it refuses.
    let (forgetful, name) = (Arc::clone(&world), id.clone());
    world.state.lock().unwrap().at_call =
        Some(("start", Box::new(move || forgetful.forget(&name))));
    let refused = engine.start(&id).unwrap_err();
    assert_eq!(refused.message, "not prepared");
    assert!(!engine.in_use(), "nothing holds the VM");
    eventually("the VM stops", || !world.state.lock().unwrap().vm_up);
    assert_eq!(world.state.lock().unwrap().boots, 1);
}
