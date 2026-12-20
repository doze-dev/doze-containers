//! What Doze asks of the engine (integration plan W2): `engine.stop` refusing while containers run, and with
//! `exit`; the `stats` stream, which is not a use; the sleep fields `doze top` reads; `disk.reclaim`.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use doze_containers_client::Client;
use doze_containers_proto::ErrorCode;
use doze_containers_proto::control::{ContainerPhase, Sleep};
use doze_fs::sim::SimFs;
use doze_runspec::RestartPolicy;

use super::life::{made, up};
use crate::engine::{CreateSpec, Engine};
use crate::testkit::{IMAGE, eventually};

/// The engine's sockets served on a real Unix socket (the engine itself on the simulated disk).
pub(super) fn listening(engine: &Arc<Engine<SimFs>>, name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dzw2-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("engine.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let engine = Arc::clone(engine);
    std::thread::spawn(move || crate::serve::accept(&engine, &listener));
    path
}

#[test]
fn engine_stop_refuses_while_containers_run_unless_forced_and_exit_is_asked_after() {
    let (_fs, world, engine) = up();
    let id = made(&engine, "web", RestartPolicy::No);
    engine.start(&id).unwrap();
    let since = engine.engine_view().since_ms.expect("the wake is dated");
    let refused = engine.engine_stop(false, true).unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(
        refused.message.contains("1 container is running (web)"),
        "{}",
        refused.message
    );
    assert!(world.running().contains(&id), "nothing was stopped");
    assert!(!engine.exit_asked(), "a refused stop asks no exit");
    let view = engine.engine_stop(true, true).unwrap();
    assert!(world.running().is_empty() && !world.state.lock().unwrap().vm_up);
    assert!(engine.exit_asked());
    assert!(
        view.since_ms.is_some_and(|at| at >= since),
        "the sleep is dated"
    );
    // With nothing running, no force is needed.
    let (_fs, _world, engine) = up();
    engine.engine_stop(false, false).unwrap();
    assert!(!engine.exit_asked());
}

#[test]
fn a_container_put_to_sleep_says_when_and_what_it_held_and_counts_its_wakes() {
    let (_, world, engine) = up();
    let spec = CreateSpec {
        name: Some("svc".into()),
        image: IMAGE.into(),
        sleep: Sleep::After(0),
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    eventually("it is put to sleep", || {
        engine.inspect(&id).unwrap().asleep && world.running().is_empty()
    });
    let view = engine.view(&engine.inspect(&id).unwrap());
    assert_eq!(view.phase, ContainerPhase::Asleep);
    let refused = engine.remove(&id, false, false).unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(
        refused.message.contains("container is running (asleep)"),
        "{refused:?}"
    );
    assert!(engine.inspect(&id).unwrap().asleep, "left as it was");
    assert!(view.slept_at_ms.is_some_and(|at| at > 0));
    assert_eq!(
        view.last_memory_bytes,
        Some(7 << 20),
        "the fake agent's 7 MiB"
    );
    assert_eq!(view.wakes, 0);
    engine.rouse(&id, crate::engine::Trigger::Start).unwrap();
    let view = engine.view(&engine.inspect(&id).unwrap());
    assert_eq!(view.wakes, 1);
    assert_eq!(view.slept_at_ms, None, "awake: no time asleep");
    assert_eq!(
        view.last_memory_bytes,
        Some(7 << 20),
        "kept for the next time it sleeps"
    );
}

#[test]
fn disk_reclaim_says_exactly_what_goes_and_a_dry_run_removes_nothing() {
    let (_, _world, engine) = up();
    let id = made(&engine, "keeps", RestartPolicy::No);
    engine
        .volume_create(Some("spare".into()), Default::default(), Default::default())
        .unwrap();
    let nothing = engine.reclaim_disk(true, false).unwrap();
    assert!(
        nothing.images.is_empty(),
        "a container uses the image: {nothing:?}"
    );
    assert!(nothing.volumes.is_empty(), "volumes only when asked");
    engine.remove(&id, false, false).unwrap();
    let held = engine.images()[0].bytes();
    let would = engine.reclaim_disk(true, true).unwrap();
    assert!(would.dry_run);
    assert_eq!(would.images.len(), 1);
    assert_eq!(
        would.images[0].bytes, held,
        "its layers, which nothing else holds"
    );
    assert_eq!(would.images[0].references.len(), 1);
    assert_eq!(would.volumes.len(), 1);
    assert_eq!(would.volumes[0].name, "spare");
    assert_eq!(would.bytes, held);
    assert_eq!(engine.images().len(), 1, "a dry run removes nothing");
    let went = engine.reclaim_disk(false, true).unwrap();
    assert_eq!(
        (went.images.clone(), went.volumes.clone()),
        (would.images, would.volumes)
    );
    assert!(!went.dry_run);
    assert!(engine.images().is_empty());
    assert!(engine.volumes().is_empty());
    assert_eq!(engine.disk().images_bytes, 0, "the layers went with it");
}

#[test]
fn a_stats_stream_sends_nothing_while_asleep_samples_when_awake_and_keeps_nothing_up() {
    let (_, world, engine) = up();
    let path = listening(&engine, "stats");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut client = Client::connect(&path).unwrap();
        let _ = client.stats(Some(250), |at_ms, view| tx.send((at_ms, view)).is_ok());
    });
    eventually("the stream's connection does not hold the daemon", || {
        engine.may_exit()
    });
    assert!(
        rx.recv_timeout(Duration::from_millis(700)).is_err(),
        "the VM sleeps: nothing is sent"
    );
    assert_eq!(
        world.state.lock().unwrap().stats_asked,
        0,
        "and nothing asked"
    );
    assert!(!world.state.lock().unwrap().vm_up, "nor woken");
    let id = made(&engine, "busy", RestartPolicy::No);
    engine.start(&id).unwrap();
    let (first, second) = (
        rx.recv_timeout(Duration::from_secs(10)).unwrap().1,
        rx.recv_timeout(Duration::from_secs(10)).unwrap().1,
    );
    assert_eq!(first.containers[0].id, id);
    assert_eq!(first.containers[0].memory_bytes, 7 << 20);
    assert_eq!(
        first.containers[0].cpu_percent, None,
        "no sample before the first"
    );
    assert!(second.containers[0].cpu_percent.is_some());
    world.exit(&id, 0);
    eventually("it ended and the daemon may go, the stream open", || {
        engine.may_exit()
    });
}

