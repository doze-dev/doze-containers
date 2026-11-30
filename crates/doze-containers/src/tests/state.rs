//! The state on the simulated disk: a power cut at any point leaves something that opens, and that agrees with
//! the blob store.

use std::path::Path;
use std::sync::Arc;

use doze_fs::fs::Fs;
use doze_fs::sim::{Cut, DataCut, NameCut, SimFs};
use doze_oci::BlobStore;

use crate::engine::CreateSpec;
use crate::state::images::chain_ids;
use crate::state::{EventLog, Store, What};
use crate::testkit::{IMAGE, World, config, engine, eventually};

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

/// Pushes the engine's image to its own registry as `app:1` without a wire: the repository is offered each blob
/// (as the registry's listener does before a `HEAD`), then the manifest is put.
fn push_to_own_registry(engine: &crate::engine::Engine<SimFs>) -> Option<doze_oci::Digest> {
    let image = engine.image(IMAGE).ok()?;
    for blob in image.layers.iter().map(|l| &l.blob).chain([&image.config]) {
        engine.offer_blob("app", &blob.to_string());
    }
    let manifest = engine.blob(&image.digest).ok()?;
    let request = doze_registry::Request::new(doze_registry::Method::Put, "/v2/app/manifests/1")
        .header("Content-Type", doze_oci::OCI_MANIFEST)
        .body(&manifest[..]);
    (engine.registry.handle(request).status == 201).then_some(image.digest)
}

