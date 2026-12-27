//! The engine's own builder, which no list shows, against `engine.stop`: waiting for the next build it holds nothing back,
//! under a build it does; and what its cache holds, in the disk's totals.

use std::collections::BTreeMap;
use std::sync::Arc;

use doze_containers_proto::{ErrorCode, labels};
use doze_fs::sim::SimFs;
use doze_runspec::ContainerRequest;

use super::net::up;
use crate::build::kit::Phase;
use crate::engine::{CreateSpec, Engine};
use crate::testkit::IMAGE;

fn managed() -> BTreeMap<String, String> {
    [(labels::MANAGED.to_owned(), "builder".to_owned())].into()
}

/// The builder as a build left it: its container runs, and no connection to it is open.
fn left_by_a_build(engine: &Arc<Engine<SimFs>>) -> String {
    let request = ContainerRequest {
        labels: managed(),
        ..ContainerRequest::default()
    };
    let spec = CreateSpec {
        name: Some("doze-builder".into()),
        image: IMAGE.into(),
        request,
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    engine.kit.lock().phase = Phase::Running { id: id.clone() };
    id
}

#[test]
fn an_idle_builder_does_not_hold_the_engine_up() {
    let (_, world, engine) = up();
    let id = left_by_a_build(&engine);
    engine.engine_stop(false, false).unwrap();
    assert!(!world.running().contains(&id));
    assert_eq!(
        engine.kit.lock().phase,
        Phase::Stopped,
        "the next build makes one"
    );
}

/// While the idle builder's container is being removed no build runs: `dzc sleep` said that one did. It waits for the
/// removal instead.
#[test]
fn a_builder_that_is_being_removed_is_no_build() {
    let (_, _, engine) = up();
    engine.kit.lock().phase = Phase::Stopping;
    assert!(!engine.builder_builds());
    let sleeps = Arc::clone(&engine);
    let sleeps = std::thread::spawn(move || sleeps.engine_stop(false, false).map(drop));
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(!sleeps.is_finished(), "it waits until it is removed");
    engine.kit.lock().phase = Phase::Stopped;
    engine.kit.notify();
    sleeps.join().unwrap().unwrap();
}

#[test]
fn a_build_does_and_the_refusal_names_no_hidden_container() {
    let (_, world, engine) = up();
    let id = left_by_a_build(&engine);
    engine.builder_opened();
    let refused = engine.engine_stop(false, false).unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert_eq!(
        refused.message,
        "a build is running: stopping the engine would end it"
    );
    let request = ContainerRequest::default();
    let spec = CreateSpec {
        name: Some("web".into()),
        image: IMAGE.into(),
        request,
        ..CreateSpec::default()
    };
    let web = engine.create(spec).unwrap().id;
    engine.start(&web).unwrap();
    let refused = engine.engine_stop(false, false).unwrap_err();
    assert!(
        refused.message.starts_with("1 container is running (web)"),
        "{}",
        refused.message
    );
    assert!(world.running().contains(&id), "a refusal stops nothing");
}

/// `dzc disk` said "volumes 95 MB, 0 volumes": the builder's cache is a volume no list shows, counted among them.
#[test]
fn the_builders_cache_is_counted_as_the_build_cache_and_not_as_volumes() {
    let (_, world, engine) = up();
    let plain = BTreeMap::new;
    engine
        .volume_create(Some("cache".into()), managed(), plain())
        .unwrap();
    engine
        .volume_create(Some("data".into()), plain(), plain())
        .unwrap();
    engine.agent().unwrap();
    {
        let mut state = world.state.lock().unwrap();
        state.volumes = vec!["cache".into(), "data".into()];
        state.volume_bytes.insert("cache".into(), 95_000_000);
        state.volume_bytes.insert("data".into(), 7_000);
    }
    engine.refresh_disk();
    let disk = engine.disk();
    assert_eq!(
        (disk.volumes_bytes, disk.build_cache_bytes),
        (7_000, 95_000_000)
    );
}
