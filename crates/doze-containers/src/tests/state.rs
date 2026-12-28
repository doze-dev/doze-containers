//! The state on the simulated disk: a power cut at any point leaves something that opens, and that agrees with
//! the blob store.

use std::path::Path;
use std::sync::Arc;

use doze_fs::fs::Fs;
use doze_fs::sim::{Cut, DataCut, NameCut, SimFs};
use doze_oci::BlobStore;

use crate::engine::CreateSpec;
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
                fs.stat(&settings.layers().join(layer.file_name())).is_ok(),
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
            Arc::new(crate::testkit::FakeVmm(Arc::clone(&world))),
            Box::new(crate::testkit::Registry::new("no")),
        ) else {
            return false;
        };
        let _end = crate::testkit::Ending::of(&engine, &world);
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

/// Pushes the engine's image to its own registry as `app:1` without a wire: the repository is offered each blob
/// (as the registry's connection does before a `HEAD`), then the manifest is put.
fn push_to_own_registry(engine: &crate::engine::Engine<SimFs>) -> Option<doze_oci::Digest> {
    let image = engine.image(IMAGE).ok()?;
    for blob in image.layers.iter().map(|l| &l.blob).chain([&image.config]) {
        engine.offer_blob("app", &blob.to_string());
    }
    let manifest = engine.blob(&image.digest).ok()?;
    let request =
        doze_oci_registry::Request::new(doze_oci_registry::Method::Put, "/v2/app/manifests/1")
            .header("Content-Type", doze_oci::OCI_MANIFEST)
            .body(&manifest[..]);
    (engine.registry.handle(request).status == 201).then_some(image.digest)
}

/// Everything the registry's tag `app:1` needs is in the store, if the tag is there at all.
fn registry_is_whole(engine: &crate::engine::Engine<SimFs>) -> bool {
    use std::io::Read;
    let got = engine.registry.handle(doze_oci_registry::Request::new(
        doze_oci_registry::Method::Get,
        "/v2/app/manifests/1",
    ));
    if got.status != 200 {
        return true;
    }
    let mut bytes = Vec::new();
    got.body.into_reader().read_to_end(&mut bytes).unwrap();
    let doze_oci::Manifest::Image(manifest) = doze_oci::Manifest::parse(&bytes, None).unwrap()
    else {
        return false;
    };
    manifest
        .layers
        .iter()
        .map(|l| &l.digest)
        .chain([&manifest.config.digest])
        .all(|d| engine.blob_size(d).is_some())
}

#[test]
fn one_rule_keeps_what_the_engine_or_its_registry_refers_to_across_a_power_cut() {
    // Without a cut: the image is pushed (no blob is written again), removed from the engine, and still whole in
    // the registry, from which it becomes runnable again with nothing fetched.
    let fs = SimFs::new();
    let world = Arc::new(World::default());
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let blobs = fs.names(&config().store().join("blobs/sha256")).len();
    let digest = push_to_own_registry(&engine).expect("the push is accepted");
    assert_eq!(
        fs.names(&config().store().join("blobs/sha256")).len(),
        blobs,
        "a push of what the engine has writes no blob"
    );
    engine.remove_image(IMAGE, false).unwrap();
    assert!(
        engine.images().is_empty() && registry_is_whole(&engine),
        "the registry's image outlives the engine's name for it"
    );
    assert_eq!(
        engine
            .adopt_image("localhost/app:1", &digest, "pushed")
            .unwrap()
            .layers
            .len(),
        1,
        "and runs again without a pull"
    );
    engine.remove_image("localhost/app:1", false).unwrap();
    assert!(registry_is_whole(&engine));
    // With a cut after every disk operation of push-then-remove: whatever the registry still names is whole.
    let script = |fs: &SimFs| {
        let world = Arc::new(World::default());
        let Ok(engine) = crate::engine::Engine::open(
            config(),
            fs.clone(),
            Arc::new(crate::testkit::FakeVmm(Arc::clone(&world))),
            Box::new(crate::testkit::Registry::new("no")),
        ) else {
            return;
        };
        let _end = crate::testkit::Ending::of(&engine, &world);
        if engine.pull(IMAGE, None, &mut |_| {}).is_ok() && push_to_own_registry(&engine).is_some()
        {
            let _ = engine.remove_image(IMAGE, false);
        }
    };
    let total = {
        let fs = SimFs::new();
        script(&fs);
        fs.ops()
    };
    for stop in (0..=total).step_by(3) {
        let fs = SimFs::new();
        fs.halt_after(stop);
        script(&fs);
        let (data, names) = CUTS[(stop % 6) as usize];
        let after = fs.power_cut(Cut {
            data,
            names,
            seed: stop,
        });
        let engine = crate::testkit::engine(&after, &Arc::new(World::default()), config());
        assert!(
            registry_is_whole(&engine),
            "stop {stop}: the registry names a blob that is gone"
        );
        sound(&after);
    }
}

