//! A `--rm` container's anonymous volumes are not written to `volumes.json`: postgres:16's `VOLUME` cost a
//! `docker run --rm` three flushes of about 8 ms (create, start, removal).

use std::sync::Arc;

use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, Mount};

use crate::engine::CreateSpec;
use crate::state::Phase;
use crate::state::Store;
use crate::testkit::{IMAGE, World, config, engine, eventually};

fn anonymous_volume(auto_remove: bool, name: &str) -> CreateSpec {
    CreateSpec {
        name: Some(name.to_owned()),
        image: IMAGE.to_owned(),
        auto_remove,
        request: ContainerRequest {
            mounts: vec![Mount::Volume {
                name: None,
                target: "/data".into(),
                read_only: false,
                nocopy: false,
                subpath: None,
            }],
            ..ContainerRequest::default()
        },
        ..CreateSpec::default()
    }
}

/// What a daemon starting now would find in `volumes.json`.
fn on_disk(fs: &SimFs) -> Vec<String> {
    let store = Store::open(fs.clone(), &config().state()).unwrap();
    store.volumes.keys().cloned().collect()
}

#[test]
fn a_removed_on_exit_containers_anonymous_volume_is_never_written_but_a_kept_ones_is() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();

    let brief = engine.create(anonymous_volume(true, "brief")).unwrap();
    let volume = brief.anonymous_volumes[0].clone();
    assert_eq!(engine.volumes().len(), 1, "the engine knows it");
    assert_eq!(on_disk(&fs), Vec::<String>::new(), "not written at create");
    engine.start(&brief.id).unwrap();
    assert!(
        world.state.lock().unwrap().volumes.contains(&volume),
        "the guest made it"
    );
    assert_eq!(on_disk(&fs), Vec::<String>::new(), "not written at start");
    world.exit(&brief.id, 0);
    eventually("removed with its volume", || {
        engine.inspect(&brief.id).is_err() && engine.volumes().is_empty()
    });
    assert_eq!(on_disk(&fs), Vec::<String>::new());

    let kept = engine.create(anonymous_volume(false, "kept")).unwrap();
    assert_eq!(
        on_disk(&fs),
        kept.anonymous_volumes,
        "an ordinary container's volume is written at once"
    );
}

/// A container whose root an agent before this one prepared (that agent was killed on a Linux host, or the VM
/// went and came back): `rm -v` with the agent up asks it to release the container all the same, which clears
/// the writable layer and the anonymous volume it left on the data disk. Once nothing was asked, and both
/// stayed there for good (20 writable layers, 150 MB, after the kill tests on Linux 6.8).
#[test]
fn removing_a_container_an_earlier_agent_prepared_clears_what_it_left() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let old = engine.create(anonymous_volume(false, "old")).unwrap();
    let volume = old.anonymous_volumes[0].clone();
    engine.start(&old.id).unwrap();
    world.crash();
    eventually("the container is recorded as lost with its agent", || {
        engine.inspect(&old.id).unwrap().phase == Phase::Exited
    });
    let other = engine.create(anonymous_volume(false, "other")).unwrap();
    engine.start(&other.id).unwrap();
    assert!(!world.holds(&old.id), "the new agent does not hold it");
    engine.remove(&old.id, false, true).unwrap();
    let released = world.state.lock().unwrap().released.clone();
    assert_eq!(released, vec![(old.id.clone(), vec![volume])]);
}

/// The same removed while no agent runs: what it left is released at the next wake, its volume with it.
#[test]
fn a_container_removed_with_no_agent_up_has_its_volume_released_at_the_next_wake() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let old = engine.create(anonymous_volume(false, "old")).unwrap();
    let volume = old.anonymous_volumes[0].clone();
    engine.start(&old.id).unwrap();
    world.crash();
    eventually("the container is recorded as lost with its agent", || {
        engine.inspect(&old.id).unwrap().phase == Phase::Exited
    });
    engine.remove(&old.id, false, true).unwrap();
    assert!(world.state.lock().unwrap().released.is_empty());
    let other = engine.create(anonymous_volume(false, "other")).unwrap();
    engine.start(&other.id).unwrap();
    let released = world.state.lock().unwrap().released.clone();
    assert_eq!(released, vec![(old.id.clone(), vec![volume])]);
}

/// On a Linux host, a new agent: a writable layer in the data directory whose container has no record (an agent
/// killed while releasing a removed container left it) is released; one whose container is known stays.
#[test]
fn on_a_host_a_new_agent_releases_writable_layers_no_container_owns() {
    let data = std::env::temp_dir().join(format!("doze-strays-{}", std::process::id()));
    let layers = data.join("host").join("containers");
    let stray = "ab".repeat(32);
    std::fs::create_dir_all(layers.join(&stray)).unwrap();
    std::fs::create_dir_all(layers.join(".half-made")).unwrap();
    let mut config = config();
    config.data.clone_from(&data);
    config.hosted = true;
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let known = engine.create(anonymous_volume(false, "known")).unwrap();
    std::fs::create_dir_all(layers.join(&known.id)).unwrap();
    engine.start(&known.id).unwrap();
    let released = world.state.lock().unwrap().released.clone();
    let _ = std::fs::remove_dir_all(&data);
    assert_eq!(released, vec![(stray, Vec::new())]);
}

/// `docker create` with no start, then a new daemon: the anonymous volume must still read as anonymous, or the
/// guest is told to make it as a named one and `rm -v` leaves its directory on the data disk with no record.
/// The flag was set in memory after the one save.
#[test]
fn an_anonymous_volume_is_written_as_anonymous_at_create() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let kept = engine.create(anonymous_volume(false, "kept")).unwrap();
    let volume = kept.anonymous_volumes[0].clone();
    drop(engine);

    let store = Store::open(fs.process_restart(), &config().state()).unwrap();
    assert!(
        store.volumes[&volume].anonymous,
        "what the next daemon reads: {:?}",
        store.volumes[&volume]
    );
}

/// `rm -f` with an exec still ending in the guest (nobody reads its output): the agent refuses the release, and the
/// writable layer stayed for good.
#[test]
fn a_release_the_agent_refuses_is_asked_for_again() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let kept = engine.create(anonymous_volume(false, "kept")).unwrap();
    let volume = kept.anonymous_volumes[0].clone();
    engine.start(&kept.id).unwrap();
    world.state.lock().unwrap().refuses_release = 2;
    engine.remove(&kept.id, true, true).unwrap();
    let garbage = || Store::open(fs.clone(), &config().state()).unwrap().garbage;
    assert_eq!(
        garbage().len(),
        1,
        "a daemon that goes now leaves word of it"
    );
    eventually("it is released", || {
        world.state.lock().unwrap().released == [(kept.id.clone(), vec![volume.clone()])]
    });
    eventually("and forgotten", || garbage().is_empty());
}
