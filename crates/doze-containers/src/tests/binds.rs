//! Folders of the host bound into containers: what the VM's bind device shows as containers come and go, a
//! daemon that comes back, a new VM, and a source that is gone. The device is the fake helper's, which replaces
//! its whole set at every `binds` op as the real one does (`testkit/shares.rs`).

use std::path::PathBuf;
use std::sync::Arc;

use doze_containers_proto::ErrorCode;
use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, Mount};

use super::life::up;
use crate::engine::{CreateSpec, Engine};
use crate::testkit::{IMAGE, World, config};

/// Real directories (a bind's source is resolved on the real disk), removed when the test ends.
pub(super) struct Dirs(pub(super) PathBuf);

impl Dirs {
    pub(super) fn new(test: &str) -> Self {
        let root = std::env::temp_dir().join(format!("doze-binds-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self(std::fs::canonicalize(&root).unwrap())
    }

    pub(super) fn dir(&self, name: &str) -> String {
        let dir = self.0.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir.display().to_string()
    }
}

impl Drop for Dirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn bound(engine: &Arc<Engine<SimFs>>, name: &str, sources: &[String]) -> String {
    let mounts = sources
        .iter()
        .enumerate()
        .map(|(n, source)| Mount::Bind {
            source: source.clone(),
            target: format!("/m{n}"),
            read_only: false,
            propagation: None,
        })
        .collect();
    let spec = CreateSpec {
        name: Some(name.into()),
        image: IMAGE.to_owned(),
        request: ContainerRequest {
            mounts,
            ..ContainerRequest::default()
        },
        ..CreateSpec::default()
    };
    engine.create(spec).unwrap().id
}

/// The host directories the device shows, and those a set dropped under a container.
pub(super) fn device(world: &World) -> (Vec<String>, Vec<String>) {
    let state = world.state.lock().unwrap();
    (
        state.shares.device.values().cloned().collect(),
        state.shares.lost.iter().cloned().collect(),
    )
}

#[test]
fn a_second_container_leaves_the_first_ones_folder_in_the_device() {
    let (_fs, world, engine) = up();
    let dirs = Dirs::new("second");
    let (one, two) = (dirs.dir("one"), dirs.dir("two"));
    engine
        .start(&bound(&engine, "first", std::slice::from_ref(&one)))
        .unwrap();
    engine
        .start(&bound(&engine, "second", std::slice::from_ref(&two)))
        .unwrap();
    let (shown, lost) = device(&world);
    assert_eq!(shown.len(), 2, "both folders are shown: {shown:?}");
    assert!(shown.contains(&one) && shown.contains(&two), "{shown:?}");
    assert!(lost.is_empty(), "no set left a folder out: {lost:?}");
}

/// A daemon that exits idle leaves the VM and its containers; the next daemon knows nothing of what the device
/// shows unless it asks. Seen on a real VM: the first `docker run -v` after it took every other container's
/// folder away.
#[test]
fn a_daemon_that_comes_back_keeps_the_folders_running_containers_bind() {
    let (fs, world, engine) = up();
    let dirs = Dirs::new("back");
    let (one, two) = (dirs.dir("one"), dirs.dir("two"));
    engine
        .start(&bound(&engine, "first", std::slice::from_ref(&one)))
        .unwrap();
    engine.hand_over();
    crate::agent::Agent::close(&*engine.agent().unwrap());
    drop(engine);
    let engine = crate::testkit::engine(&fs.process_restart(), &world, config());
    engine
        .start(&bound(&engine, "second", std::slice::from_ref(&two)))
        .unwrap();
    let (shown, lost) = device(&world);
    assert!(
        lost.is_empty(),
        "the folder of the container that kept running was dropped: {lost:?}"
    );
    assert!(shown.contains(&one) && shown.contains(&two), "{shown:?}");
}

#[test]
fn ten_folders_of_one_container_change_the_device_once() {
    let (_fs, world, engine) = up();
    let dirs = Dirs::new("ten");
    let sources: Vec<String> = (0..10).map(|n| dirs.dir(&format!("d{n}"))).collect();
    engine.start(&bound(&engine, "ten", &sources)).unwrap();
    let state = world.state.lock().unwrap();
    assert_eq!(state.shares.device.len(), 10);
    assert_eq!(state.shares.sets, 1, "one `binds` op for the start");
    assert_eq!(state.shares.told.len(), 10);
}

#[test]
fn a_removed_containers_folder_leaves_the_device_and_the_others_stay() {
    let (_fs, world, engine) = up();
    let dirs = Dirs::new("removed");
    let (one, two) = (dirs.dir("one"), dirs.dir("two"));
    let a = bound(&engine, "first", std::slice::from_ref(&one));
    engine.start(&a).unwrap();
    let b = bound(&engine, "second", &[two, one.clone()]);
    engine.start(&b).unwrap();
    engine.remove(&b, true, false).unwrap();
    let (shown, lost) = device(&world);
    assert_eq!(shown, vec![one], "only the folder still bound is shown");
    assert!(lost.is_empty(), "{lost:?}");
}

#[test]
fn a_new_vm_is_shown_the_folders_again_at_the_next_start() {
    let (_fs, world, engine) = up();
    let dirs = Dirs::new("newvm");
    let one = dirs.dir("one");
    let a = bound(&engine, "first", std::slice::from_ref(&one));
    engine.start(&a).unwrap();
    world.exit(&a, 0);
    engine.stop_engine().unwrap();
    assert!(device(&world).0.is_empty() || !world.state.lock().unwrap().vm_up);
    engine.start(&a).unwrap();
    let (shown, lost) = device(&world);
    assert_eq!(shown, vec![one]);
    assert!(lost.is_empty(), "{lost:?}");
}

/// Folders that macOS will not show again, of containers that are stopped: deleted, on a disk that was taken out (the path
/// is gone), replaced by a file. They used to keep every folder that was not shared yet from every start.
fn others_folders_gone(old_helper: bool) {
    let (_fs, world, engine) = up();
    world.state.lock().unwrap().shares.old_helper = old_helper;
    let dirs = Dirs::new(if old_helper { "others-old" } else { "others" });
    let (deleted, filed, stays) = (dirs.dir("deleted"), dirs.dir("filed"), dirs.dir("stays"));
    let mut stopped = Vec::new();
    for (name, dir) in [("one", &deleted), ("two", &filed), ("three", &stays)] {
        let id = bound(&engine, name, std::slice::from_ref(dir));
        engine.start(&id).unwrap();
        engine.stop(&id, Some(1)).unwrap();
        stopped.push(id);
    }
    std::fs::remove_dir(&deleted).unwrap();
    std::fs::remove_dir(&filed).unwrap();
    std::fs::write(&filed, "").unwrap();
    let new = dirs.dir("new");
    engine
        .start(&bound(&engine, "new", std::slice::from_ref(&new)))
        .unwrap();
    assert_eq!(device(&world).0.len(), 2, "{:?}", device(&world));
    // Its own container is told, and starts again once it is back.
    let fault = engine.start(&stopped[0]).unwrap_err();
    assert!(fault.message.contains("does not exist"), "{fault:?}");
    dirs.dir("deleted");
    engine.start(&stopped[0]).unwrap();
    engine.start(&stopped[2]).unwrap();
    assert!(device(&world).1.is_empty(), "{:?}", device(&world));
}

#[test]
fn a_stopped_containers_folder_that_is_gone_keeps_no_other_from_starting() {
    others_folders_gone(false);
}

/// The VM was started by an engine from before 0.1.13, whose helper hands macOS the set as it is.
#[test]
fn nor_does_it_in_a_vm_of_an_older_helper() {
    others_folders_gone(true);
}

/// A running container may be writing to files it has open in a folder that was deleted: it stays shown. An older helper
/// cannot do that and show a new one too; the start then says which container is in the way, at once.
#[test]
fn a_running_containers_folder_that_is_gone_is_not_taken_from_it() {
    let (_fs, world, engine) = up();
    let dirs = Dirs::new("held");
    let (held, new) = (dirs.dir("held"), dirs.dir("new"));
    let web = bound(&engine, "web", std::slice::from_ref(&held));
    engine.start(&web).unwrap();
    std::fs::remove_dir(&held).unwrap();
    let next = bound(&engine, "next", std::slice::from_ref(&new));
    world.state.lock().unwrap().shares.old_helper = true;
    let fault = engine.start(&next).unwrap_err();
    assert!(
        fault.message.contains(&held) && fault.message.contains("stop web, then start"),
        "{fault:?}"
    );
    world.state.lock().unwrap().shares.old_helper = false;
    engine.start(&next).unwrap();
    let (shown, lost) = device(&world);
    assert!(shown.contains(&held) && shown.contains(&new), "{shown:?}");
    assert!(lost.is_empty(), "{lost:?}");
}

/// The container's own folder is deleted between the look at it and the helper's: the start says so in Docker's words.
#[test]
fn a_folder_deleted_in_the_middle_of_a_start_is_said_to_be_gone() {
    let (_fs, world, engine) = up();
    let dirs = Dirs::new("midway-gone");
    let app = dirs.dir("app");
    let id = bound(&engine, "web", std::slice::from_ref(&app));
    let at = app.clone();
    world.state.lock().unwrap().at_binds = Some(Box::new(move || {
        std::fs::remove_dir(&at).unwrap();
    }));
    let fault = engine.start(&id).unwrap_err();
    assert!(
        fault
            .message
            .ends_with(&format!("bind source path does not exist: {app}")),
        "{fault:?}"
    );
    assert!(device(&world).0.is_empty());
}

/// A folder deleted while the container (or the VM) was down: the start says so at once. Nothing is shared in
/// its place (the folder's parent would be), and nothing is tried again.
#[test]
fn a_source_that_is_gone_fails_the_start_by_name_and_shares_nothing() {
    let (_fs, world, engine) = up();
    let dirs = Dirs::new("gone");
    let (stays, goes) = (dirs.dir("stays"), dirs.dir("goes"));
    let a = bound(&engine, "first", &[stays, goes.clone()]);
    std::fs::remove_dir_all(&goes).unwrap();
    let fault = engine.start(&a).unwrap_err();
    assert_eq!(fault.code, ErrorCode::Invalid);
    assert_eq!(
        fault.message,
        format!("invalid mount config for type \"bind\": bind source path does not exist: {goes}")
    );
    let state = world.state.lock().unwrap();
    assert!(state.shares.device.is_empty(), "{:?}", state.shares.device);
    assert!(!state.calls.iter().any(|c| c == "start"));
}

fn asked(source: &str) -> CreateSpec {
    CreateSpec {
        name: None,
        image: IMAGE.to_owned(),
        request: ContainerRequest {
            mounts: vec![Mount::Bind {
                source: source.to_owned(),
                target: "/m".into(),
                read_only: false,
                propagation: None,
            }],
            ..ContainerRequest::default()
        },
        ..CreateSpec::default()
    }
}

/// The rule of what may be bound is applied at create, to the path as the host resolves it, and before a
/// missing `-v` source is made: a refusal leaves nothing behind. The rule itself is tabled in
/// `engine/binds/rule.rs`.
#[test]
fn a_path_that_may_not_be_bound_is_refused_at_create_and_nothing_is_made() {
    let (_fs, _world, engine) = up();
    let dirs = Dirs::new("rule");
    let outside = format!("/doze-binds-refused-{}/made", std::process::id());
    let fault = engine.create(asked(&outside)).unwrap_err();
    assert_eq!(fault.code, ErrorCode::Invalid);
    assert!(
        fault.message.contains(&outside)
            && fault
                .message
                .contains("is not under a folder this engine shares with containers")
            && fault.message.contains("--share-root"),
        "{}",
        fault.message
    );
    assert!(!std::path::Path::new(&outside).exists());
    // A link inside an allowed folder that leads out of it is judged by where it leads.
    let link = dirs.0.join("to-root");
    std::os::unix::fs::symlink("/", &link).unwrap();
    let fault = engine
        .create(asked(&link.display().to_string()))
        .unwrap_err();
    assert!(
        fault.message.contains("(which is /) is not under"),
        "{}",
        fault.message
    );
}

#[test]
fn the_engines_own_folders_are_refused_and_a_folder_that_holds_them_is_not() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let dirs = Dirs::new("own");
    let own = dirs.dir("home/containers/logs");
    let mut settings = config();
    settings.own_dirs = vec![PathBuf::from(&own)];
    let engine = crate::testkit::engine(&fs, &world, settings);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let fault = engine.create(asked(&format!("{own}/deeper"))).unwrap_err();
    assert!(
        fault.message.contains("is in the engine's own folder"),
        "{}",
        fault.message
    );
    assert!(
        !std::path::Path::new(&own).join("deeper").exists(),
        "nothing made in it"
    );
    engine.create(asked(&dirs.dir("home"))).unwrap();
}

/// A bound folder replaced by a link after the container was made: the start does not share what the link
/// leads to under the old name.
#[test]
fn a_source_that_became_a_link_fails_the_start_and_shares_nothing() {
    let (_fs, world, engine) = up();
    let dirs = Dirs::new("moved");
    let (was, other) = (dirs.dir("was"), dirs.dir("other"));
    let id = bound(&engine, "moved", std::slice::from_ref(&was));
    std::fs::remove_dir(&was).unwrap();
    std::os::unix::fs::symlink(&other, &was).unwrap();
    let fault = engine.start(&id).unwrap_err();
    assert_eq!(
        fault.message,
        format!(
            "invalid mount config for type \"bind\": {was} is now a link to {other}; make the container again to bind what it leads to"
        )
    );
    assert!(world.state.lock().unwrap().shares.device.is_empty());
}

#[test]
fn a_bound_folder_with_a_great_many_files_is_warned_of_at_create_on_a_mac_only() {
    let (fs, world, engine) = up();
    let dirs = Dirs::new("many");
    let big = dirs.dir("big");
    for n in 0..=10_000 {
        let dir = format!("{big}/node_modules/p{}", n / 500);
        if n % 500 == 0 {
            std::fs::create_dir_all(&dir).unwrap();
        }
        std::fs::write(format!("{dir}/f{n}"), "").unwrap();
    }
    let request = asked(&big).request;
    let said = engine.bind_warnings(&request);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("about 50 times slower than in a named volume"),
        "{said:?}"
    );
    assert!(said[0].ends_with("-v deps:/m/node_modules"), "{said:?}");
    assert!(
        engine
            .bind_warnings(&asked(&dirs.dir("small")).request)
            .is_empty()
    );
    let mut hosted = config();
    hosted.hosted = true;
    let linux = crate::testkit::engine(&fs, &world, hosted);
    assert!(
        linux.bind_warnings(&request).is_empty(),
        "a Linux host binds its own file system"
    );
}

