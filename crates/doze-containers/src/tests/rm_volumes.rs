//! A `--rm` container's anonymous volumes are not written to `volumes.json`: postgres:16's `VOLUME` cost a
//! `docker run --rm` three flushes of about 8 ms (create, start, removal).

use std::sync::Arc;

use doze_containers_proto::control::Exec;
use doze_fs::sim::{Failure, SimFs};
use doze_runspec::{ContainerRequest, Mount};

use crate::engine::{CreateSpec, Engine};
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
    let mut config = config();
    config.data.clone_from(&data);
    config.hosted = true;
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let known = engine.create(anonymous_volume(false, "known")).unwrap();
    for left in [stray.as_str(), ".half-made", &known.id] {
        std::fs::create_dir_all(layers.join(left)).unwrap();
    }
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

/// An exec that runs in a container, as `docker exec` starts one.
fn running_exec(engine: &Arc<Engine<SimFs>>, container: &str) {
    let exec = Exec {
        container: container.to_owned(),
        argv: vec!["cat".into(), "/dev/zero".into()],
        env: Vec::new(),
        user: None,
        working_dir: None,
        tty: false,
    };
    let exec = engine.exec_create(exec).unwrap();
    drop(engine.exec_start(&exec).unwrap());
}

/// `rm -f` with an exec still ending in the guest (nobody reads its output): the agent refuses the release, and the
/// writable layer stayed for good. The exec was forgotten with its hold on the VM, which nothing stopped from then on.
#[test]
fn a_release_the_agent_refuses_is_asked_for_again() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let kept = engine.create(anonymous_volume(false, "kept")).unwrap();
    let volume = kept.anonymous_volumes[0].clone();
    engine.start(&kept.id).unwrap();
    let other = engine.create(anonymous_volume(false, "other")).unwrap();
    engine.start(&other.id).unwrap();
    let holds = || engine.lock().vm.holds();
    assert_eq!(holds(), 2, "the two containers");
    running_exec(&engine, &kept.id);
    assert_eq!(holds(), 3, "and the exec");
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
    eventually("the other container alone holds the VM", || holds() == 1);
    // What nobody read is thrown away at last, and the exec's exit told: it lets go of nothing a second time.
    world.end_execs(137);
    running_exec(&engine, &other.id);
    world.end_execs(0);
    eventually("the other's exec has ended", || {
        !engine.lock().execs.values().any(|e| e.running)
    });
    assert_eq!(holds(), 1);
    engine.stop_engine().unwrap();
}

/// The same beside a container that was only stopped: its exec's output waits for its client still, and does not keep the
/// engine from stopping.
#[test]
fn an_exec_nobody_reads_does_not_keep_the_engine_from_stopping() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let kept = engine.create(anonymous_volume(false, "kept")).unwrap();
    engine.start(&kept.id).unwrap();
    running_exec(&engine, &kept.id);
    engine.stop(&kept.id, None).unwrap();
    assert!(engine.in_use(), "the client may still read it");
    engine.stop_engine().unwrap();
    assert!(!world.state.lock().unwrap().vm_up);
}

/// The daemon is killed at any moment of a removal. If the container is there afterwards, so are its files: the next daemon
/// released them at its VM's start, by a note written before the record was taken away.
#[test]
fn a_removal_cut_short_never_costs_a_container_its_files() {
    let (mut kept, mut removed) = (0, 0);
    for after in 0..40 {
        let (fs, world) = (SimFs::new(), Arc::new(World::default()));
        let first = engine(&fs, &world, config());
        first.pull(IMAGE, None, &mut |_| {}).unwrap();
        let old = first.create(anonymous_volume(false, "old")).unwrap();
        let other = first.create(anonymous_volume(false, "other")).unwrap();
        first.start(&old.id).unwrap();
        world.crash();
        eventually("the container is recorded as lost with its agent", || {
            first.inspect(&old.id).unwrap().phase == Phase::Exited
        });
        fs.halt_after(after);
        let done = first.remove(&old.id, false, false).is_ok();
        let (fs, world) = (fs.process_restart(), Arc::new(World::default()));
        let next = engine(&fs, &world, config());
        next.start(&other.id).unwrap();
        let there = next.inspect(&old.id).is_ok();
        let released = world.state.lock().unwrap().released.clone();
        let released = released.iter().any(|(id, _)| *id == old.id);
        assert_eq!(released, !there, "killed after {after} operations");
        assert!(!(done && there), "a removal that was answered is done");
        kept += u32::from(there);
        removed += u32::from(!there);
    }
    assert!(kept > 0 && removed > 0, "{kept} kept, {removed} removed");
}

