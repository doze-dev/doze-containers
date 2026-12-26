//! A process that was killed and takes longer to die than anyone waits for it (it waits for a disk): what was decided
//! meanwhile holds, and its late exit neither undoes it nor lets go of the VM a second time.

use std::sync::Arc;
use std::time::Duration;

use doze_containers_proto::control::Sleep;
use doze_fs::sim::SimFs;

use super::life::up;
use super::ports::{PORTS, free_port};
use super::ready::{spec, started};
use crate::engine::{Engine, Trigger};
use crate::state::Phase;
use crate::testkit::{World, eventually, joined};

/// A container whose process does not die when it is killed, and another that runs beside it.
fn dying(port: u16) -> (Arc<World>, Arc<Engine<SimFs>>, String) {
    let (_, world, engine) = up();
    let id = started(&engine, spec("pg", port, Sleep::After(3600), &[]));
    started(&engine, spec("other", 0, Sleep::Never, &[]));
    world.state.lock().unwrap().dying.push(id.clone());
    assert_eq!(holds(&engine), 2);
    (world, engine, id)
}

fn holds(engine: &Engine<SimFs>) -> u32 {
    engine.lock().vm.holds()
}

fn exit_taken(engine: &Engine<SimFs>, id: &str) -> bool {
    let inner = engine.lock();
    inner.runtime[id].ticket.is_none() && !inner.ports_closing.contains(id)
}

/// Its late exit read as a crash: the container was down, its ports closed, and the next connection refused.
#[test]
fn a_sleep_whose_process_dies_late_is_a_sleep_once_it_has() {
    let _ports = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (world, engine, id) = dying(free_port());
    engine.sleep_now(&id).unwrap_err();
    assert!(engine.inspect(&id).unwrap().asleep, "it is on its way");
    // Its next use waits for the old process: two of one container would run on the same files.
    let (waking, name) = (Arc::clone(&engine), id.clone());
    let wake = std::thread::spawn(move || waking.rouse(&name, Trigger::Start));
    std::thread::sleep(Duration::from_millis(200));
    let starts = || {
        world
            .state
            .lock()
            .unwrap()
            .started
            .iter()
            .filter(|c| **c == id)
            .count()
    };
    assert_eq!(starts(), 1, "not beside the old one");
    world.exit(&id, 137);
    joined(wake, "the wake").unwrap();
    assert_eq!(starts(), 2);
    assert_eq!(holds(&engine), 2, "the two that run");
    // And with nobody waiting for it.
    engine.sleep_now(&id).unwrap_err();
    world.exit(&id, 137);
    eventually("the exit is taken", || exit_taken(&engine, &id));
    let record = engine.inspect(&id).unwrap();
    assert!(
        record.asleep && record.phase == Phase::Running,
        "{record:?}"
    );
    assert!(
        engine.lock().listeners.contains_key(&id),
        "its next connection wakes it"
    );
    assert_eq!(holds(&engine), 1, "the other alone");
}

#[test]
fn a_removed_container_lets_go_of_the_vm_once_however_late_its_process_dies() {
    let (world, engine, id) = dying(0);
    engine.remove(&id, true, false).unwrap();
    eventually("the other alone holds the VM", || holds(&engine) == 1);
    world.exit(&id, 137);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(holds(&engine), 1);
    engine.stop_engine().unwrap();
}

/// The same for one that was asleep on the record, and is stopped before its process has died.
#[test]
fn a_sleeper_stopped_before_its_process_has_died_lets_go_of_the_vm_once() {
    let (world, engine, id) = dying(0);
    engine.sleep_now(&id).unwrap_err();
    engine.stop(&id, None).unwrap();
    eventually("the other alone holds the VM", || holds(&engine) == 1);
    world.exit(&id, 137);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(holds(&engine), 1);
    assert_eq!(engine.inspect(&id).unwrap().phase, Phase::Exited);
}

/// Removed right after the VM died, before that is worked through: the process went with the VM, and nothing tells it.
#[test]
fn a_container_removed_as_its_vm_dies_lets_go_of_the_vm() {
    let (_, _, engine) = up();
    let id = started(&engine, spec("pg", 0, Sleep::Never, &[]));
    engine.lock().agent = None;
    engine.remove(&id, true, false).unwrap();
    engine.exited(&id, None, 255, false);
    assert_eq!(holds(&engine), 0);
}