/// A Linux host shares nothing (a bind is the host's own path), and says a source that is gone the same way.
#[test]
fn a_linux_host_shares_nothing_and_still_names_a_source_that_is_gone() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut settings = config();
    settings.hosted = true;
    let engine = crate::testkit::engine(&fs, &world, settings);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let dirs = Dirs::new("hosted");
    let (stays, goes) = (dirs.dir("stays"), dirs.dir("goes"));
    let kept = bound(&engine, "kept", std::slice::from_ref(&stays));
    engine.start(&kept).unwrap();
    assert_eq!(
        world.state.lock().unwrap().shares.sets,
        0,
        "no device on a host"
    );
    let lost = bound(&engine, "lost", &[stays, goes.clone()]);
    std::fs::remove_dir_all(&goes).unwrap();
    let fault = engine.start(&lost).unwrap_err();
    assert!(
        fault
            .message
            .ends_with(&format!("bind source path does not exist: {goes}")),
        "{}",
        fault.message
    );
    assert!(!std::path::Path::new(&goes).exists(), "not made again");
}

fn polls(engine: &Arc<Engine<SimFs>>, over: std::time::Duration) -> u64 {
    let before = crate::testkit::wakes::of(engine, "file-poll");
    std::thread::sleep(over);
    crate::testkit::wakes::of(engine, "file-poll") - before
}

