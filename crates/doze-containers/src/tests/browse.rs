//! A container's files as a person browses them: never a wake unless asked, the VM held while the agent reads, and
//! a container that is not running is read without starting it.

use std::sync::Arc;

use doze_containers_proto::ErrorCode;
use doze_containers_proto::files::ASLEEP;
use doze_containers_proto::guest::ChangeKind;
use doze_fs::sim::SimFs;
use doze_runspec::RestartPolicy;

use super::life::{made, up};
use crate::engine::Engine;
use crate::testkit::World;

fn boots(world: &Arc<World>) -> u32 {
    world.state.lock().unwrap().boots
}

fn with_files(world: &Arc<World>) {
    world.state.lock().unwrap().writable = vec![
        ("/etc".into(), ChangeKind::Modified, None),
        (
            "/etc/motd".into(),
            ChangeKind::Added,
            Some(b"hello".to_vec()),
        ),
    ];
}

fn awake() -> (Arc<World>, Arc<Engine<SimFs>>, String) {
    let (_, world, engine) = up();
    let id = made(&engine, "still", RestartPolicy::No);
    engine.agent().unwrap();
    with_files(&world);
    (world, engine, id)
}

#[test]
fn an_awake_vm_lists_and_reads_a_container_never_started_without_starting_it() {
    let (world, engine, id) = awake();
    let listing = engine.browse_dir("still", "/etc", None, false).unwrap();
    assert_eq!(listing.entries.len(), 1);
    assert_eq!(listing.entries[0].name, "motd");
    let chunk = engine
        .browse_read("still", "/etc/motd", (1, 3), false)
        .unwrap();
    assert_eq!((chunk.bytes.as_slice(), chunk.size), (&b"ell"[..], 5));
    assert_eq!(boots(&world), 1);
    assert_eq!(
        engine.inspect(&id).unwrap().phase,
        crate::state::Phase::Created,
        "not started"
    );
    assert!(!engine.in_use(), "the hold went with the answer");
}

#[test]
fn a_sleeping_vm_is_not_woken_to_browse_unless_asked() {
    let (world, engine, _) = awake();
    engine.stop_engine().unwrap();
    let before = boots(&world);
    let refused = engine.browse_dir("still", "/", None, false).unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(refused.message.starts_with(ASLEEP), "{}", refused.message);
    assert!(
        refused.message.ends_with("the files of still"),
        "{}",
        refused.message
    );
    let refused = engine
        .browse_read("still", "/etc/motd", (0, 5), false)
        .unwrap_err();
    assert!(refused.message.starts_with(ASLEEP));
    assert_eq!(boots(&world), before, "nothing booted for a look");
    with_files(&world);
    engine.browse_dir("still", "/etc", None, true).unwrap();
    assert_eq!(boots(&world), before + 1, "a wake that was asked for");
}

#[test]
fn a_path_that_is_not_there_is_named_with_the_container_as_given() {
    let (_, engine, _) = awake();
    let missing = engine
        .browse_read("still", "/nope", (0, 5), false)
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
    let unknown = engine.browse_dir("nobody", "/", None, false).unwrap_err();
    assert_eq!(unknown.code, ErrorCode::NotFound);
}
