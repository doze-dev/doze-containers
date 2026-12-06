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
struct Dirs(PathBuf);

impl Dirs {
    fn new(test: &str) -> Self {
        let root = std::env::temp_dir().join(format!("doze-binds-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self(std::fs::canonicalize(&root).unwrap())
    }

    fn dir(&self, name: &str) -> String {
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

fn bound(engine: &Arc<Engine<SimFs>>, name: &str, sources: &[String]) -> String {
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
fn device(world: &World) -> (Vec<String>, Vec<String>) {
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