/// The poller of bound folders looks once a second only while there is a VM and a small tree to look at. With
/// the VM stopped, or the last bound folder gone, it waits to be told and wakes for nothing (it used to wake
/// every second for the daemon's life: 2 or 3 wakes in each of the 2.5 s below).
#[test]
fn the_poller_of_bound_folders_waits_on_no_timer_with_no_vm_and_with_nothing_bound() {
    let (_fs, _world, engine) = up();
    let dirs = Dirs::new("poller");
    let one = dirs.dir("one");
    let id = bound(&engine, "first", std::slice::from_ref(&one));
    engine.start(&id).unwrap();
    let over = std::time::Duration::from_millis(2500);
    assert!(polls(&engine, over) >= 1, "awake and bound: it looks");

    engine.stop(&id, Some(1)).unwrap();
    engine.stop_vm("the test".into()).unwrap();
    let _ = polls(&engine, std::time::Duration::from_millis(1100));
    assert_eq!(polls(&engine, over), 0, "no VM: nothing to tell");

    // A VM again: it is told, and looks.
    engine.start(&id).unwrap();
    assert!(polls(&engine, over) >= 2, "awake again: it looks again");

    engine.remove(&id, true, false).unwrap();
    let _ = polls(&engine, std::time::Duration::from_millis(1100));
    assert_eq!(polls(&engine, over), 0, "nothing bound: nothing to look at");
}

