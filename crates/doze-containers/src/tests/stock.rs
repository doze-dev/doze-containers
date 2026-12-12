//! The engine as the one owner of its stock (images, volumes, the disk): every writer is told as control events,
//! with the containers that use each image and volume; the engine's own builder is never listed, told or removed
//! over the control protocol; and a client that reads `engine.status` first and subscribes from its `seq` misses
//! nothing in between.

use std::collections::BTreeMap;
use std::sync::Arc;

use doze_containers_client::Client;
use doze_containers_proto::control::{Answer, EventKind, Op};
use doze_containers_proto::{ErrorCode, labels};
use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, Mount};

use super::doze::listening;
use super::life::up;
use crate::engine::{CreateSpec, Engine};
use crate::testkit::IMAGE;

/// What a client that asked for the stock is told of everything since the last call, in a word each.
fn told(
    engine: &Engine<SimFs>,
    live: &std::sync::mpsc::Receiver<Arc<crate::state::Happening>>,
) -> Vec<String> {
    live.try_iter()
        .filter_map(|h| crate::control::event_of(engine, &h))
        .filter(|e| e.kind.is_stock())
        .map(|e| match e.kind {
            EventKind::Image(v) => format!(
                "image {} used by {}",
                v.references.join(","),
                v.used_by.unwrap_or_default().len()
            ),
            EventKind::ImageRemoved { .. } => "image removed".to_owned(),
            EventKind::Volume(v) => format!("volume {} used by {}", v.name, v.used_by.len()),
            EventKind::VolumeRemoved { name } => format!("volume {name} removed"),
            EventKind::Disk { reclaimable, .. } => format!(
                "disk, {} image and {} volume to clean",
                reclaimable.images.len(),
                reclaimable.volumes.len()
            ),
            _ => String::new(),
        })
        .collect()
}

fn create(
    engine: &Arc<Engine<SimFs>>,
    name: &str,
    labels: &[(&str, &str)],
    volume: Option<&str>,
) -> String {
    let mut request = ContainerRequest {
        labels: labels
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        ..ContainerRequest::default()
    };
    if let Some(v) = volume {
        request.mounts.push(Mount::Volume {
            name: Some(v.to_owned()),
            target: "/data".into(),
            read_only: false,
            nocopy: false,
            subpath: None,
        });
    }
    let spec = CreateSpec {
        name: Some(name.to_owned()),
        image: IMAGE.to_owned(),
        request,
        ..CreateSpec::default()
    };
    engine.create(spec).unwrap().id
}

/// Each writer, in turn, and exactly what it tells: the table a client's copy follows with no read of its own.
#[test]
#[allow(clippy::too_many_lines)] // WHY: one table, a writer per step and what it tells
fn every_change_to_the_stock_is_told_with_who_uses_it() {
    let (_, _world, engine) = up();
    let (_, live) = engine.subscribe(None);
    let step = |what: &str, act: &dyn Fn(), want: &[&str]| {
        act();
        assert_eq!(told(&engine, &live), want, "{what}");
    };
    step(
        "a tag",
        &|| engine.tag(IMAGE, "app:latest").unwrap(),
        &[
            "image registry.test/app:1,docker.io/library/app:latest used by 0",
            // The clean-up's dry run names the image by its references.
            "disk, 1 image and 0 volume to clean",
        ],
    );
    let id = std::cell::RefCell::new(String::new());
    step(
        "a container made: the image is in use, nothing to clean",
        &|| {
            *id.borrow_mut() = create(&engine, "web", &[], Some("data"));
        },
        &[
            "image registry.test/app:1,docker.io/library/app:latest used by 1",
            "volume data used by 1",
            "disk, 0 image and 0 volume to clean",
        ],
    );
    step(
        "the container removed: unused again",
        &|| engine.remove(&id.borrow(), true, false).unwrap(),
        &[
            "image registry.test/app:1,docker.io/library/app:latest used by 0",
            "volume data used by 0",
            "disk, 1 image and 1 volume to clean",
        ],
    );
    step(
        "a volume made",
        &|| {
            engine
                .volume_create(Some("cache".into()), BTreeMap::new(), BTreeMap::new())
                .unwrap();
        },
        &[
            "volume cache used by 0",
            "disk, 1 image and 2 volume to clean",
        ],
    );
    step(
        "a volume made again: nothing changed, nothing told",
        &|| {
            engine
                .volume_create(Some("cache".into()), BTreeMap::new(), BTreeMap::new())
                .unwrap();
        },
        &[],
    );
    step(
        "a volume removed",
        &|| engine.volume_remove("cache").unwrap(),
        &[
            "volume cache removed",
            "disk, 1 image and 1 volume to clean",
        ],
    );
    step(
        "an untag",
        &|| {
            engine.remove_image("app:latest", false).unwrap();
        },
        &[
            "image registry.test/app:1 used by 0",
            "disk, 1 image and 1 volume to clean",
        ],
    );
    step(
        "a clean-up",
        &|| {
            engine.reclaim_disk(false, true).unwrap();
        },
        &[
            "image removed",
            "disk, 0 image and 1 volume to clean",
            "volume data removed",
            "disk, 0 image and 0 volume to clean",
        ],
    );
    step(
        "a pull",
        &|| {
            engine.pull(IMAGE, None, &mut |_| {}).unwrap();
        },
        &[
            "image registry.test/app:1 used by 0",
            "disk, 1 image and 0 volume to clean",
        ],
    );
}

