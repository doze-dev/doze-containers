//! A disk or a volume that has gone is said, and never replaced by an empty one in silence.

use std::sync::Arc;

use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, Mount};

use super::life::up;
use crate::engine::{CreateSpec, Engine};
use crate::testkit::{IMAGE, World, config, engine};

fn postgres(engine: &Arc<Engine<SimFs>>) -> String {
    let spec = CreateSpec {
        name: Some("pg".into()),
        image: IMAGE.into(),
        request: ContainerRequest {
            mounts: vec![Mount::Volume {
                name: Some("pgdata".into()),
                target: "/data".into(),
                read_only: false,
                nocopy: false,
                subpath: None,
            }],
            ..ContainerRequest::default()
        },
        ..CreateSpec::default()
    };
    engine.create(spec).unwrap().id
}

#[test]
fn a_disk_that_has_gone_is_not_replaced_by_an_empty_one() {
    let (_fs, world, engine) = up();
    // Nothing was ever put on one: made without a word.
    world.state.lock().unwrap().disk_missing = true;
    let id = postgres(&engine);
    engine.start(&id).unwrap();
    engine.stop_engine().unwrap();

    world.state.lock().unwrap().disk_missing = true;
    let boots = world.state.lock().unwrap().boots;
    let why = engine.start(&id).unwrap_err();
    assert!(
        why.message.contains("/data/vm/data.img") && why.message.contains("pgdata"),
        "{why:?}"
    );
    assert!(why.hint.is_some(), "what to do");
    assert_eq!(world.state.lock().unwrap().boots, boots, "nothing booted");

    // Put back, all is as it was.
    world.state.lock().unwrap().disk_missing = false;
    engine.start(&id).unwrap();
    engine.stop_engine().unwrap();

    // Gone for good: what was on it can be removed without it, and then a new one is made.
    world.state.lock().unwrap().disk_missing = true;
    engine.remove(&id, false, false).unwrap();
    engine.volume_remove("pgdata").unwrap();
    let id = postgres(&engine);
    engine.start(&id).unwrap();
}

/// The disk is there and the volume is not (another disk was put in its place).
#[test]
fn a_volume_that_has_gone_from_the_disk_is_said_and_not_made_again() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let id = postgres(&engine);
    engine.start(&id).unwrap();
    engine.stop_engine().unwrap();
    world.state.lock().unwrap().volumes.clear();
    let why = engine.start(&id).unwrap_err();
    assert!(why.message.contains("pgdata"), "{why:?}");
    assert!(world.state.lock().unwrap().volumes.is_empty());
    assert!(world.running().is_empty());
    engine.remove(&id, false, false).unwrap();
    engine.volume_remove("pgdata").unwrap();
    engine.start(&postgres(&engine)).unwrap();
}

/// The guest's list was asked for before another start made the volume, and kept after it: the volume was said to have
/// gone, with the advice to remove it.
#[test]
fn a_list_older_than_the_volume_does_not_make_it_gone() {
    let (_fs, world, engine) = up();
    let id = postgres(&engine);
    engine.start(&id).unwrap();
    engine.stop(&id, None).unwrap();
    engine.lock().guest_volumes = Some(Arc::default());
    engine.start(&id).unwrap();
    engine.stop(&id, None).unwrap();

    // A guest that cannot say is not a guest without it, and there is no word of removing anything.
    engine.lock().guest_volumes = None;
    world.state.lock().unwrap().failing = Some("volume-list");
    let why = engine.start(&id).unwrap_err();
    assert!(why.message.contains("made to fail"), "{why:?}");
    assert!(why.hint.is_none());
    world.state.lock().unwrap().failing = None;
    engine.start(&id).unwrap();
}

/// After a lost disk was replaced each build failed on the builder's cache, which no command removes.
#[test]
fn a_volume_of_the_engines_own_is_made_again() {
    let (_fs, world, engine) = up();
    let id = postgres(&engine);
    engine.start(&id).unwrap();
    engine.stop_engine().unwrap();
    engine
        .lock()
        .store
        .volumes
        .get_mut("pgdata")
        .unwrap()
        .labels = [(
        doze_containers_proto::labels::MANAGED.to_owned(),
        "builder".to_owned(),
    )]
    .into();
    world.state.lock().unwrap().volumes.clear();
    engine.start(&id).unwrap();
    assert_eq!(world.state.lock().unwrap().volumes, ["pgdata"]);
}