/// Every cold `compose up` starts several services at once, each binding its own folder. The helper's set is
/// replaced whole, and each start computed "the whole set" under the lock and sent it after letting go: sent in
/// the other order, the later set left a folder out from under a container that had just bound it, with no
/// error. A change of the set is now one at a time, from reading it to the device showing it.
#[test]
fn starts_at_once_that_bind_different_folders_all_keep_theirs() {
    let (_fs, world, engine) = up();
    let dirs = Dirs::new("at-once");
    for round in 0..6 {
        let ids: Vec<String> = (0..8)
            .map(|n| {
                let dir = dirs.dir(&format!("r{round}-{n}"));
                bound(
                    &engine,
                    &format!("c{round}-{n}"),
                    std::slice::from_ref(&dir),
                )
            })
            .collect();
        let starts: Vec<_> = ids
            .iter()
            .map(|id| {
                let (engine, id) = (Arc::clone(&engine), id.clone());
                std::thread::spawn(move || engine.start(&id).map(|_| ()))
            })
            .collect();
        for start in starts {
            start.join().unwrap().unwrap();
        }
        let (shown, lost) = device(&world);
        assert!(lost.is_empty(), "round {round}: a set left out {lost:?}");
        assert_eq!(shown.len(), 8 * (round + 1), "every folder is shown");
    }
}

