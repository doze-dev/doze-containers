//! The state on the simulated disk: a power cut at any point leaves something that opens, and that agrees with
//! the blob store.

use std::path::Path;
use std::sync::Arc;

use doze_fs::fs::Fs;
use doze_fs::sim::{Cut, DataCut, NameCut, SimFs};
use doze_oci::BlobStore;

use crate::engine::CreateSpec;
use crate::state::images::{chain_ids, layer_file};
use crate::state::{EventLog, Store, What};
use crate::testkit::{IMAGE, World, config, engine};

const CUTS: [(DataCut, NameCut); 6] = [
    (DataCut::Drop, NameCut::Durable),
    (DataCut::Keep, NameCut::Volatile),
    (DataCut::Zero, NameCut::Random),
    (DataCut::Prefix, NameCut::Random),
    (DataCut::Pages, NameCut::Volatile),
    (DataCut::Zero, NameCut::Durable),
];

/// Everything an image names is there: its blobs in the store, its converted layers in the layers directory.
fn sound(fs: &SimFs) -> usize {
    let settings = config();
    let world = Arc::new(World::default());
    let engine = engine(fs, &world, settings.clone());
    let blobs = BlobStore::open(fs.clone(), &settings.store()).unwrap();
    let images = engine.images();
    for image in &images {
        for digest in [&image.digest, &image.config]
            .into_iter()
            .chain(image.layers.iter().map(|l| &l.blob))
        {
            assert!(
                blobs.size(digest).unwrap().is_some(),
                "an image names a blob that is not there: {digest}"
            );
            assert!(
                blobs.verify(digest).unwrap(),
                "a blob that is not its digest: {digest}"
            );
        }
        for layer in &image.layers {
            assert!(
                fs.stat(&settings.layers().join(layer_file(&layer.chain)))
                    .is_ok(),
                "a layer that is not there"
            );
        }
        assert!(engine.config_of(image).is_ok());
    }
    for container in engine.list() {
        assert!(
            images.iter().any(|i| i.digest == container.image_digest),
            "a container of an image that is gone"
        );
    }
    images.len()
}

#[test]
#[allow(clippy::too_many_lines)] // WHY: one scripted session and what must hold after a cut at each of its steps
fn a_power_cut_during_a_pull_a_create_and_a_remove_leaves_state_that_opens() {
    let script = |fs: &SimFs| -> bool {
        let world = Arc::new(World::default());
        let Ok(engine) = crate::engine::Engine::open(
            config(),
            fs.clone(),
            Arc::new(crate::testkit::FakeVmm(world)),
            Box::new(crate::testkit::Registry::new("no")),
        ) else {
            return false;
        };
        let pulled = engine.pull(IMAGE, None, &mut |_| {}).is_ok();
        let spec = CreateSpec {
            name: Some("kept".into()),
            image: IMAGE.into(),
            ..CreateSpec::default()
        };
        let created = pulled && engine.create(spec).is_ok();
        let _ = engine.create(CreateSpec {
            name: Some("gone".into()),
            image: IMAGE.into(),
            ..CreateSpec::default()
        });
        let _ = engine.remove("gone", false, false);
        let _ = engine.remove_image(IMAGE, false);
        created
    };
    let total = {
        let fs = SimFs::new();
        assert!(script(&fs));
        fs.ops()
    };
    assert!(
        total > 40,
        "the script is a few dozen disk operations: {total}"
    );
    for stop in 0..=total {
        let cuts = stop;
        let (data, names) = CUTS[(stop % 6) as usize];
        let fs = SimFs::new();
        fs.halt_after(stop);
        let acknowledged = script(&fs);
        let after = fs.power_cut(Cut {
            data,
            names,
            seed: stop * 31 + cuts,
        });
        let images = sound(&after);
        if acknowledged {
            assert_eq!(
                images, 1,
                "stop {stop}: a container was acknowledged, so its image must be there"
            );
            let world = Arc::new(World::default());
            let engine = engine(&after, &world, config());
            assert_eq!(
                engine.inspect("kept").unwrap().name,
                "kept",
                "stop {stop}: an acknowledged create was lost"
            );
            assert_eq!(
                engine.remove_image(IMAGE, false).unwrap_err().code,
                doze_containers_proto::ErrorCode::Conflict
            );
        }
        // And the engine works on from whatever was left: the pull resumes, the name is free or taken, not broken.
        let world = Arc::new(World::default());
        let engine = engine(&after, &world, config());
        engine.pull(IMAGE, None, &mut |_| {}).unwrap();
        let _ = engine
            .create(CreateSpec {
                name: Some("after".into()),
                image: IMAGE.into(),
                ..CreateSpec::default()
            })
            .unwrap();
    }
}

