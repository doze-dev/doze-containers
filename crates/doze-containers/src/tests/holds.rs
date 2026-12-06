//! Requests that use the agent of a VM nothing else keeps up hold it for as long as they use it: files of a
//! container that is not running (`docker cp` both ways, `export`, `diff`, `commit`), `volume rm`, and `rm` of a
//! stopped container. As in `warm.rs`, no test waits for a race: the Mac's memory pressure turns "critical"
//! (which stops an idle VM now) in the middle of the agent's request (`State::at_call`). Without the hold the
//! VM is stopped under the request and the agent answers "unexpected EOF: the guest powered off".

use std::io::Read;
use std::sync::Arc;

use doze_containers_policy::Pressure;
use doze_containers_proto::guest::ChangeKind;
use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, Mount, RestartPolicy};

use super::life::{made, up};
use crate::engine::{CommitSpec, CreateSpec, Engine};
use crate::state::Phase;
use crate::testkit::{IMAGE, World, eventually, within};

/// From now, the agent's next `op` meets critical memory pressure half way.
fn pressed_at(op: &'static str, world: &Arc<World>, engine: &Arc<Engine<SimFs>>) {
    let pressed = Arc::clone(engine);
    world.state.lock().unwrap().at_call = Some((
        op,
        Box::new(move || pressed.host_pressure(Pressure::Critical)),
    ));
}

/// A VM that is up with a container that was made and never started, and a file in its writable layer.
fn idle() -> (Arc<World>, Arc<Engine<SimFs>>, String) {
    let (_, world, engine) = up();
    let id = made(&engine, "still", RestartPolicy::No);
    engine.agent().unwrap();
    world.state.lock().unwrap().writable = vec![
        ("/etc".into(), ChangeKind::Modified, None),
        (
            "/etc/motd".into(),
            ChangeKind::Added,
            Some(b"hello".to_vec()),
        ),
    ];
    (world, engine, id)
}

fn boots_and_stops(world: &Arc<World>) -> (u32, u32) {
    let state = world.state.lock().unwrap();
    (state.boots, state.stops)
}

/// The request was answered by the VM that was up when it came, the pressure did come in the middle of `op`,
/// and with the request over the VM (idle, under critical pressure) is stopped: the hold was let go.
fn held_then_let_go(op: &str, world: &Arc<World>, engine: &Arc<Engine<SimFs>>) {
    assert!(
        world.state.lock().unwrap().at_call.is_none(),
        "the pressure came during `{op}`"
    );
    eventually("the VM stops once the request is over", || {
        boots_and_stops(world) == (1, 1)
    });
    assert!(!engine.in_use(), "nothing holds the VM after `{op}`");
}