/// One change of the shared-folder set is made at a time. An agent that stops answering a share request must
/// not hold every later start and removal behind it: the request has a deadline, the start that made it fails
/// and takes its share back, and the next one goes ahead.
#[test]
fn an_agent_that_does_not_answer_a_share_request_holds_nobody_else() {
    let (_fs, world, engine) = up();
    let dirs = Dirs::new("deaf-agent");
    let (first, second) = (dirs.dir("first"), dirs.dir("second"));
    let stuck = bound(&engine, "stuck", std::slice::from_ref(&first));
    let next = bound(&engine, "next", std::slice::from_ref(&second));
    let (release, released) = std::sync::mpsc::channel::<()>();
    world.state.lock().unwrap().at_call = Some((
        "share-add",
        Box::new(move || {
            let _ = released.recv_timeout(std::time::Duration::from_secs(20));
        }),
    ));

    let began = std::time::Instant::now();
    let refused = engine.start(&stuck).unwrap_err();
    assert!(
        refused.message.contains("did not answer"),
        "{}",
        refused.message
    );
    assert!(began.elapsed() < std::time::Duration::from_secs(5));

    engine.start(&next).unwrap();
    let (shown, _) = device(&world);
    assert_eq!(
        shown,
        [second],
        "the share that was not answered is taken back"
    );
    drop(release);
}