/// The disk refuses one write of a removal: the container is there still if the removal says so, and its files with it.
#[test]
fn a_removal_the_disk_refuses_leaves_no_note_that_deletes_the_files() {
    let mut refused = 0;
    for nth in 1..30 {
        let (fs, world) = (SimFs::new(), Arc::new(World::default()));
        let engine = engine(&fs, &world, config());
        engine.pull(IMAGE, None, &mut |_| {}).unwrap();
        let old = engine.create(anonymous_volume(false, "old")).unwrap();
        let other = engine.create(anonymous_volume(false, "other")).unwrap();
        engine.start(&old.id).unwrap();
        world.crash();
        eventually("the container is recorded as lost with its agent", || {
            engine.inspect(&old.id).unwrap().phase == Phase::Exited
        });
        fs.fail_any(nth, Failure::Full);
        let done = engine.remove(&old.id, false, false);
        fs.clear_faults();
        // Gone here and there for the next daemon, it would come back without its files.
        let next = Store::open(fs.process_restart(), &config().state()).unwrap();
        assert_eq!(
            next.containers.contains_key(&old.id),
            engine.inspect(&old.id).is_ok(),
            "operation {nth}"
        );
        engine.start(&other.id).unwrap();
        let released = world.state.lock().unwrap().released.clone();
        let released = released.iter().any(|(id, _)| *id == old.id);
        if engine.inspect(&old.id).is_ok() {
            refused += 1;
            assert!(done.is_err() && !released, "operation {nth}: {done:?}");
        } else {
            assert!(released, "operation {nth}: its layer stays for good");
        }
    }
    assert!(refused > 0);
}

fn mounting(name: &str, volume: &str) -> CreateSpec {
    let mut spec = anonymous_volume(false, name);
    for mount in &mut spec.request.mounts {
        if let Mount::Volume { name, .. } = mount {
            *name = Some(volume.to_owned());
        }
    }
    spec
}

/// `docker run --volumes-from old`, then `docker rm -v old`: the volume is mounted by a container that stays. The agent
/// knows only the containers it holds, and the engine looked only at whose volume it was first: the data went.
#[test]
fn rm_v_keeps_an_anonymous_volume_another_container_mounts_by_name() {
    for awake in [true, false] {
        let (fs, world) = (SimFs::new(), Arc::new(World::default()));
        let engine = engine(&fs, &world, config());
        engine.pull(IMAGE, None, &mut |_| {}).unwrap();
        let old = engine.create(anonymous_volume(false, "old")).unwrap();
        let volume = old.anonymous_volumes[0].clone();
        engine.start(&old.id).unwrap();
        engine.create(mounting("heir", &volume)).unwrap();
        world.crash();
        eventually("the container is recorded as lost with its agent", || {
            engine.inspect(&old.id).unwrap().phase == Phase::Exited
        });
        let other = engine.create(anonymous_volume(false, "other")).unwrap();
        if awake {
            engine.start(&other.id).unwrap();
        }
        engine.remove(&old.id, false, true).unwrap();
        if !awake {
            engine.start(&other.id).unwrap();
        }
        let released = world.state.lock().unwrap().released.clone();
        assert_eq!(
            released,
            vec![(old.id.clone(), Vec::new())],
            "awake: {awake}"
        );
        assert!(
            on_disk(&fs).contains(&volume),
            "and the engine still knows it"
        );
    }
}

/// An anonymous volume of a removed container, to be deleted at the next wake, that a container was made on since.
#[test]
fn a_volume_taken_up_again_is_not_released_at_the_next_wake() {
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
    let heir = engine.create(mounting("heir", &volume)).unwrap();
    engine.start(&heir.id).unwrap();
    let released = world.state.lock().unwrap().released.clone();
    assert_eq!(released, vec![(old.id.clone(), Vec::new())]);
}

