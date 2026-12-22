//! What the engine tells of itself and of what it holds besides the wakes: its own memory, what a first
//! connection waits with everything asleep, a container's memory as last sampled, and when a volume nothing
//! uses was last used. Each is measured or absent; none is estimated.

use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::control::{ContainerPhase, ContainerView, Sleep};
use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, Mount, NetworkMode};

use super::net::{on, up};
use super::ports::{PORTS, ask, free_port};
use super::waking::sleeper;
use super::whole::timed;
use crate::engine::{CreateSpec, Engine, Trigger};
use crate::testkit::{IMAGE, World, config, engine as open, eventually};

fn view(engine: &Engine<SimFs>, id: &str) -> ContainerView {
    engine.view(&engine.inspect(id).unwrap())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn the_engine_says_what_its_own_process_holds_and_measures_again_only_when_that_is_old() {
    let (_, _world, engine) = up();
    let first = engine
        .engine_view()
        .daemon_bytes
        .expect("measured on this system");
    assert!((1 << 20..8 << 30).contains(&first), "{first} bytes");
    // This process grows by 64 MiB that it touches: a measurement taken now would be larger.
    let grown = vec![1u8; 64 << 20];
    assert_eq!(
        engine.engine_view().daemon_bytes,
        Some(first),
        "told as last measured, not measured again within the freshness"
    );
    assert!(grown.iter().map(|b| u64::from(*b)).sum::<u64>() > 0);
}

/// On the injected clock (a boot of the VM is 431 ms, a start 271 ms): only a connection that finds the
/// container and the VM asleep is such a wait.
#[test]
fn what_a_first_connection_waits_with_everything_asleep_is_the_median_of_real_ones() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = open(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    timed(&engine, &world);
    let (web_port, port) = (free_port(), free_port());
    let web = sleeper(&engine, &world, "web", &format!("127.0.0.1:{web_port}:80"));
    let id = sleeper(&engine, &world, "pg", &format!("127.0.0.1:{port}:80"));
    let worker = sleeper(&engine, &world, "worker", "");
    assert_eq!(engine.engine_view().connect_wakes_in_ms, None, "none yet");

    // The VM awake: a connection wakes the container alone. Not one.
    assert_eq!(ask(web_port).unwrap(), b"pong");
    assert_eq!(engine.inspect(&web).unwrap().wakes, 1);
    assert_eq!(engine.engine_view().connect_wakes_in_ms, None);

    // Everything asleep, woken by `start`: a whole wait, but nobody's connection. Not one.
    engine.stop_engine().unwrap();
    engine.rouse(&worker, Trigger::Start).unwrap();
    assert_eq!(engine.engine_view().connect_wakes_in_ms, None);

    // Everything asleep, and a connection: the VM's wake and the container's start together.
    engine.stop_engine().unwrap();
    assert_eq!(ask(port).unwrap(), b"pong");
    assert_eq!(engine.inspect(&id).unwrap().wakes, 1);
    assert_eq!(engine.engine_view().connect_wakes_in_ms, Some(702));
    assert_eq!(
        engine.engine_view().wakes_in_ms,
        Some(431),
        "the VM's alone"
    );

    // Kept for the daemon that comes next.
    engine.stop_engine().unwrap();
    drop(engine);
    let later = open(&fs, &world, config());
    assert_eq!(later.engine_view().connect_wakes_in_ms, Some(702));
}

#[test]
fn a_containers_memory_is_its_last_sample_while_it_runs_or_dozes_and_absent_otherwise() {
    let (_, world, engine) = up();
    let id = on(&engine, "pg", NetworkMode::Bridge, "", Sleep::After(3600));
    let asked = || world.state.lock().unwrap().stats_asked;
    // A second after its start the engine takes one sample of its own, so the list need not wait for a meter.
    eventually("the first sample after the start", || {
        view(&engine, &id).memory_bytes == Some(7 << 20)
    });
    assert_eq!(asked(), 1, "one sample, the start's");
    view(&engine, &id);
    assert_eq!(asked(), 1, "and the list asks the agent nothing");

    // A sample the engine takes for something else (here what a `stats` stream asks) is what the list shows.
    engine.stats_all().unwrap();
    assert_eq!(view(&engine, &id).memory_bytes, Some(7 << 20));
    assert_eq!(asked(), 2);

    // Frozen, it still holds it.
    let agent = engine.lock().agent.clone().unwrap();
    engine.freeze_idle(&id, &agent);
    assert_eq!(view(&engine, &id).phase, ContainerPhase::Dozing);
    assert_eq!(view(&engine, &id).memory_bytes, Some(7 << 20));
    engine.rouse(&id, Trigger::Attach).unwrap();

    // A sample too old to be what it holds now is left out.
    let old = Instant::now().checked_sub(Duration::from_secs(91)).unwrap();
    engine.lock().runtime.get_mut(&id).unwrap().memory = Some((7 << 20, old));
    assert_eq!(view(&engine, &id).memory_bytes, None);

    // Exited, it holds nothing; started again, the last run's sample is not this one's until its own first.
    engine.stats_all().unwrap();
    engine.stop(&id, Some(1)).unwrap();
    assert_eq!(view(&engine, &id).memory_bytes, None);
    engine.start(&id).unwrap();
    assert_eq!(view(&engine, &id).memory_bytes, None);
    eventually("the new run's first sample", || {
        view(&engine, &id).memory_bytes == Some(7 << 20)
    });
}

#[test]
fn a_sleeping_container_has_no_memory_now_and_keeps_what_it_held() {
    let (_, world, engine) = up();
    let id = sleeper(&engine, &world, "pg", "");
    let asleep = view(&engine, &id);
    assert_eq!(asleep.phase, ContainerPhase::Asleep);
    assert_eq!(asleep.memory_bytes, None);
    assert_eq!(asleep.last_memory_bytes, Some(7 << 20));
}

fn with_volume(engine: &Arc<Engine<SimFs>>, name: &str, volume: &str) -> String {
    let spec = CreateSpec {
        name: Some(name.to_owned()),
        image: IMAGE.to_owned(),
        request: ContainerRequest {
            mounts: vec![Mount::Volume {
                name: Some(volume.to_owned()),
                target: "/data".into(),
                read_only: false,
                nocopy: false,
                subpath: None,
            }],
            ..ContainerRequest::default()
        },
        ..CreateSpec::default()
    };
    engine.create(spec).unwrap().id
}

/// `disk.reclaim`'s volumes, by name, with when each was last used.
fn unused(engine: &Arc<Engine<SimFs>>) -> Vec<(String, Option<u64>)> {
    let would = engine.reclaim_disk(true, true).unwrap();
    would
        .volumes
        .into_iter()
        .map(|v| (v.name, v.last_used_ms))
        .collect()
}

#[test]
fn a_volume_nothing_uses_says_when_the_last_container_that_mounted_it_stopped() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = open(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    for name in ["old_pgdata", "never", "planned"] {
        engine
            .volume_create(Some(name.into()), Default::default(), Default::default())
            .unwrap();
    }
    let ran = with_volume(&engine, "pg", "old_pgdata");
    let never_started = with_volume(&engine, "draft", "planned");
    engine.start(&ran).unwrap();
    world.exit(&ran, 0);
    eventually("exited", || {
        engine.inspect(&ran).unwrap().finished_ms.is_some()
    });
    let stopped = engine.inspect(&ran).unwrap().finished_ms.unwrap();
    assert_eq!(
        unused(&engine),
        [("never".to_owned(), None)],
        "the other two are in use"
    );

    engine.remove(&ran, false, false).unwrap();
    engine.remove(&never_started, false, false).unwrap();
    let expected = [
        ("never".to_owned(), None),
        ("old_pgdata".to_owned(), Some(stopped)),
        ("planned".to_owned(), None),
    ];
    assert_eq!(
        unused(&engine),
        expected,
        "a container that never started mounted nothing"
    );

    // Kept for the daemon that comes next; gone with the volume.
    drop(engine);
    let later = open(&fs, &world, config());
    assert_eq!(unused(&later), expected);
    later.volume_remove("old_pgdata").unwrap();
    later
        .volume_create(
            Some("old_pgdata".into()),
            Default::default(),
            Default::default(),
        )
        .unwrap();
    let again = with_volume(&later, "pg2", "planned");
    later.remove(&again, false, false).unwrap();
    assert_eq!(
        unused(&later),
        [
            ("never".to_owned(), None),
            ("old_pgdata".to_owned(), None),
            ("planned".to_owned(), None)
        ],
        "a new volume of an old name was never used"
    );
}

/// `docker stats` opens one stream per container, and each asked the agent about every container: 20 shown
/// were 20 requests and 400 container samples a second. Askers of one container each now share one answer.
#[test]
fn askers_of_one_container_each_share_one_answer_of_the_agent() {
    let (_, world, engine) = up();
    let ids: Vec<String> = (0..5)
        .map(|n| {
            on(
                &engine,
                &format!("c{n}"),
                NetworkMode::Bridge,
                "",
                Sleep::Default,
            )
        })
        .collect();
    let asked = || world.state.lock().unwrap().stats_asked;
    // Each start is followed, a second on, by one sample of the engine's own: let those pass first.
    eventually("every first sample", || {
        ids.iter()
            .all(|id| view(&engine, id).memory_bytes.is_some())
    });
    std::thread::sleep(Duration::from_millis(1200));
    let before = asked();
    for id in &ids {
        assert!(engine.stats(id).is_some());
    }
    assert_eq!(asked() - before, 1, "one request for the five of them");
    // The next tick of a client that samples every second asks again.
    std::thread::sleep(std::time::Duration::from_millis(600));
    assert!(engine.stats(&ids[0]).is_some());
    assert_eq!(asked() - before, 2);
}
