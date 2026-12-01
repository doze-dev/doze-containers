//! A `--rm` container's anonymous volumes are not written to `volumes.json`: postgres:16's `VOLUME` cost a
//! `docker run --rm` three flushes of about 8 ms (create, start, removal).

use std::sync::Arc;

use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, Mount};

use crate::engine::CreateSpec;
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
