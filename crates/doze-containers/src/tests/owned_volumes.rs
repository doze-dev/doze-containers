//! The unnamed volumes of a doze stack's containers say whose they are, so that no clean-up takes a stack's database for
//! one nobody uses.

use std::sync::Arc;

use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, Mount};

use crate::engine::{CreateSpec, Engine};
use crate::testkit::{IMAGE, World, config, engine};

fn database(name: &str, stack: Option<&str>) -> CreateSpec {
    let mut request = ContainerRequest {
        mounts: vec![Mount::Volume {
            name: None,
            target: "/var/lib/postgresql/data".into(),
            read_only: false,
            nocopy: false,
            subpath: None,
        }],
        ..ContainerRequest::default()
    };
    if let Some(stack) = stack {
        for (key, value) in [("dev.doze.stack", stack), ("dev.doze.block", "db")] {
            request.labels.insert(key.into(), value.into());
        }
    }
    CreateSpec {
        name: Some(name.to_owned()),
        image: IMAGE.to_owned(),
        request,
        ..CreateSpec::default()
    }
}

fn labels(engine: &Engine<SimFs>, volume: &str) -> Vec<(String, String)> {
    let all = engine.volumes().into_iter();
    all.filter(|(v, _)| v.name == volume)
        .flat_map(|(v, _)| v.labels)
        .collect()
}

fn owned() -> Vec<(String, String)> {
    [
        ("dev.doze.block", "db"),
        ("dev.doze.path", "/var/lib/postgresql/data"),
        ("dev.doze.stack", "shop"),
    ]
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .to_vec()
}

fn cleaned(engine: &Arc<Engine<SimFs>>) {
    engine.volume_prune(true, &|_| true).unwrap();
    engine.reclaim_disk(false, true).unwrap();
}

#[test]
fn a_clean_up_leaves_a_stacks_unnamed_volume_with_and_without_its_container() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let db = engine.create(database("shop-db", Some("shop"))).unwrap();
    let loose = engine.create(database("loose", None)).unwrap();
    let (db_volume, loose_volume) = (&db.anonymous_volumes[0], &loose.anonymous_volumes[0]);
    engine.start(&db.id).unwrap();
    engine.stop(&db.id, None).unwrap();
    assert_eq!(labels(&engine, db_volume), owned());
    assert_eq!(
        labels(&engine, loose_volume),
        Vec::new(),
        "as Docker has it"
    );
    cleaned(&engine);
    engine.remove(&db.id, false, false).unwrap();
    engine.remove(&loose.id, false, false).unwrap();
    cleaned(&engine);
    let left: Vec<String> = engine.volumes().into_iter().map(|(v, _)| v.name).collect();
    assert_eq!(
        left,
        vec![db_volume.clone()],
        "the stack's stays, the other goes"
    );
    assert!(world.state.lock().unwrap().volumes.contains(db_volume));
}

/// Asked for with its container, it goes: `rm -v` and `--rm`.
#[test]
fn removing_the_container_with_its_volumes_takes_a_stacks_too() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    for brief in [false, true] {
        let mut spec = database("shop-db", Some("shop"));
        spec.auto_remove = brief;
        let db = engine.create(spec).unwrap();
        engine.start(&db.id).unwrap();
        engine.remove(&db.id, true, !brief).unwrap();
        assert!(engine.volumes().is_empty(), "--rm: {brief}");
        let released = world.state.lock().unwrap().released.clone();
        assert!(released.contains(&(db.id.clone(), db.anonymous_volumes.clone())));
    }
}

/// Volumes made by an engine that gave them no labels get them at the next start, on disk.
#[test]
fn unnamed_volumes_from_before_get_their_owner_at_start() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let first = engine(&fs, &world, config());
    first.pull(IMAGE, None, &mut |_| {}).unwrap();
    let db = first.create(database("shop-db", Some("shop"))).unwrap();
    let volume = db.anonymous_volumes[0].clone();
    {
        let mut inner = first.lock();
        inner.store.volumes.get_mut(&volume).unwrap().labels.clear();
        inner.store.save_volumes().unwrap();
    }
    let fs = fs.process_restart();
    drop(engine(&fs, &world, config()));
    let fs = fs.process_restart();
    let store = crate::state::Store::open(fs, &config().state()).unwrap();
    let kept: Vec<_> = store.volumes[&volume].labels.clone().into_iter().collect();
    assert_eq!(kept, owned());
}