#[test]
fn a_connection_that_ends_with_a_stats_stream_open_gives_back_exactly_its_hold() {
    let (_, _world, engine) = up();
    let path = listening(&engine, "ends");
    for _ in 0..3 {
        let mut stream = std::os::unix::net::UnixStream::connect(&path).unwrap();
        stream
            .write_all(b"{\"hello\":{\"proto\":1,\"client\":\"test\"}}\n{\"id\":1,\"op\":\"stats\",\"interval_ms\":250}\n")
            .unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        line.clear();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line.trim_end(), r#"{"id":1,"ok":{"done":{}}}"#);
        drop(reader);
        drop(stream);
    }
    eventually(
        "nothing is held once the connections and their streams end",
        || !engine.in_use(),
    );
    std::thread::sleep(Duration::from_millis(600));
    assert!(
        !engine.in_use(),
        "and nothing is taken again when the streams end"
    );
}

/// `docker container prune` (and `docker system prune`, which asks it) leaves a doze stack's containers: the stack
/// owns them, stopped or not. Others go as Docker has it.
#[test]
fn a_prune_never_removes_a_stack_container() {
    let (_fs, _world, engine) = up();
    let make = |name: &str, stack: Option<&str>| {
        let mut request = doze_runspec::ContainerRequest::default();
        if let Some(s) = stack {
            request.labels.insert("dev.doze.stack".into(), s.into());
        }
        let spec = CreateSpec {
            name: Some(name.into()),
            image: IMAGE.into(),
            request,
            stack: stack.map(str::to_owned),
            ..CreateSpec::default()
        };
        engine.create(spec).unwrap().id
    };
    let mail = make("post-mail", Some("post"));
    let loose = make("loose", None);
    let socket = listening(&engine, "prune");
    let mut conn = std::os::unix::net::UnixStream::connect(&socket).unwrap();
    conn.write_all(b"POST /v1.47/containers/prune HTTP/1.1\r\nHost: docker\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut answer = String::new();
    std::io::Read::read_to_string(&mut conn, &mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(
        answer.contains(&loose) && !answer.contains(&mail),
        "{answer}"
    );
    assert!(engine.inspect(&mail).is_ok(), "the stack's container stays");
    assert!(engine.inspect(&loose).is_err(), "the other goes");
}

/// A stack's volume holds its data: `disk.reclaim` with volumes and Docker's `volume prune --all` leave it, even
/// with no container mounting it. Another unused volume goes.
#[test]
fn no_clean_up_removes_a_stack_volume() {
    let (_fs, _world, engine) = up();
    let labels: std::collections::BTreeMap<String, String> =
        [("dev.doze.stack".to_owned(), "post".to_owned())].into();
    for name in ["post-mail-data", "post-push-data"] {
        engine
            .volume_create(Some(name.into()), labels.clone(), Default::default())
            .unwrap();
    }
    engine
        .volume_create(Some("spare".into()), Default::default(), Default::default())
        .unwrap();
    let would = engine.reclaim_disk(true, true).unwrap();
    let names: Vec<_> = would.volumes.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["spare"], "the dry run lists only what goes");
    engine.reclaim_disk(false, true).unwrap();
    let left: Vec<_> = engine.volumes().into_iter().map(|v| v.0.name).collect();
    assert_eq!(left, ["post-mail-data", "post-push-data"]);
    assert!(engine.volume_prune(true, &|_| true).unwrap().is_empty());
    assert_eq!(engine.volumes().len(), 2);
}

/// Audit 2026-12-09 (cli-11, cli-12, tui-09): volumes were measured only for `docker system df`, so `dzc clean`
/// asked to remove "1 volume, 0 B" that held 20 MB, and `volume.list` said every volume held 0 B. Asked while the
/// VM is awake, they are measured (asking wakes nothing); asleep, the last sizes are said.
#[test]
fn volumes_say_what_they_hold_awake_and_asleep() {
    use doze_containers_proto::control::{Answer, Op};
    let (_, world, engine) = up();
    let id = made(&engine, "keeps", RestartPolicy::No);
    engine.start(&id).unwrap();
    engine
        .volume_create(Some("spare".into()), Default::default(), Default::default())
        .unwrap();
    {
        let mut state = world.state.lock().unwrap();
        state.volumes.push("spare".into());
        state.volume_bytes.insert("spare".into(), 20 << 20);
    }
    let socket = listening(&engine, "volsize");
    let mut client = Client::connect_as(&socket, "cli", "0").unwrap();
    let said = |client: &mut Client| {
        let Answer::Volumes(listed) = client.call(Op::VolumeList).unwrap() else {
            panic!("volume.list")
        };
        let Answer::Disk(disk) = client.call(Op::DiskUsage).unwrap() else {
            panic!("disk.usage")
        };
        let Answer::Reclaimed(would) = client
            .call(Op::DiskReclaim {
                dry_run: true,
                volumes: true,
            })
            .unwrap()
        else {
            panic!("disk.reclaim")
        };
        (listed[0].bytes, disk.volumes_bytes, would.volumes[0].bytes)
    };
    assert_eq!(said(&mut client), (20 << 20, 20 << 20, 20 << 20));
    // Written to since, then asleep: measured before the VM stopped, and said from then on.
    world
        .state
        .lock()
        .unwrap()
        .volume_bytes
        .insert("spare".into(), 30 << 20);
    engine.engine_stop(true, false).unwrap();
    assert!(!world.state.lock().unwrap().vm_up);
    assert_eq!(said(&mut client), (30 << 20, 30 << 20, 30 << 20));
    assert!(!world.state.lock().unwrap().vm_up, "asking woke nothing");
}

#[test]
fn a_sleep_label_gives_the_rule_to_a_container_doze_makes_too() {
    let (_, _world, engine) = up();
    let labelled = |name: &str, said: &str| {
        let mut spec = CreateSpec {
            name: Some(name.into()),
            image: IMAGE.into(),
            ..CreateSpec::default()
        };
        spec.request
            .labels
            .insert(doze_containers_proto::labels::SLEEP.into(), said.into());
        engine.create(spec)
    };
    assert_eq!(labelled("soon", "90").unwrap().sleep, Sleep::After(90));
    assert_eq!(labelled("up", "never").unwrap().sleep, Sleep::Never);
    assert_eq!(
        labelled("odd", "soonish").unwrap_err().code,
        ErrorCode::Invalid
    );
}
