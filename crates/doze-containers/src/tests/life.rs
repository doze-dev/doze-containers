//! A container's life against a fake guest: pull, create, start, output, exit, stop, restart policy, removal, the
//! VM's own sleep, and a daemon that goes away and comes back.

use std::sync::Arc;

use doze_containers_proto::ErrorCode;
use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, RestartPolicy};

use crate::engine::life::WaitFor;
use crate::engine::{CreateSpec, Engine};
use crate::state::Phase;
use crate::streams::{LogOptions, send_logs};
use crate::testkit::{IMAGE, World, config, engine, eventually};

fn made(engine: &Arc<Engine<SimFs>>, name: &str, restart: RestartPolicy) -> String {
    let request = ContainerRequest {
        restart,
        ..ContainerRequest::default()
    };
    let spec = CreateSpec {
        name: Some(name.to_owned()),
        image: IMAGE.to_owned(),
        request,
        ..CreateSpec::default()
    };
    engine.create(spec).unwrap().id
}

fn up() -> (SimFs, Arc<World>, Arc<Engine<SimFs>>) {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    (fs, world, engine)
}

fn phase(engine: &Engine<SimFs>, id: &str) -> Phase {
    engine.inspect(id).unwrap().phase
}

fn log_text(engine: &Engine<SimFs>, id: &str) -> String {
    let mut out = Vec::new();
    let options = LogOptions {
        framed: false,
        ..LogOptions::default()
    };
    send_logs(engine, id, &options, &mut out, &|| false).unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn a_pull_and_everything_read_from_stored_state_leave_the_vm_asleep() {
    let (_, world, engine) = up();
    let image = engine.image(IMAGE).unwrap();
    assert_eq!(image.layers.len(), 1);
    assert_eq!(engine.images().len(), 1);
    let id = made(&engine, "web", RestartPolicy::No);
    let started = std::time::Instant::now();
    for _ in 0..100 {
        assert_eq!(engine.list().len(), 1);
        assert_eq!(engine.inspect("web").unwrap().id, id);
        let _ = (
            engine.engine_view(),
            engine.disk(),
            engine.volumes(),
            engine.subscribe(Some(0)),
        );
    }
    assert!(
        started.elapsed().as_millis() < 2000,
        "100 rounds of list, inspect, status, disk, events: {:?}",
        started.elapsed()
    );
    assert_eq!(
        world.state.lock().unwrap().boots,
        0,
        "nothing that reads stored state wakes the VM"
    );
    assert_eq!(
        engine.resolve(&id[..6]).unwrap(),
        id,
        "a prefix of the id names it"
    );
    assert_eq!(
        engine.inspect("/web").unwrap().id,
        id,
        "so does Docker's slash"
    );
}

#[test]
fn a_container_runs_writes_exits_and_is_removed() {
    let (_, world, engine) = up();
    let id = made(&engine, "job", RestartPolicy::No);
    assert_eq!(engine.start("job").unwrap().phase, Phase::Running);
    assert_eq!(world.running(), vec![id.clone()]);
    assert_eq!(engine.start("job").unwrap_err().code, ErrorCode::Unchanged);
    world.output(&id, 1, b"one\ntw");
    world.output(&id, 2, b"oops\n");
    world.output(&id, 1, b"o\n");
    world.exit(&id, 3);
    assert_eq!(
        engine.wait("job", WaitFor::NotRunning, &|| false).unwrap(),
        3
    );
    let record = engine.inspect("job").unwrap();
    assert_eq!((record.phase, record.exit_code), (Phase::Exited, Some(3)));
    let text = log_text(&engine, &id);
    assert!(
        text.contains("one\n") && text.contains("two\n") && text.contains("oops\n"),
        "{text:?}"
    );
    assert!(
        world.holds(&id),
        "an exited container keeps its root until it is removed"
    );
    engine.remove("job", false, false).unwrap();
    assert!(!world.holds(&id) && engine.inspect("job").is_err());
    assert_eq!(
        engine.remove("job", false, false).unwrap_err().code,
        ErrorCode::NotFound
    );
}

#[test]
fn stop_asks_then_kills_and_a_running_container_is_not_removed_without_force() {
    let (_, world, engine) = up();
    let polite = made(&engine, "polite", RestartPolicy::Always);
    let stubborn = made(&engine, "stubborn", RestartPolicy::No);
    world.state.lock().unwrap().stubborn.push(stubborn.clone());
    engine.start("polite").unwrap();
    engine.start("stubborn").unwrap();
    assert_eq!(
        engine.remove("polite", false, false).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(
        engine.stop("polite", Some(5)).unwrap().exit_code,
        Some(143),
        "SIGTERM was enough"
    );
    assert_eq!(
        engine.stop("stubborn", Some(0)).unwrap().exit_code,
        Some(137),
        "SIGKILL after the grace"
    );
    assert_eq!(
        engine.stop("polite", None).unwrap_err().code,
        ErrorCode::Unchanged
    );
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(
        phase(&engine, &polite),
        Phase::Exited,
        "a container the user stopped is not restarted by `always`"
    );
    engine.start("stubborn").unwrap();
    engine.remove("stubborn", true, false).unwrap();
    assert!(!world.holds(&stubborn));
}

#[test]
fn on_failure_restarts_as_often_as_it_says_and_no_more() {
    let (_, world, engine) = up();
    let id = made(
        &engine,
        "flaky",
        RestartPolicy::OnFailure { max_retries: 2 },
    );
    engine.start("flaky").unwrap();
    for round in 1..=2 {
        world.exit(&id, 1);
        eventually("the policy restarts it", || {
            engine.inspect(&id).unwrap().restart_count == round
                && phase(&engine, &id) == Phase::Running
        });
    }
    world.exit(&id, 1);
    eventually("it exits for good", || phase(&engine, &id) == Phase::Exited);
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(phase(&engine, &id), Phase::Exited, "two retries, not three");
    assert_eq!(engine.inspect(&id).unwrap().restart_count, 2);
}

#[test]
fn a_run_with_rm_is_gone_when_it_exits_and_its_waiter_still_gets_the_code() {
    let (_, world, engine) = up();
    let spec = CreateSpec {
        name: Some("once".into()),
        image: IMAGE.into(),
        auto_remove: true,
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    let waiter = {
        let (engine, id) = (Arc::clone(&engine), id.clone());
        std::thread::spawn(move || engine.wait(&id, WaitFor::Removed, &|| false))
    };
    engine.start(&id).unwrap();
    world.exit(&id, 9);
    assert_eq!(waiter.join().unwrap().unwrap(), 9);
    assert!(engine.inspect(&id).is_err() && !world.holds(&id));
}

#[test]
fn the_vm_stops_after_its_warm_window_and_the_next_start_boots_it_again() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut settings = config();
    settings.warm_ms = 40;
    let engine = engine(&fs, &world, settings);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let id = made(&engine, "short", RestartPolicy::No);
    engine.start(&id).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(120));
    assert!(
        world.state.lock().unwrap().vm_up,
        "a running container holds the VM past any window"
    );
    world.exit(&id, 0);
    eventually("the VM stops", || !world.state.lock().unwrap().vm_up);
    assert_eq!(phase(&engine, &id), Phase::Exited);
    assert!(
        engine.may_exit(),
        "nothing runs and nobody is connected: the daemon may go"
    );
    engine.start(&id).unwrap();
    assert_eq!(world.state.lock().unwrap().boots, 2);
    assert!(!engine.may_exit(), "a running container keeps the daemon");
}

#[test]
fn a_daemon_that_comes_back_takes_up_what_runs_and_records_what_ended_meanwhile() {
    let (fs, world, engine) = up();
    let stays = made(&engine, "stays", RestartPolicy::No);
    let ends = made(&engine, "ends", RestartPolicy::No);
    let again = made(&engine, "again", RestartPolicy::Always);
    for name in ["stays", "ends", "again"] {
        engine.start(name).unwrap();
    }
    // The daemon goes away: its connection to the agent closes, the VM and its containers stay.
    engine.hand_over();
    world.state.lock().unwrap().calls.clear();
    crate::agent::Agent::close(&*engine.agent().unwrap());
    drop(engine);
    world.exit(&ends, 4);
    world.exit(&again, 1);
    let engine = crate::testkit::engine(&fs.process_restart(), &world, config());
    assert_eq!(
        phase(&engine, &ends),
        Phase::Running,
        "stored state still says what the last daemon knew"
    );
    engine.resume();
    eventually("the exit that nobody heard is recorded", || {
        phase(&engine, &ends) == Phase::Exited
    });
    assert_eq!(engine.inspect(&ends).unwrap().exit_code, Some(4));
    assert_eq!(phase(&engine, &stays), Phase::Running);
    eventually(
        "the restart policy is applied to what ended meanwhile",
        || world.running().contains(&again),
    );
    assert_eq!(
        world.state.lock().unwrap().boots,
        1,
        "the VM was found, not booted again"
    );
    assert!(
        world
            .state
            .lock()
            .unwrap()
            .calls
            .iter()
            .any(|c| c == "list"),
        "the agent was asked what it holds"
    );
    world.output(&stays, 1, b"still here\n");
    eventually(
        "the stream of an adopted container is carried again",
        || log_text(&engine, &stays).contains("still here"),
    );
}

#[test]
fn a_vm_that_dies_takes_its_containers_with_it_and_the_next_request_boots_another() {
    let (_, world, engine) = up();
    let id = made(&engine, "lost", RestartPolicy::No);
    engine.start(&id).unwrap();
    world.crash();
    eventually("the container is recorded as lost", || {
        phase(&engine, &id) == Phase::Exited
    });
    assert_eq!(engine.inspect(&id).unwrap().exit_code, Some(255));
    engine.start(&id).unwrap();
    assert_eq!(
        (world.state.lock().unwrap().boots, phase(&engine, &id)),
        (2, Phase::Running)
    );
}

#[test]
fn a_sleeping_container_is_running_to_its_clients_and_wakes_on_use() {
    let (_, world, engine) = up();
    let spec = CreateSpec {
        name: Some("svc".into()),
        image: IMAGE.into(),
        sleep: doze_containers_proto::control::Sleep::After(0),
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    eventually("it is put to sleep", || {
        engine.inspect(&id).unwrap().asleep && world.running().is_empty()
    });
    let record = engine.inspect(&id).unwrap();
    assert_eq!(record.phase, Phase::Running, "asleep is not exited");
    assert_eq!(crate::docker::state_word_for_tests(&record), "running");
    engine.rouse(&id).unwrap();
    assert!(world.running().contains(&id) && !engine.inspect(&id).unwrap().asleep);
}