/// Everything the registry's tag `app:1` needs is in the store, if the tag is there at all.
fn registry_is_whole(engine: &crate::engine::Engine<SimFs>) -> bool {
    use std::io::Read;
    let got = engine.registry.handle(doze_registry::Request::new(
        doze_registry::Method::Get,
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
            .adopt_image("localhost:5050/app:1", &digest)
            .unwrap()
            .layers
            .len(),
        1,
        "and runs again without a pull"
    );
    engine.remove_image("localhost:5050/app:1", false).unwrap();
    assert!(registry_is_whole(&engine));
    // With a cut after every disk operation of push-then-remove: whatever the registry still names is whole.
    let script = |fs: &SimFs| {
        let world = Arc::new(World::default());
        let Ok(engine) = crate::engine::Engine::open(
            config(),
            fs.clone(),
            Arc::new(crate::testkit::FakeVmm(world)),
            Box::new(crate::testkit::Registry::new("no")),
        ) else {
            return;
        };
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

#[test]
fn a_saved_image_loads_back_runnable_after_it_was_removed() {
    let fs = SimFs::new();
    let world = Arc::new(World::default());
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let before = engine.image(IMAGE).unwrap();
    let mut archive = Vec::new();
    engine.save(&[IMAGE.to_owned()], &mut archive).unwrap();
    assert_eq!(archive.len() % 512, 0, "a whole tar");
    engine.remove_image(IMAGE, false).unwrap();
    assert!(engine.images().is_empty());
    let loaded = engine.load(&mut archive.as_slice()).unwrap();
    assert_eq!(loaded.len(), 1);
    let after = engine.image(IMAGE).unwrap();
    assert_eq!(after.digest, before.digest, "the same manifest");
    engine
        .create(CreateSpec {
            image: IMAGE.into(),
            ..CreateSpec::default()
        })
        .unwrap();
    assert!(engine.load(&mut &b"not a tar at all"[..]).is_err());
}

#[test]
#[allow(clippy::too_many_lines)] // WHY: one commit, and everything Docker's commit makes of it, read top to bottom
fn a_commit_makes_an_image_of_the_writable_layer_with_the_changes_asked() {
    use doze_containers_proto::guest::ChangeKind::{Added, Deleted, Modified};
    let fs = SimFs::new();
    let world = Arc::new(World::default());
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let id = engine
        .create(CreateSpec {
            image: IMAGE.into(),
            ..CreateSpec::default()
        })
        .unwrap()
        .id;
    engine.start(&id).unwrap();
    world.state.lock().unwrap().writable = vec![
        ("/data".into(), Added, None),
        ("/data/a.txt".into(), Added, Some(b"hello".to_vec())),
        ("/etc".into(), Modified, None),
        ("/etc/new.conf".into(), Added, Some(b"x".to_vec())),
        ("/etc/old.conf".into(), Added, Some(b"y".to_vec())),
        ("/tmp/gone".into(), Deleted, None),
    ];
    let spec = crate::engine::CommitSpec {
        reference: Some("registry.test/committed:1".into()),
        comment: "made here".into(),
        author: "someone".into(),
        pause: true,
        changes: vec![
            r#"CMD ["/app", "--x"]"#.into(),
            "ENV A=1".into(),
            "EXPOSE 8080".into(),
        ],
    };
    let config_digest = engine.commit(&id, &spec).unwrap();
    let calls = world.state.lock().unwrap().calls.clone();
    assert!(
        calls.iter().any(|c| c == "freeze") && calls.iter().any(|c| c == "thaw"),
        "paused while read: {calls:?}"
    );
    let base = engine.image(IMAGE).unwrap();
    let image = engine.image("registry.test/committed:1").unwrap();
    assert_eq!(image.config, config_digest);
    assert_eq!(image.layers.len(), base.layers.len() + 1);
    let config: serde_json::Value =
        serde_json::from_slice(&engine.blob(&image.config).unwrap()).unwrap();
    assert_eq!(config["config"]["Cmd"], serde_json::json!(["/app", "--x"]));
    assert!(
        config["config"]["Env"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e == "A=1")
    );
    assert!(config["config"]["ExposedPorts"]["8080/tcp"].is_object());
    assert_eq!(config["author"], "someone");
    assert_eq!(
        config["history"].as_array().unwrap().last().unwrap()["comment"],
        "made here"
    );
    let layer = engine.blob(&image.layers.last().unwrap().blob).unwrap();
    let mut names: Vec<String> = tar::Archive::new(&layer[..])
        .entries()
        .unwrap()
        .map(|e| e.unwrap().path().unwrap().display().to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "data/",
            "data/a.txt",
            "etc/",
            "etc/new.conf",
            "etc/old.conf",
            "tmp/.wh.gone"
        ],
        "an added directory whole, a changed one as itself, a deletion as a whiteout"
    );
    assert!(
        engine
            .create(CreateSpec {
                image: "registry.test/committed:1".into(),
                ..CreateSpec::default()
            })
            .is_ok()
    );
    // A change Docker does not take is refused in its words.
    let bad = crate::engine::CommitSpec {
        changes: vec!["RUN make".into()],
        ..spec
    };
    assert_eq!(
        engine.commit(&id, &bad).unwrap_err().message,
        "RUN is not a valid change command"
    );
}

#[test]
fn an_archive_in_the_older_docker_save_layout_loads_runnable() {
    let fs = SimFs::new();
    let world = Arc::new(World::default());
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let image = engine.image(IMAGE).unwrap();
    // The layout Docker wrote before 25: manifest.json, <id>.json, <id>/layer.tar.
    let mut out = tar::Builder::new(Vec::new());
    let mut add = |name: &str, bytes: &[u8]| {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        out.append_data(&mut header, name, bytes).unwrap();
    };
    add("cfg.json", &engine.blob(&image.config).unwrap());
    let mut layers = Vec::new();
    for (n, layer) in image.layers.iter().enumerate() {
        add(
            &format!("l{n}/layer.tar"),
            &engine.blob(&layer.blob).unwrap(),
        );
        layers.push(format!("l{n}/layer.tar"));
    }
    let listed = serde_json::json!([{ "Config": "cfg.json", "RepoTags": ["registry.test/legacy:1", "registry.test/legacy:2"], "Layers": layers }]);
    add("manifest.json", listed.to_string().as_bytes());
    let archive = out.into_inner().unwrap();
    engine.remove_image(IMAGE, false).unwrap();
    let loaded = engine.load(&mut archive.as_slice()).unwrap();
    assert_eq!(loaded, ["registry.test/legacy:1", "registry.test/legacy:2"]);
    assert_eq!(
        engine.image("registry.test/legacy:2").unwrap().config,
        image.config,
        "the same config"
    );
    assert!(
        engine
            .create(CreateSpec {
                image: "registry.test/legacy:1".into(),
                ..CreateSpec::default()
            })
            .is_ok()
    );
}

/// A layer converted again gets a new file name; a file stays while an image or a container record names it.
#[test]
fn a_layer_converted_again_gets_a_new_name_and_a_prepared_container_keeps_its_file() {
    let fs = SimFs::new();
    let world = Arc::new(World::default());
    let settings = config();
    let engine = engine(&fs, &world, settings.clone());
    let on_disk = |name: &str| fs.stat(&settings.layers().join(name)).is_ok();
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let first = engine.image(IMAGE).unwrap().layers[0].file_name();
    assert_ne!(
        first,
        crate::state::images::layer_file(&engine.image(IMAGE).unwrap().layers[0].chain)
    );
    assert!(on_disk(&first));
    // Removed with its image, then made again: under another name, never the old one.
    engine.remove_image(IMAGE, false).unwrap();
    assert!(!on_disk(&first));
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let second = engine.image(IMAGE).unwrap().layers[0].file_name();
    assert_ne!(second, first, "a name is never used twice");
    assert!(on_disk(&second));
    // A container prepared with it keeps the file even when no image names it any more.
    let id = engine
        .create(CreateSpec {
            image: IMAGE.into(),
            ..CreateSpec::default()
        })
        .unwrap()
        .id;
    engine.start(&id).unwrap();
    assert_eq!(
        engine.inspect(&id).unwrap().layer_files,
        std::slice::from_ref(&second)
    );
    {
        let mut inner = engine.lock();
        inner.store.images.clear();
        let blobs = BlobStore::open(fs.clone(), &settings.store()).unwrap();
        crate::state::images::settle(
            &mut inner.store,
            &blobs,
            &settings.layers(),
            Some(&std::collections::BTreeSet::new()),
        )
        .unwrap();
    }
    assert!(on_disk(&second), "the guest has it mounted");
    world.exit(&id, 0);
    eventually("exited", || {
        engine.inspect(&id).unwrap().phase == crate::state::Phase::Exited
    });
    engine.remove(&id, false, false).unwrap();
    {
        let mut inner = engine.lock();
        let blobs = BlobStore::open(fs.clone(), &settings.store()).unwrap();
        crate::state::images::settle(
            &mut inner.store,
            &blobs,
            &settings.layers(),
            Some(&std::collections::BTreeSet::new()),
        )
        .unwrap();
    }
    assert!(
        !on_disk(&second),
        "and it goes with the last record that names it"
    );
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
