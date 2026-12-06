//! No warm window at all (`--warm-secs 0`, or the Mac's memory pressure at "critical"): the policy says `Stop`
//! in the very call that lets the last hold go, or that says the VM is up. Whoever makes that call must not drop
//! the answer: before, an exit, an exec's end and a wake nothing waited on left the policy "stopping" with the VM
//! up for good.

use std::sync::Arc;

use doze_containers_policy::Pressure;
use doze_containers_proto::control::{Exec, VmPhase};
use doze_fs::sim::SimFs;
use doze_runspec::RestartPolicy;

use super::life::{made, up};
use crate::engine::Engine;
use crate::testkit::{IMAGE, World, config, engine, eventually};

fn no_window() -> (Arc<World>, Arc<Engine<SimFs>>) {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut settings = config();
    settings.warm_ms = 0;
    let engine = engine(&fs, &world, settings);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    (world, engine)
}

/// The VM is down, was stopped exactly once, and the engine says "asleep" (not "stopping").
fn asleep(engine: &Arc<Engine<SimFs>>, world: &Arc<World>) {
    eventually("the VM stops", || !world.state.lock().unwrap().vm_up);
    eventually("the engine says asleep", || {
        engine.engine_view().vm == VmPhase::Asleep
    });
    assert_eq!(world.state.lock().unwrap().stops, 1);
    assert!(!engine.in_use());
}

#[test]
fn with_no_warm_window_the_vm_stops_when_its_last_container_exits() {
    let (world, engine) = no_window();
    let id = made(&engine, "last", RestartPolicy::No);
    engine.start(&id).unwrap();
    world.exit(&id, 0);
    asleep(&engine, &world);
    // And the next start boots another: the policy was not left "stopping".
    engine.start(&id).unwrap();
    assert_eq!(world.state.lock().unwrap().boots, 2);
    assert_eq!(engine.engine_view().vm, VmPhase::Awake);
}

#[test]
fn under_critical_memory_pressure_the_vm_stops_when_its_last_container_exits() {
    let (_, world, engine) = up();
    let id = made(&engine, "pressed", RestartPolicy::No);
    engine.start(&id).unwrap();
    engine.host_pressure(Pressure::Critical);
    assert!(world.state.lock().unwrap().vm_up, "held: it stays");
    world.exit(&id, 0);
    asleep(&engine, &world);
}

#[test]
fn with_no_warm_window_the_vm_stops_when_the_last_exec_ends() {
    let (world, engine) = no_window();
    let id = made(&engine, "shell", RestartPolicy::No);
    engine.start(&id).unwrap();
    let exec = shell_in(&engine, &id);
    let ticket = engine.exec_ticket(&exec).unwrap();
    // The container's own process ends first: the exec is then the VM's last hold.
    world.exit(&id, 0);
    eventually("the container's exit is recorded", || {
        engine.inspect(&id).unwrap().phase == crate::state::Phase::Exited
    });
    assert!(world.state.lock().unwrap().vm_up, "the exec holds it");
    engine.exited(&id, Some(&ticket), 0, false);
    asleep(&engine, &world);
}

#[test]
fn with_no_warm_window_a_wake_nothing_holds_ends_asleep_not_stopping() {
    let (world, engine) = no_window();
    engine.wake().unwrap();
    asleep(&engine, &world);
}

fn shell_in(engine: &Arc<Engine<SimFs>>, id: &str) -> String {
    let exec = engine
        .exec_create(Exec {
            container: id.to_owned(),
            argv: vec!["sh".into()],
            env: Vec::new(),
            user: None,
            working_dir: None,
            tty: false,
        })
        .unwrap();
    drop(engine.exec_start(&exec).unwrap());
    exec
}

/// The same family: the VM died, and the policy's `stopped` answered "start it again" for the holds of what
/// died with it. Nothing boots a VM on that answer, so the engine read "waking" until the next request.
#[test]
fn a_vm_that_dies_under_a_container_reads_asleep_with_the_problem_not_waking() {
    let (_, world, engine) = up();
    let id = made(&engine, "lost", RestartPolicy::No);
    engine.start(&id).unwrap();
    world.crash();
    eventually("the container's exit is recorded", || {
        engine.inspect(&id).unwrap().phase == crate::state::Phase::Exited
    });
    let view = engine.engine_view();
    assert_eq!(view.vm, VmPhase::Asleep);
    assert_eq!(
        view.problem.map(|p| p.message).as_deref(),
        Some("the VM stopped unexpectedly")
    );
    assert!(!engine.in_use(), "what held it went with it");
}

/// An exec that ran in a VM that died has no agent left to report its exit: it kept its hold, and the next VM
/// never slept.
#[test]
fn an_exec_lost_with_its_vm_lets_go_of_the_vm() {
    let (_, world, engine) = up();
    let id = made(&engine, "lost-shell", RestartPolicy::No);
    engine.start(&id).unwrap();
    let exec = shell_in(&engine, &id);
    world.crash();
    eventually("nothing holds the VM", || !engine.in_use());
    let ended = engine.exec_inspect(&exec).unwrap();
    assert_eq!((ended.running, ended.exit_code), (false, Some(255)));
}