/// A `--rm` container's record is never flushed (its create and its removal waited 12 ms for flushes): a power cut
/// at every point of a run that creates one, runs it and removes it leaves a store that opens, lists no half-made
/// container, and keeps every acknowledged ordinary container; only the `--rm` one may be lost (or come back
/// whole).
#[test]
#[allow(clippy::too_many_lines)] // WHY: one scripted session and what must hold after a cut at each of its steps
fn a_power_cut_anywhere_in_a_removed_on_exit_run_loses_at_most_that_container() {
    let script = |fs: &SimFs| -> bool {
        let world = Arc::new(World::default());
        let Ok(engine) = crate::engine::Engine::open(
            config(),
            fs.clone(),
            Arc::new(crate::testkit::FakeVmm(Arc::clone(&world))),
            Box::new(crate::testkit::Registry::new("no")),
        ) else {
            return false;
        };
        let _end = crate::testkit::Ending::of(&engine, &world);
        let kept = engine.pull(IMAGE, None, &mut |_| {}).is_ok()
            && engine
                .create(CreateSpec {
                    name: Some("kept".into()),
                    image: IMAGE.into(),
                    ..CreateSpec::default()
                })
                .is_ok();
        let spec = CreateSpec {
            name: Some("brief".into()),
            image: IMAGE.into(),
            auto_remove: true,
            ..CreateSpec::default()
        };
        if let Ok(record) = engine.create(spec)
            && engine.start(&record.id).is_ok()
        {
            {
                world.exit(&record.id, 0);
                // The removal comes on another thread; a stopped disk may keep it from finishing.
                for _ in 0..100 {
                    if engine.inspect(&record.id).is_err() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
        }
        kept
    };
    let total = {
        let fs = SimFs::new();
        assert!(script(&fs));
        fs.ops()
    };
    for stop in 0..=total {
        let (data, names) = CUTS[(stop % 6) as usize];
        let fs = SimFs::new();
        fs.halt_after(stop);
        let acknowledged = script(&fs);
        let after = fs.power_cut(Cut {
            data,
            names,
            seed: stop * 17 + 3,
        });
        let world = Arc::new(World::default());
        let engine = engine(&after, &world, config());
        for record in engine.list() {
            assert!(
                record.name == "kept" || (record.name == "brief" && record.auto_remove),
                "stop {stop}: a container nobody made: {}",
                record.name
            );
            assert!(
                !record.id.is_empty() && !record.image.is_empty(),
                "stop {stop}: a half-made record"
            );
        }
        if acknowledged {
            assert!(
                engine.inspect("kept").is_ok(),
                "stop {stop}: an acknowledged create was lost"
            );
        }
        // And the engine goes on from there.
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

/// A rename and a new network are answered once they are flushed. The older unflushed record, whose removal was not, came
/// back after a power cut and was read in their place.
#[test]
fn what_was_flushed_wins_over_an_older_unflushed_record_after_a_power_cut() {
    let mut lost = [0, 0];
    for seed in 0..100 {
        let (fs, _world, engine) = super::life::up();
        let made = engine
            .create(CreateSpec {
                name: Some("before".into()),
                image: IMAGE.into(),
                ..CreateSpec::default()
            })
            .unwrap();
        engine.start(&made.id).unwrap();
        engine.stop(&made.id, None).unwrap();
        engine.rename(&made.id, "after").unwrap();
        {
            let mut inner = engine.lock();
            inner.store.save_net(false).unwrap();
            inner.store.net.created.insert("shop".into(), 7);
            inner.store.save_net(true).unwrap();
        }
        let data = [DataCut::Keep, DataCut::Pages][usize::try_from(seed % 2).unwrap()];
        let cut = Cut {
            data,
            names: NameCut::Random,
            seed,
        };
        let store = Store::open(fs.power_cut(cut), &config().state()).unwrap();
        lost[0] += u32::from(store.containers[&made.id].name != "after");
        lost[1] += u32::from(!store.net.created.contains_key("shop"));
    }
    assert_eq!(lost, [0, 0], "renames and networks, of 100 power cuts");
}