#[test]
fn every_files_request_of_an_idle_vm_holds_it_until_answered() {
    type Request = fn(&Arc<Engine<SimFs>>, &str) -> Result<(), String>;
    let cases: [(&'static str, Request); 4] = [
        // The root of a container never started is prepared for the request: that is the agent's too.
        ("prepare", |e, id| {
            e.path_stat(id, "/etc/motd")
                .map(|_| ())
                .map_err(|f| f.message)
        }),
        ("archive-stat", |e, id| {
            e.path_stat(id, "/etc/motd")
                .map(|_| ())
                .map_err(|f| f.message)
        }),
        ("changes", |e, id| {
            e.changes(id).map(|_| ()).map_err(|f| f.message)
        }),
        ("archive-put", |e, id| {
            e.archive_put(id, "/etc", false, None, &mut &b"a tar"[..])
                .map_err(|f| f.message)
        }),
    ];
    for (op, request) in cases {
        let (world, engine, id) = idle();
        pressed_at(op, &world, &engine);
        request(&engine, &id).unwrap_or_else(|why| panic!("across `{op}`: {why}"));
        held_then_let_go(op, &world, &engine);
    }
}

/// An archive is read after the request is answered: the stream carries the hold, and its end lets it go.
#[test]
fn an_archive_out_of_an_idle_vm_holds_it_until_its_stream_is_dropped() {
    type Open = fn(&Arc<Engine<SimFs>>, &str) -> Box<dyn crate::agent::Duplex>;
    let cases: [(&'static str, Open); 2] = [
        ("archive-get", |e, id| {
            e.archive_get(id, "/etc/motd")
                .unwrap_or_else(|f| panic!("across `archive-get`: {}", f.message))
                .1
        }),
        ("export", |e, id| {
            e.export(id)
                .unwrap_or_else(|f| panic!("across `export`: {}", f.message))
        }),
    ];
    for (op, open) in cases {
        let (world, engine, id) = idle();
        pressed_at(op, &world, &engine);
        let stream = open(&engine, &id);
        // Answered, and not read yet: still held, whatever the pressure says.
        engine.vm_tick();
        assert_eq!(boots_and_stops(&world), (1, 0), "`{op}` answered, unread");
        assert!(engine.in_use());
        // A half split from it holds as the whole does.
        let half = stream.split().unwrap();
        drop(stream);
        assert_eq!(boots_and_stops(&world), (1, 0), "`{op}`: one half left");
        if op == "archive-get" {
            let mut half = half;
            let archive = within("the archive", move || {
                let mut bytes = Vec::new();
                half.read_to_end(&mut bytes).map(|_| bytes)
            })
            .unwrap();
            assert!(archive.windows(5).any(|w| w == b"hello"));
        } else {
            drop(half);
        }
        held_then_let_go(op, &world, &engine);
    }
}

/// A commit reads many files: one hold for all of them, not a VM stopped and booted between two.
#[test]
fn a_commit_of_a_stopped_container_holds_the_vm_for_the_whole_reading() {
    let (world, engine, id) = idle();
    pressed_at("changes", &world, &engine);
    engine
        .commit(&id, &CommitSpec::default())
        .unwrap_or_else(|f| panic!("the commit: {}", f.message));
    held_then_let_go("changes", &world, &engine);
}

#[test]
fn volume_rm_holds_the_vm_while_the_agent_removes_it() {
    let (_, world, engine) = up();
    let spec = CreateSpec {
        name: Some("writer".into()),
        image: IMAGE.to_owned(),
        request: ContainerRequest {
            mounts: vec![Mount::Volume {
                name: Some("data".into()),
                target: "/data".into(),
                read_only: false,
                nocopy: false,
                subpath: None,
            }],
            ..ContainerRequest::default()
        },
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    world.exit(&id, 0);
    eventually("exited", || {
        engine.inspect(&id).unwrap().phase == Phase::Exited
    });
    engine.remove(&id, false, false).unwrap();
    assert!(
        world
            .state
            .lock()
            .unwrap()
            .volumes
            .contains(&"data".to_owned())
    );
    pressed_at("volume-remove", &world, &engine);
    engine
        .volume_remove("data")
        .unwrap_or_else(|f| panic!("across `volume-remove`: {}", f.message));
    assert!(world.state.lock().unwrap().volumes.is_empty());
    assert!(engine.volumes().is_empty());
    held_then_let_go("volume-remove", &world, &engine);
}

/// `rm` of a stopped container on a VM that is up: the agent releases its writable layer. Cut short, the layer
/// stayed on the data disk with no note of it for the next wake.
#[test]
fn rm_of_a_stopped_container_holds_an_awake_vm_while_the_agent_releases_it() {
    let (_, world, engine) = up();
    let id = made(&engine, "done", RestartPolicy::No);
    engine.start(&id).unwrap();
    world.exit(&id, 0);
    eventually("exited", || {
        engine.inspect(&id).unwrap().phase == Phase::Exited
    });
    pressed_at("release", &world, &engine);
    engine.remove(&id, false, false).unwrap();
    assert!(
        world
            .state
            .lock()
            .unwrap()
            .released
            .iter()
            .any(|(c, _)| *c == id),
        "the agent released it"
    );
    held_then_let_go("release", &world, &engine);
}

/// And it never wakes a VM for it: with the VM asleep the release is noted for the next wake, as before.
#[test]
fn rm_of_a_stopped_container_does_not_wake_a_sleeping_vm() {
    let (_, world, engine) = up();
    let id = made(&engine, "later", RestartPolicy::No);
    engine.start(&id).unwrap();
    world.exit(&id, 0);
    eventually("exited", || {
        engine.inspect(&id).unwrap().phase == Phase::Exited
    });
    engine.stop_engine().unwrap();
    engine.remove(&id, false, false).unwrap();
    assert_eq!(boots_and_stops(&world), (1, 1), "nothing booted for it");
    assert!(!engine.in_use());
}
