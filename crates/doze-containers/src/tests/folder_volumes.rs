//! A volume made as a folder of the person's (`driver_opts: {type: none, o: bind, device: /a/folder}`) is that folder.

use doze_runspec::{ContainerRequest, Mount};

use super::doze::listening;
use super::life::up;
use super::prune::ask;
use crate::engine::CreateSpec;
use crate::testkit::IMAGE;

fn options(device: &str) -> std::collections::BTreeMap<String, String> {
    [("type", "none"), ("o", "bind"), ("device", device)]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .into()
}

/// What the data's `FORMAT` says; nothing is what the daemon writes a 1 for.
fn format(fs: &doze_fs::sim::SimFs) -> String {
    let file = crate::testkit::config().data.join("FORMAT");
    let bytes = doze_fs::fs::read_file(fs, &file).unwrap();
    String::from_utf8(bytes.unwrap_or_default()).unwrap()
}

fn mounting(volume: &str) -> CreateSpec {
    CreateSpec {
        name: Some("pg".into()),
        image: IMAGE.into(),
        request: ContainerRequest {
            mounts: vec![Mount::Volume {
                name: Some(volume.into()),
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

/// The options were taken and shown by `inspect`, and the data went to the engine's disk: the folder stayed empty, and
/// `docker compose down -v` deleted what the person had been told was in it.
#[test]
fn a_volume_that_is_a_folder_binds_it_and_removing_it_leaves_the_files() {
    let (fs, world, engine) = up();
    engine
        .volume_create(Some("plain".into()), Default::default(), Default::default())
        .unwrap();
    assert_eq!(format(&fs), "");
    let top = std::env::temp_dir().join(format!("doze-folder-volume-{}", std::process::id()));
    std::fs::create_dir_all(&top).unwrap();
    std::fs::write(top.join("base"), "1").unwrap();
    let real = std::fs::canonicalize(&top).unwrap().display().to_string();
    engine
        .volume_create(
            Some("pgdata".into()),
            Default::default(),
            options(&top.display().to_string()),
        )
        .unwrap();
    // An engine that would not use the folder does not open this data any more.
    assert_eq!(format(&fs), "2\n");
    let pg = engine.create(mounting("pgdata")).unwrap();
    engine.start(&pg.id).unwrap();
    {
        let state = world.state.lock().unwrap();
        let start = state.last_start.as_ref().unwrap()["plan"]["mounts"].to_string();
        assert!(start.contains(&real), "bound: {start}");
        assert!(
            state.volumes.is_empty(),
            "nothing of it is on the engine's disk"
        );
    }
    assert!(
        engine.lock().shares.contains_key(&real),
        "shared with the VM"
    );

    let socket = listening(&engine, "foldervolume");
    let shown = ask(&socket, "GET", "/volumes/pgdata");
    assert!(shown.contains(r#""o":"bind""#), "{shown}");
    let shown = ask(&socket, "GET", "/containers/pg/json");
    assert!(shown.contains(r#""Name":"pgdata""#) && shown.contains(r#""Type":"volume""#));

    engine.remove(&pg.id, true, true).unwrap();
    engine.volume_remove("pgdata").unwrap();
    assert_eq!(std::fs::read_to_string(top.join("base")).unwrap(), "1");

    // Gone when a container starts: said by name, and not made.
    let gone = top.join("gone");
    let device = gone.display().to_string();
    engine
        .volume_create(Some("late".into()), Default::default(), options(&device))
        .unwrap();
    let late = engine.create(mounting("late")).unwrap();
    let why = engine.start(&late.id).unwrap_err();
    assert!(why.message.contains("gone"), "{why:?}");
    assert!(!gone.exists());
    std::fs::remove_dir_all(&top).unwrap();
}

#[test]
fn options_that_are_not_honoured_are_refused() {
    let (_fs, _world, engine) = up();
    let mut nfs = options(":/export");
    nfs.insert("type".into(), "nfs".into());
    let why = engine
        .volume_create(Some("shared".into()), Default::default(), nfs)
        .unwrap_err();
    assert!(why.message.contains("type=nfs"), "{why:?}");
    let own = crate::testkit::config()
        .data
        .join("vm")
        .display()
        .to_string();
    let refused = engine.volume_create(Some("own".into()), Default::default(), options(&own));
    assert!(refused.is_err(), "the engine's own folder");
    assert!(engine.volumes().is_empty());
}

/// One that an engine before took the options of, and made on its own disk: its data is there, and stays in use.
#[test]
fn a_volume_already_on_the_engines_disk_stays_there() {
    let (fs, world, engine) = up();
    let pg = engine.create(mounting("pgdata")).unwrap();
    engine.start(&pg.id).unwrap();
    engine.stop(&pg.id, None).unwrap();
    let device = std::env::temp_dir().display().to_string();
    engine
        .lock()
        .store
        .volumes
        .get_mut("pgdata")
        .unwrap()
        .options = options(&device);
    engine.lock().store.save_volumes().unwrap();
    drop(engine);
    // It is said at the start, with both places, until the volume is removed.
    let engine = crate::testkit::engine(&fs, &world, crate::testkit::config());
    let said = |engine: &std::sync::Arc<crate::engine::Engine<_>>| {
        let mut needs = engine.needs();
        needs.retain(|n| n.kind == crate::engine::needs::VOLUME_ELSEWHERE);
        needs
    };
    let need = said(&engine).pop().unwrap();
    assert!(need.subject == "pgdata" && need.fault.message.contains(&device));
    engine.resume();
    engine.start(&pg.id).unwrap();
    assert_eq!(format(&fs), "", "an engine before this one still opens it");
    let state = world.state.lock().unwrap();
    let start = state.last_start.as_ref().unwrap()["plan"]["mounts"].to_string();
    assert!(
        start.contains("pgdata") && !start.contains(&device),
        "{start}"
    );
    drop(state);
    engine.remove(&pg.id, true, false).unwrap();
    engine.volume_remove("pgdata").unwrap();
    assert!(said(&engine).is_empty());
}

/// A folder of the test's own, reached through a link that can be pointed elsewhere.
struct Linked {
    top: std::path::PathBuf,
}

impl Linked {
    fn new(name: &str) -> Self {
        let top = std::env::temp_dir().join(format!("doze-linked-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(&top).unwrap();
        let linked = Self {
            top: std::fs::canonicalize(top).unwrap(),
        };
        for dir in ["v1", "v2"] {
            std::fs::create_dir(linked.top.join(dir)).unwrap();
        }
        linked.lead_to(&linked.top.join("v1"));
        linked
    }

    fn lead_to(&self, to: &std::path::Path) {
        let _ = std::fs::remove_file(self.top.join("current"));
        std::os::unix::fs::symlink(to, self.top.join("current")).unwrap();
    }

    fn at(&self, name: &str) -> String {
        self.top.join(name).display().to_string()
    }
}

impl Drop for Linked {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.top);
    }
}

/// The link was read again when another container was removed, and the running database's folder was then nobody's.
#[test]
fn a_running_container_keeps_its_folder_when_the_link_to_it_moves() {
    let (_fs, _world, engine) = up();
    let linked = Linked::new("moves");
    let device = options(&linked.at("current"));
    engine
        .volume_create(Some("pgdata".into()), Default::default(), device)
        .unwrap();
    let pg = engine.create(mounting("pgdata")).unwrap();
    engine.start(&pg.id).unwrap();
    let other = |name: &str| {
        let spec = CreateSpec {
            name: Some(name.into()),
            image: IMAGE.into(),
            ..CreateSpec::default()
        };
        let id = engine.create(spec).unwrap().id;
        engine.remove(&id, false, false).unwrap();
    };
    let shared = || engine.lock().shares.contains_key(&linked.at("v1"));
    linked.lead_to(&linked.top.join("v2"));
    other("one");
    assert!(shared(), "while it runs");
    // The same if this engine does not know what the run began with: the guest does.
    engine.lock().runtime.get_mut(&pg.id).unwrap().binds.clear();
    other("two");
    assert!(shared(), "the guest's word");
    // Stopped, it has what its next start would bind.
    linked.lead_to(&linked.top.join("v1"));
    engine.stop(&pg.id, None).unwrap();
    other("three");
    assert!(shared(), "it may run again");
    linked.lead_to(&linked.top.join("v2"));
    other("four");
    assert!(!shared());
}

/// What the link leads to now is held to the rule at each start, and so is where a subpath leads.
#[test]
fn a_start_checks_where_the_folder_is_now() {
    let (_fs, _world, engine) = up();
    let linked = Linked::new("rule");
    engine
        .volume_create(
            Some("pgdata".into()),
            Default::default(),
            options(&linked.at("current")),
        )
        .unwrap();
    let mut spec = mounting("pgdata");
    let pg = engine.create(spec.clone()).unwrap();
    linked.lead_to(std::path::Path::new("/private/etc"));
    let why = engine.start(&pg.id).unwrap_err();
    assert!(why.message.contains("/etc"), "{why:?}");
    linked.lead_to(&linked.top.join("v1"));
    engine.start(&pg.id).unwrap();

    std::os::unix::fs::symlink(linked.top.join("v2"), linked.top.join("v1/out")).unwrap();
    let Mount::Volume { subpath, .. } = &mut spec.request.mounts[0] else {
        unreachable!()
    };
    *subpath = Some("out".into());
    spec.name = Some("below".into());
    let below = engine.create(spec).unwrap();
    let why = engine.start(&below.id).unwrap_err();
    assert!(why.message.contains("leads out of it"), "{why:?}");
}

/// An older engine took the options of an `nfs` volume; one that was never started has no data yet, and gets none in a place
/// where nobody looks for it. A folder's is the folder from now on.
#[test]
fn a_volume_an_older_engine_never_made_is_not_made_against_its_options() {
    let (fs, world, engine) = up();
    let pg = engine.create(mounting("pgdata")).unwrap();
    let set = |options: std::collections::BTreeMap<String, String>| {
        let mut inner = engine.lock();
        inner.store.volumes.get_mut("pgdata").unwrap().options = options;
    };
    let mut nfs = options(":/export");
    nfs.insert("type".into(), "nfs".into());
    set(nfs);
    let why = engine.start(&pg.id).unwrap_err();
    assert!(
        why.message.contains("pgdata") && why.message.contains("type=nfs"),
        "{why:?}"
    );
    assert!(world.state.lock().unwrap().volumes.is_empty());
    set(options(&std::env::temp_dir().display().to_string()));
    engine.start(&pg.id).unwrap();
    assert_eq!(format(&fs), "2\n");
}

/// As with Docker: an image's `/data` is in the empty folder when the container starts, and a folder with anything in it is
/// left alone.
#[test]
fn an_empty_folder_is_filled_from_the_image() {
    use doze_containers_proto::guest::ChangeKind;
    let (fs, world, engine) = up();
    world.state.lock().unwrap().writable = vec![
        ("/data".into(), ChangeKind::Added, None),
        (
            "/data/index.html".into(),
            ChangeKind::Added,
            Some(b"hello".to_vec()),
        ),
    ];
    let linked = Linked::new("fill");
    let start = |name: &str, folder: &str, nocopy: bool| {
        let _ = engine.volume_create(
            Some(name.into()),
            Default::default(),
            options(&linked.at(folder)),
        );
        let mut spec = mounting(name);
        spec.name = None;
        let Mount::Volume { nocopy: said, .. } = &mut spec.request.mounts[0] else {
            unreachable!()
        };
        *said = nocopy;
        let id = engine.create(spec).unwrap().id;
        engine.start(&id)
    };
    let index = |folder: &str| std::fs::read(linked.top.join(folder).join("index.html"));
    start("bare", "v1", true).unwrap();
    assert!(index("v1").is_err(), "nocopy");
    start("web", "v1", false).unwrap();
    assert_eq!(index("v1").unwrap(), b"hello");
    std::fs::write(linked.top.join("v2/mine"), "mine").unwrap();
    start("mine", "v2", false).unwrap();
    assert!(index("v2").is_err());

    // A copy that was cut off is not taken for the person's files, nor deleted.
    let note = crate::testkit::config().state().join("filling.mine");
    doze_fs::fs::write_durably(&fs, &note, linked.at("v1").as_bytes()).unwrap();
    start("mine", "v2", false).unwrap();
    doze_fs::fs::write_durably(&fs, &note, linked.at("v2").as_bytes()).unwrap();
    let why = start("mine", "v2", false).unwrap_err();
    assert!(why.message.contains("cut off"), "{why:?}");
    assert!(linked.top.join("v2/mine").exists());
    start("mine", "v2", true).unwrap();
    std::fs::remove_file(linked.top.join("v2/mine")).unwrap();
    start("mine", "v2", false).unwrap();
    assert_eq!(index("v2").unwrap(), b"hello");
    assert!(doze_fs::fs::read_file(&fs, &note).unwrap().is_none());
}