#[test]
fn an_interrupted_pull_resumes_from_the_blobs_and_conversions_it_finished() {
    let fs = SimFs::new();
    let world = Arc::new(World::default());
    let first = engine(&fs, &world, config());
    first.pull(IMAGE, None, &mut |_| {}).unwrap();
    let image = first.image(IMAGE).unwrap();
    // The image's record is lost (as if the daemon died before writing it); the blobs and the layer are there.
    fs.remove_file(&config().state().join("images.json"))
        .unwrap();
    let registry = Arc::new(crate::testkit::Registry::new("no"));
    struct Shared(Arc<crate::testkit::Registry>);
    impl doze_oci::Transport for Shared {
        fn send(
            &self,
            request: &doze_oci::HttpRequest,
        ) -> Result<doze_oci::HttpResponse, doze_oci::Error> {
            self.0.send(request)
        }
    }
    let second = crate::engine::Engine::open(
        config(),
        fs.clone(),
        Arc::new(crate::testkit::FakeVmm(world)),
        Box::new(Shared(Arc::clone(&registry))),
    )
    .unwrap();
    assert!(second.images().is_empty());
    let mut steps = Vec::new();
    second
        .pull(IMAGE, None, &mut |step| steps.push(format!("{step:?}")))
        .unwrap();
    let asked = registry.requests.lock().unwrap().clone();
    assert!(
        asked.iter().all(|url| url.contains("/manifests/")),
        "only the manifest is asked for again: {asked:?}"
    );
    assert!(
        steps.iter().any(|s| s.contains("cached"))
            && !steps.iter().any(|s| s.contains("converting")),
        "{steps:?}"
    );
    assert_eq!(second.image(IMAGE).unwrap().layers, image.layers);
}

#[test]
fn a_layers_converted_form_is_named_by_everything_under_it() {
    let a = doze_oci::Digest::of(b"a");
    let b = doze_oci::Digest::of(b"b");
    let (ab, bb) = (
        chain_ids(&[a.clone(), b.clone()]),
        chain_ids(&[b.clone(), b.clone()]),
    );
    assert_eq!(
        ab[0],
        a.hex(),
        "the lowest layer's chain is its own diff id"
    );
    assert_ne!(
        ab[1], bb[1],
        "the same layer over different layers is a different image"
    );
    assert_eq!(
        chain_ids(&[a.clone(), b.clone()]),
        ab,
        "and the same over the same is the same"
    );
}

#[test]
fn an_image_in_use_is_not_removed_and_what_only_it_used_goes_with_it() {
    let fs = SimFs::new();
    let world = Arc::new(World::default());
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    engine.tag(IMAGE, "registry.test/app:2").unwrap();
    let id = engine
        .create(CreateSpec {
            image: IMAGE.into(),
            ..CreateSpec::default()
        })
        .unwrap()
        .id;
    assert_eq!(
        engine.remove_image(IMAGE, false).unwrap(),
        vec![(false, IMAGE.to_owned())],
        "one of two names goes"
    );
    assert_eq!(
        engine
            .remove_image("registry.test/app:2", false)
            .unwrap_err()
            .code,
        doze_containers_proto::ErrorCode::Conflict
    );
    engine.remove(&id, false, false).unwrap();
    let done = engine.remove_image("registry.test/app:2", false).unwrap();
    assert!(done.iter().any(|(deleted, _)| *deleted));
    assert!(engine.images().is_empty());
    assert!(
        fs.names(&config().layers()).is_empty(),
        "the converted layer and its index are gone"
    );
    assert!(
        fs.names(&config().store().join("blobs/sha256")).is_empty(),
        "and so are the blobs"
    );
}

#[test]
fn event_numbers_never_repeat_across_a_power_cut() {
    let dir = Path::new("/state");
    let mut highest = 0;
    for stop in [3u64, 9, 40, 200] {
        let fs = SimFs::new();
        doze_fs::fs::create_dirs_durably(&fs, dir).unwrap();
        let mut log = EventLog::open(fs.clone(), dir).unwrap();
        fs.halt_after(stop);
        let mut given = Vec::new();
        for n in 0..100 {
            match log.append(n, What::Engine, None) {
                Ok(event) => given.push(event.seq),
                Err(_) => break,
            }
        }
        let after = fs.power_cut(Cut {
            data: DataCut::Zero,
            names: NameCut::Random,
            seed: stop,
        });
        let mut reopened = EventLog::open(after, dir).unwrap();
        let next = reopened.append(0, What::Engine, None).unwrap().seq;
        assert!(
            given.iter().all(|seq| *seq < next),
            "stop {stop}: {next} was given out before the cut"
        );
        highest = highest.max(next);
    }
    assert!(highest > 0);
}

#[test]
fn the_event_log_is_bounded_and_answers_since() {
    let fs = SimFs::new();
    let dir = Path::new("/state");
    fs.create_dir_all(dir).unwrap();
    let mut log = EventLog::open(fs.clone(), dir).unwrap();
    for n in 0..(crate::state::KEPT as u64 * 3) {
        log.append(n, What::Engine, None).unwrap();
    }
    let all = log.since(0);
    assert_eq!(all.len(), crate::state::KEPT);
    let last = all.last().unwrap().seq;
    assert_eq!(log.since(last - 4).len(), 5);
    let reopened = EventLog::open(fs.process_restart(), dir).unwrap();
    assert!(
        reopened.next_seq() > last,
        "numbers go on from what was promised to disk, never back"
    );
    assert!(reopened.since(0).len() <= crate::state::KEPT);
    let _ = Store::open(SimFs::new(), dir).unwrap();
}
