//! The `disk-full` and `disk-nearly-full` notices, from the agent's `disk` events.

use doze_containers_proto::guest::Event;

use super::life::{made, up};
use crate::engine::needs::disk::low_under;
use crate::engine::needs::{DISK_FULL, DISK_NEARLY_FULL};
use crate::testkit::eventually;

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

fn level(full: bool, disk_bytes: u64, disk_free_bytes: u64) -> Event {
    Event::Disk {
        full,
        disk_bytes,
        disk_free_bytes,
    }
}

#[test]
fn asking_what_a_clean_would_remove_does_not_wait_for_a_pull() {
    let (_, _, engine) = up();
    let pull = engine.writing();
    let (tx, rx) = std::sync::mpsc::channel();
    let asking = engine.clone();
    std::thread::spawn(move || tx.send(asking.reclaim_disk(true, true).map(|r| r.dry_run)));
    let answered = rx.recv_timeout(crate::testkit::PATIENCE);
    drop(pull);
    assert_eq!(answered.expect("it waited for the pull"), Ok(true));
}

#[test]
fn the_engines_mark_is_the_agents() {
    for fs in [0, 87 * MIB, 2 * GIB, 64 * GIB, 96 * GIB, 1 << 40] {
        assert_eq!(low_under(fs), doze_guest::diskgrow::low_under(fs), "{fs}");
    }
}

#[test]
fn nearly_full_then_full_then_room_each_said_once_and_taken_back() {
    let (_, world, engine) = up();
    // The VM is up: the fake agent has an engine to tell.
    let _ = made(&engine, "db", doze_runspec::RestartPolicy::No);
    engine.start("db").unwrap();
    let kinds = || engine.needs().iter().map(|n| n.kind).collect::<Vec<_>>();
    world.event(level(false, 96 * GIB, GIB));
    eventually("nearly full", || kinds() == [DISK_NEARLY_FULL]);
    let need = engine.needs().remove(0);
    assert_eq!(
        need.fault.message,
        "The containers' disk is nearly full: 1 GiB free of 96 GiB, and it cannot grow until the engine wakes again"
    );
    assert!(
        need.fault
            .hint
            .as_deref()
            .unwrap()
            .contains("docker system prune")
    );
    assert_eq!(need.details["free_bytes"], GIB.to_string());
    assert_eq!(need.subject, "");
    world.event(level(true, 96 * GIB, 10 * MIB));
    eventually("full, and nearly full taken back", || {
        kinds() == [DISK_FULL]
    });
    assert_eq!(
        engine.needs()[0].fault.message,
        "The containers' disk is full: 10 MiB free of 96 GiB"
    );
    // Room again, but under the nearly-full mark: nearly full again.
    world.event(level(false, 96 * GIB, 100 * MIB));
    eventually("nearly full again", || kinds() == [DISK_NEARLY_FULL]);
    world.event(level(false, 96 * GIB, 20 * GIB));
    eventually("room: nothing", || kinds().is_empty());
}

/// A flush that the drive refused is a notice until another VM starts: nothing makes sure of what it lost.
#[test]
fn a_full_flush_that_failed_is_said_until_the_next_vm() {
    use crate::engine::needs::FLUSH_FAILED;
    let (_, world, engine) = up();
    let _ = made(&engine, "db", doze_runspec::RestartPolicy::No);
    engine.start("db").unwrap();
    let fail = world.state.lock().unwrap().at_failed_flush.take().unwrap();
    assert!(engine.needs().is_empty());
    fail("Input/output error".into());
    let needs = engine.needs();
    assert_eq!(needs[0].kind, FLUSH_FAILED);
    assert!(needs[0].fault.message.contains("Input/output error"));
    engine.stop("db", None).unwrap();
    engine.stop_vm("test".into()).unwrap();
    engine.start("db").unwrap();
    assert!(engine.needs().is_empty(), "{:?}", engine.needs());
}