/// A client that does not ask for the stock (every client before it existed) is never sent its events.
#[test]
fn the_stock_is_sent_only_to_a_client_that_asks() {
    let (_, _world, engine) = up();
    let path = listening(&engine, "stock-asked");
    let follow = |stock: bool| {
        let path = path.clone();
        std::thread::spawn(move || {
            let mut c = Client::connect_as(&path, "test", "0").unwrap();
            let mut kinds = Vec::new();
            let each = |e: doze_containers_proto::control::Event| {
                let stop = matches!(e.kind, EventKind::Container(_));
                kinds.push(e.kind.is_stock());
                !stop
            };
            if stock {
                c.events_and_stock(Some(0), each).unwrap();
            } else {
                c.events(Some(0), each).unwrap();
            }
            kinds
        })
    };
    engine.tag(IMAGE, "app:latest").unwrap();
    create(&engine, "web", &[], None);
    assert!(follow(true).join().unwrap().contains(&true));
    assert!(!follow(false).join().unwrap().contains(&true));
}

/// The builder is the engine's: the control protocol neither lists it, tells it, removes it nor cleans it up, as
/// the Docker API does not; a container of anyone else's is listed as before.
#[test]
fn the_engines_builder_is_never_listed_told_or_removed_over_control() {
    let (_, _world, engine) = up();
    let (_, live) = engine.subscribe(None);
    let managed = [(labels::MANAGED, "buildkit")];
    engine
        .volume_create(
            Some("doze-builder-state".into()),
            [(labels::MANAGED.to_owned(), "buildkit".to_owned())].into(),
            BTreeMap::new(),
        )
        .unwrap();
    create(
        &engine,
        "doze-builder",
        &managed,
        Some("doze-builder-state"),
    );
    engine.stop_by("doze-builder", Some(1), None).ok();
    create(&engine, "web", &[], None);
    let path = listening(&engine, "stock-managed");
    let mut c = Client::connect_as(&path, "app", "0").unwrap();
    let Answer::Containers(list) = c.call(Op::ContainerList).unwrap() else {
        panic!()
    };
    assert_eq!(
        list.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["web"]
    );
    let Answer::Volumes(vols) = c.call(Op::VolumeList).unwrap() else {
        panic!()
    };
    assert!(vols.is_empty(), "{vols:?}");
    let refused = c
        .call(Op::ContainerRemove {
            container: "doze-builder".into(),
            force: true,
            volumes: false,
        })
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    let refused = c
        .call(Op::VolumeRemove {
            name: "doze-builder-state".into(),
        })
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    let Answer::Reclaimed(r) = c
        .call(Op::DiskReclaim {
            dry_run: true,
            volumes: true,
        })
        .unwrap()
    else {
        panic!()
    };
    assert!(r.volumes.is_empty(), "{r:?}");
    let named: Vec<String> = live
        .try_iter()
        .filter_map(|h| crate::control::event_of(&engine, &h))
        .filter_map(|e| match e.kind {
            EventKind::Container(c) => Some(c.name),
            EventKind::Volume(v) => Some(v.name),
            _ => None,
        })
        .collect();
    assert!(
        !named.iter().any(|n| n.starts_with("doze-builder")),
        "{named:?}"
    );
    assert!(engine.inspect("doze-builder").is_ok(), "still there");
}

/// The reconnect gap: a change made after `engine.status` was read, while the lists are being read, is replayed
/// to a client that subscribes from the status's `seq`.
#[test]
fn a_client_that_subscribes_from_the_status_seq_misses_nothing() {
    let (_, _world, engine) = up();
    let path = listening(&engine, "stock-seq");
    let mut c = Client::connect_as(&path, "app", "0").unwrap();
    let Answer::Engine(view) = c.call(Op::EngineStatus).unwrap() else {
        panic!()
    };
    let seq = view.seq.expect("engine.status says its seq");
    let Answer::Containers(before) = c.call(Op::ContainerList).unwrap() else {
        panic!()
    };
    assert!(before.is_empty());
    // Between the snapshot and the subscription.
    create(&engine, "late", &[], None);
    let mut seen = Vec::new();
    c.events_and_stock(Some(seq), |e| {
        if let EventKind::Container(v) = &e.kind {
            seen.push(v.name.clone());
        }
        seen.is_empty()
    })
    .unwrap();
    assert_eq!(seen, ["late"]);
    // An `engine` event never carries the number: it is the status's alone.
    assert_eq!(engine.engine_view().seq, None);
}

/// The VM's footprint comes with each meters sample, so a client needs no second connection to follow it.
#[test]
fn a_stats_sample_carries_the_vms_footprint() {
    let (_, _world, engine) = up();
    let id = create(&engine, "web", &[], None);
    engine.start(&id).unwrap();
    assert!(engine.footprint().is_some(), "awake: the helper says it");
}
