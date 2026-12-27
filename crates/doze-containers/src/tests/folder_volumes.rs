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
    let (_fs, world, engine) = up();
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
    let (_fs, world, engine) = up();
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
    engine.start(&pg.id).unwrap();
    let state = world.state.lock().unwrap();
    let start = state.last_start.as_ref().unwrap()["plan"]["mounts"].to_string();
    assert!(
        start.contains("pgdata") && !start.contains(&device),
        "{start}"
    );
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