/// A container is made on a volume while its removal is with the guest (a prune beside a Compose recreate). It waits, and
/// then has a volume of its own; it used to be answered at once, and its volume and the record of it went after.
#[test]
fn a_create_waits_for_the_removal_of_a_volume_it_names() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let keep = engine.create(anonymous_volume(false, "keep")).unwrap();
    engine.start(&keep.id).unwrap();
    let first = engine.create(mounting("first", "pgdata")).unwrap();
    engine.start(&first.id).unwrap();
    engine.stop(&first.id, None).unwrap();
    engine.remove(&first.id, false, false).unwrap();
    let (made, answer) = std::sync::mpsc::channel();
    let (early, looked) = std::sync::mpsc::channel();
    let other = Arc::clone(&engine);
    world.state.lock().unwrap().at_call = Some((
        "volume-remove",
        Box::new(move || {
            let answer = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let done = Arc::clone(&answer);
            std::thread::spawn(move || {
                let _ = made.send(other.create(mounting("second", "pgdata")));
                done.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            std::thread::sleep(std::time::Duration::from_millis(300));
            let _ = early.send(answer.load(std::sync::atomic::Ordering::SeqCst));
        }),
    ));
    engine.volume_remove("pgdata").unwrap();
    assert!(
        !looked.recv().unwrap(),
        "answered while the volume was going"
    );
    let second = answer
        .recv_timeout(std::time::Duration::from_secs(20))
        .unwrap()
        .unwrap();
    assert!(on_disk(&fs).contains(&"pgdata".to_owned()));
    engine.start(&second.id).unwrap();
    assert!(
        world
            .state
            .lock()
            .unwrap()
            .volumes
            .contains(&"pgdata".to_owned())
    );
}

/// The records are gone (a state directory put aside, a disk not mounted) and the containers' folders are not: the first
/// wake of the new agent took every one for a stray and removed it.
#[test]
fn on_a_host_with_no_records_at_all_no_writable_layer_is_released() {
    let data = std::env::temp_dir().join(format!("doze-no-records-{}", std::process::id()));
    let layers = data.join("host").join("containers");
    std::fs::create_dir_all(layers.join("ab".repeat(32))).unwrap();
    let mut config = config();
    config.data.clone_from(&data);
    config.hosted = true;
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    // What a stack does next: makes its containers again.
    let made = engine.create(anonymous_volume(false, "again")).unwrap();
    engine.start(&made.id).unwrap();
    let released = world.state.lock().unwrap().released.clone();
    let _ = std::fs::remove_dir_all(&data);
    assert_eq!(released, vec![]);
    let said = engine.lock().needs.clone();
    assert!(
        said.iter().any(|n| n.subject == "ab".repeat(32)),
        "{said:?}"
    );
}

/// The last container removed, and the daemon started again before the agent had taken its folder away: it was said to be
/// damaged, and nothing unused could be removed any more.
#[test]
fn on_a_host_the_last_container_removed_is_not_one_with_a_lost_record() {
    for noted in [true, false] {
        let data = std::env::temp_dir().join(format!("doze-last-{noted}-{}", std::process::id()));
        let mut config = config();
        config.data.clone_from(&data);
        config.hosted = true;
        let (fs, world) = (SimFs::new(), Arc::new(World::default()));
        let first = engine(&fs, &world, config.clone());
        first.pull(IMAGE, None, &mut |_| {}).unwrap();
        let id = first.create(anonymous_volume(false, "last")).unwrap().id;
        first.start(&id).unwrap();
        first.stop_engine().unwrap();
        first.remove(&id, false, false).unwrap();
        if !noted {
            // The agent was killed while it released it.
            first.lock().store.garbage.clear();
            first.lock().store.save_garbage().unwrap();
        }
        drop(first);
        std::fs::create_dir_all(data.join("host/containers").join(&id)).unwrap();
        world.state.lock().unwrap().released.clear();
        let next = engine(&fs, &world, config);
        assert!(next.lock().needs.is_empty(), "{noted}");
        next.volume_create(Some("data".into()), Default::default(), Default::default())
            .unwrap();
        let pruned = next.volume_prune(true, &|_| true).unwrap();
        assert!(pruned.contains(&"data".to_owned()), "{pruned:?}");
        next.wake().unwrap();
        crate::testkit::eventually("its files go", || {
            let released = &world.state.lock().unwrap().released;
            released.iter().any(|(c, _)| *c == id)
        });
        let _ = std::fs::remove_dir_all(&data);
    }
}

/// While the guest deletes a removed container's volume, at the removal and at the next wake, a container that names it
/// waits: it would start on a volume that goes from under it.
#[test]
fn a_volume_is_marked_while_the_guest_releases_it() {
    for asleep in [false, true] {
        let (fs, world) = (SimFs::new(), Arc::new(World::default()));
        let engine = engine(&fs, &world, config());
        engine.pull(IMAGE, None, &mut |_| {}).unwrap();
        let old = engine.create(anonymous_volume(false, "old")).unwrap();
        let volume = old.anonymous_volumes[0].clone();
        engine.start(&old.id).unwrap();
        world.exit(&old.id, 0);
        eventually("exited", || {
            engine.inspect(&old.id).unwrap().phase == Phase::Exited
        });
        let (tell, told) = std::sync::mpsc::channel();
        let (seen, name) = (Arc::clone(&engine), volume.clone());
        let look = move || {
            let _ = tell.send(seen.lock().removing.contains(&name));
        };
        if asleep {
            engine.stop_engine().unwrap();
        }
        world.state.lock().unwrap().at_call = Some(("release", Box::new(look)));
        engine.remove(&old.id, false, true).unwrap();
        engine.wake().unwrap();
        let marked = told.recv_timeout(std::time::Duration::from_secs(10));
        assert_eq!(marked, Ok(true), "asleep: {asleep}");
        eventually("and not for longer", || engine.lock().removing.is_empty());
    }
}

/// A clean-up goes on past a volume that came into use since it was listed.
#[test]
fn a_clean_up_passes_over_a_volume_that_came_into_use() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let used = engine.create(anonymous_volume(false, "db")).unwrap();
    let used = used.anonymous_volumes[0].clone();
    engine
        .volume_create(Some("free".into()), Default::default(), Default::default())
        .unwrap();
    let listed = vec![used.clone(), "gone".into(), "free".into()];
    assert_eq!(engine.remove_unused(listed).unwrap(), ["free"]);
    assert!(engine.volumes().iter().any(|(v, _)| v.name == used));
}
