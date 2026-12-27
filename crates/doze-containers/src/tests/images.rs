//! Images in the engine's store: a pull that resumes, removal by what refers to what, save and load, commit, and
//! the converted layers' file names.

use std::sync::Arc;

use doze_fs::fs::Fs;
use doze_fs::sim::SimFs;
use doze_oci::BlobStore;

use crate::engine::CreateSpec;
use crate::state::images::chain_ids;
use crate::testkit::{IMAGE, World, config, engine, eventually};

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
        steps.iter().any(|s| s.contains("Cached"))
            && !steps.iter().any(|s| s.contains("Converting")),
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
            crate::state::images::Collect::All(&std::collections::BTreeSet::new()),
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
            crate::state::images::Collect::All(&std::collections::BTreeSet::new()),
        )
        .unwrap();
    }
    assert!(
        !on_disk(&second),
        "and it goes with the last record that names it"
    );
}

/// An archive whose reading stops, once its blobs have been read and before its end, to let `then` happen.
struct PausedNearEnd<'a> {
    bytes: &'a [u8],
    at: usize,
    then: Option<Box<dyn FnOnce() + 'a>>,
}

impl std::io::Read for PausedNearEnd<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        // The archive ends with two empty blocks: everything it holds has been read by then.
        let end = self.bytes.len() - 1024;
        if self.at >= end
            && let Some(then) = self.then.take()
        {
            then();
        }
        let until = if self.at < end { end } else { self.bytes.len() };
        let n = buf.len().min(until - self.at);
        buf[..n].copy_from_slice(&self.bytes[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// A load writes its blobs first and names them as an image afterwards. An image removed in between collects
/// every blob no image names: the load then failed "not found", with no word on why. And the archive comes at
/// its client's pace (`slow | docker load`), so the removal must not wait for it either: it runs to its end
/// while the load reads, leaves the blobs alone, and the load collects what the removal left when it ends.
#[test]
fn an_image_removed_while_another_loads_neither_waits_for_it_nor_takes_its_blobs() {
    let fs = SimFs::new();
    let world = Arc::new(World::default());
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let mut archive = Vec::new();
    engine.save(&[IMAGE.to_owned()], &mut archive).unwrap();
    engine.remove_image(IMAGE, false).unwrap();
    // Another image, with nothing to do with the one that loads.
    let (manifest, config_bytes, layer) = crate::testkit::registry::image("other");
    for blob in [&layer, &config_bytes, &manifest] {
        engine.blobs().put(blob).unwrap();
    }
    let other = doze_oci::Digest::of(&manifest);
    engine
        .adopt_image("registry.test/other:1", &other, "loaded")
        .unwrap();

    let remover = Arc::clone(&engine);
    let waited = std::sync::Mutex::new(None);
    let mut reader = PausedNearEnd {
        bytes: &archive,
        at: 0,
        then: Some(Box::new(|| {
            let (done, ended) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let removed = remover.remove_image("registry.test/other:1", false);
                let _ = done.send(removed.map(|_| ()));
            });
            // The load is "waiting for its client" here: the removal ends all the same.
            *waited.lock().unwrap() = Some(ended.recv_timeout(std::time::Duration::from_secs(3)));
        })),
    };
    let loaded = engine.load(&mut reader);
    drop(reader);

    let removal = waited.lock().unwrap().take().unwrap();
    removal
        .expect("the removal waited for the load's client")
        .unwrap();
    assert_eq!(loaded.unwrap().len(), 1, "the load has its blobs");
    assert!(engine.image(IMAGE).is_ok());
    assert!(
        engine.image("registry.test/other:1").is_err(),
        "and the other image went"
    );
    // (Its layer is the loaded image's too; its manifest is its own.)
    let left = engine.blobs().size(&other).unwrap();
    assert_eq!(left, None, "its blobs went when the load ended");
}

/// What `setcap` gave a program is an extended attribute of its file: a commit left it out, and the program of the
/// new image could not open its port. The value is bytes, a newline among them.
#[test]
fn a_commit_keeps_what_setcap_gave_a_program() {
    use doze_containers_proto::guest::ChangeKind::{Added, Modified};
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let spec = CreateSpec {
        image: IMAGE.into(),
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    let capability = vec![1, 0, 0, 2, 0, 10, 0, 0, b'=', 0, 0, 0];
    {
        let mut state = world.state.lock().unwrap();
        state.writable = vec![
            ("/srv".into(), Added, None),
            ("/srv/web".into(), Added, Some(b"new".to_vec())),
            ("/usr".into(), Modified, None),
            ("/usr/ping".into(), Added, Some(b"program".to_vec())),
        ];
        for path in ["/srv/web", "/usr/ping"] {
            let one = ("security.capability".to_owned(), capability.clone());
            state.xattrs.insert(path.into(), vec![one]);
        }
    }
    let spec = crate::engine::CommitSpec {
        reference: Some("registry.test/capable:1".into()),
        comment: String::new(),
        author: String::new(),
        pause: false,
        changes: Vec::new(),
    };
    engine.commit(&id, &spec).unwrap();
    let image = engine.image("registry.test/capable:1").unwrap();
    let layer = engine.blob(&image.layers.last().unwrap().blob).unwrap();
    let mut found = Vec::new();
    doze_oci::read_layer(
        &layer[..],
        doze_oci::LayerKind::Tar,
        &doze_oci::LayerLimits::default(),
        |entry, _| {
            if !entry.xattrs.is_empty() {
                let path = String::from_utf8_lossy(&entry.path).into_owned();
                found.push((path, entry.xattrs.clone()));
            }
            Ok(())
        },
    )
    .unwrap();
    let want = vec![(b"security.capability".to_vec(), capability)];
    assert_eq!(
        found,
        [
            ("srv/web".to_owned(), want.clone()),
            ("usr/ping".to_owned(), want)
        ],
        "in a directory taken whole, and a file by itself"
    );
}

/// A container whose name is taken is told what to do about it, beside Docker's words.
#[test]
fn a_name_that_is_taken_comes_with_what_to_do() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let make = |name: &str| {
        engine.create(CreateSpec {
            name: Some(name.into()),
            image: IMAGE.into(),
            ..CreateSpec::default()
        })
    };
    make("web").unwrap();
    make("other").unwrap();
    let refused = [
        make("web").unwrap_err(),
        engine.rename("other", "web").unwrap_err(),
    ];
    for taken in refused {
        assert!(taken.message.contains("is already in use by container"));
        assert!(
            taken
                .hint
                .as_deref()
                .is_some_and(|h| h.contains("dzc rm web")),
            "{:?}",
            taken.hint
        );
    }
}
