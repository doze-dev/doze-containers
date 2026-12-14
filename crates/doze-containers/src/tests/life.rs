//! A container's life against a fake guest: pull, create, start, output, exit, stop, restart policy, removal, a
//! sleeping container, and exits that race their start. The VM and the daemon around it are in `vm.rs`.

use std::sync::Arc;

use doze_containers_proto::ErrorCode;
use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, RestartPolicy};

use crate::engine::life::WaitFor;
use crate::engine::{CreateSpec, Engine};
use crate::state::Phase;
use crate::streams::{LogOptions, send_logs};
use crate::testkit::{IMAGE, World, config, engine, eventually, joined, waited};

pub(super) fn made(engine: &Arc<Engine<SimFs>>, name: &str, restart: RestartPolicy) -> String {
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

pub(super) fn up() -> (SimFs, Arc<World>, Arc<Engine<SimFs>>) {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    (fs, world, engine)
}

pub(super) fn phase(engine: &Engine<SimFs>, id: &str) -> Phase {
    engine.inspect(id).unwrap().phase
}

pub(super) fn log_text(engine: &Engine<SimFs>, id: &str) -> String {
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
    assert_eq!(waited(&engine, "job", WaitFor::NotRunning).unwrap(), 3);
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
    let told = |name: &str| {
        engine
            .view(&engine.inspect(name).unwrap())
            .killed_after_secs
    };
    assert_eq!(
        told("stubborn"),
        Some(0),
        "the stop needed force, and says after what grace"
    );
    assert_eq!(told("polite"), None, "SIGTERM was enough: nothing forced");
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
    assert_eq!(told("stubborn"), None, "running again");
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
    assert_eq!(
        joined(waiter, "the waiter of a removed container").unwrap(),
        9
    );
    assert!(engine.inspect(&id).is_err() && !world.holds(&id));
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
    let before = record.wakes;
    engine.rouse(&id, crate::engine::Trigger::Start).unwrap();
    // Its sleep window is 0 s, so it may be asleep again by the time it is looked at: the wake is read from what
    // stays (the wake is counted once its process has started again: `rouse.rs`), never from "awake now".
    let after = engine.inspect(&id).unwrap();
    assert_eq!(after.wakes, before + 1, "the use woke it");
    assert_eq!(after.phase, Phase::Running, "woken, not exited");
}

/// `container.sleep` (doze's stack daemon): a container whose rule is never to sleep is put to sleep when its client
/// says, by phase: running sleeps; asleep is `unchanged` (asked twice, nothing more happens); made or exited is a
/// `conflict`. Asleep it is running to Docker, its next start wakes it, and a stop then leaves it exited.
#[test]
fn a_container_is_put_to_sleep_when_its_client_says_and_wakes_on_its_next_start() {
    let (_, world, engine) = up();
    let spec = CreateSpec {
        name: Some("post-mail".into()),
        image: IMAGE.into(),
        sleep: doze_containers_proto::control::Sleep::Never,
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    let refused = |_case: &str| engine.sleep_now(&id).map(|_| ()).unwrap_err().code;
    assert_eq!(refused("made"), ErrorCode::Conflict, "made, never started");
    engine.start(&id).unwrap();
    let slept = engine.sleep_now("post-mail").unwrap();
    assert!(
        slept.asleep && world.running().is_empty(),
        "its process ended"
    );
    assert_eq!(crate::docker::state_word_for_tests(&slept), "running");
    assert_eq!(refused("asleep"), ErrorCode::Unchanged, "asked twice");
    assert!(engine.inspect(&id).unwrap().asleep, "and still asleep");
    let before = slept.wakes;
    engine.rouse(&id, crate::engine::Trigger::Start).unwrap();
    let woken = engine.inspect(&id).unwrap();
    assert!(!woken.asleep && woken.phase == Phase::Running);
    assert_eq!(woken.wakes, before + 1, "a wake, counted");
    engine.sleep_now(&id).unwrap();
    engine.stop(&id, None).unwrap();
    let stopped = engine.inspect(&id).unwrap();
    assert!(
        !stopped.asleep && stopped.phase == Phase::Exited,
        "a stop of a sleeper"
    );
    assert_eq!(refused("exited"), ErrorCode::Conflict);
}

/// The hang reproduced once in 200 cold runs (01:32): a process that ended before its start was recorded had its
/// exit dropped, and the container stayed "running" for ever. Its exit is now kept and taken by the start.
#[test]
fn a_process_that_ends_before_its_start_is_recorded_still_exits() {
    let (_fs, world, engine) = up();
    world.state.lock().unwrap().ends_at_once = true;
    for n in 0..50 {
        let id = made(&engine, &format!("quick{n}"), RestartPolicy::No);
        engine.start(&id).unwrap();
        eventually("it has exited", || phase(&engine, &id) == Phase::Exited);
        assert_eq!(engine.inspect(&id).unwrap().exit_code, Some(0));
    }
}

/// A process that ends as its start is answered, its exit racing the engine's recording of the start, 8 at a
/// time: every one exits. (The check for "current" and the keeping of an early exit were two looks at the state;
/// a start recorded between them made the exit look like a second report of an old one, and it was dropped: 1 to
/// 13 in 10,000 `docker run --rm alpine echo hi` waited for ever, 1 Dec.)
#[test]
fn a_process_whose_exit_races_the_recording_of_its_start_still_exits() {
    let (_fs, world, engine) = up();
    world.state.lock().unwrap().ends_racing = true;
    let workers: Vec<_> = (0..8)
        .map(|w| {
            let engine = Arc::clone(&engine);
            std::thread::spawn(move || {
                for n in 0..60 {
                    let id = made(&engine, &format!("race{w}-{n}"), RestartPolicy::No);
                    engine.start(&id).unwrap();
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
                    while phase(&engine, &id) != Phase::Exited {
                        assert!(std::time::Instant::now() < until, "{id} never exited");
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                }
            })
        })
        .collect();
    for worker in workers {
        joined(worker, "a worker of racing starts");
    }
}

/// The same with `--rm`: the early exit removes the container, which needs the container's lock that the start
/// holds. Taken under the start, it deadlocked (`dzc-test run --rm`, 41 minutes, 30 Nov 14:21).
#[test]
fn a_removed_on_exit_container_whose_process_ends_before_its_start_is_recorded_is_removed() {
    let (_fs, world, engine) = up();
    world.state.lock().unwrap().ends_at_once = true;
    for n in 0..20 {
        let spec = CreateSpec {
            name: Some(format!("rm{n}")),
            image: IMAGE.to_owned(),
            auto_remove: true,
            ..CreateSpec::default()
        };
        let id = engine.create(spec).unwrap().id;
        let (engine2, id2) = (Arc::clone(&engine), id.clone());
        let started = std::thread::spawn(move || engine2.start(&id2).is_ok());
        eventually("it is removed", || engine.inspect(&id).is_err());
        assert!(joined(started, "the start of a container removed on exit"));
    }
}

/// With many execs at once, a client asks for its exec's exit code right after it ends: the engine must still know
/// it. (It forgot an arbitrary finished one past 256, and 40 % of 2,000 execs 8 at a time got "No such exec
/// instance".)
#[test]
fn an_exec_that_just_ended_is_still_known_among_hundreds() {
    let (_fs, _world, engine) = up();
    let id = made(&engine, "busy", RestartPolicy::No);
    engine.start(&id).unwrap();
    let mut made_ids = Vec::new();
    for _ in 0..300 {
        let spec = doze_containers_proto::control::Exec {
            container: id.clone(),
            argv: vec!["true".into()],
            env: Vec::new(),
            user: None,
            working_dir: None,
            tty: false,
        };
        let exec = engine.exec_create(spec).unwrap();
        let ticket = engine.lock().execs.get(&exec).unwrap().ticket.clone();
        assert!(engine.exec_exited(&ticket, 0));
        made_ids.push(exec);
    }
    for exec in &made_ids {
        assert!(
            engine.exec_inspect(exec).is_ok(),
            "an exec made a moment ago is forgotten"
        );
    }
}

/// `status -w` follows the engine's state: a container's start and its end change how many run, so each is told as
/// the engine's state too, with the new count; a change that leaves the count as it was tells nothing more.
#[test]
fn a_start_and_an_exit_tell_the_engine_state_with_the_running_count() {
    use crate::state::What;
    use doze_containers_proto::control::EventKind;
    let (_, world, engine) = up();
    let id = made(&engine, "job", RestartPolicy::No);
    let (_, live) = engine.subscribe(None);
    let told = |live: &std::sync::mpsc::Receiver<std::sync::Arc<crate::state::Happening>>| {
        let mut counts = Vec::new();
        while let Ok(h) = live.recv_timeout(std::time::Duration::from_millis(300)) {
            if !matches!(h.what, What::Engine) {
                continue;
            }
            if let Some(EventKind::Engine(v)) =
                crate::control::event_of(&engine, &h).map(|e| e.kind)
            {
                counts.push(v.running);
            }
        }
        counts
    };
    engine.start("job").unwrap();
    assert_eq!(
        told(&live).last(),
        Some(&1),
        "the start told the engine's state with one running"
    );
    world.exit(&id, 0);
    assert_eq!(waited(&engine, "job", WaitFor::NotRunning).unwrap(), 0);
    assert_eq!(
        told(&live),
        vec![0],
        "the exit told it once, with none running"
    );
    engine.remove("job", false, false).unwrap();
    assert!(
        told(&live).is_empty(),
        "a removal that leaves the count as it was tells nothing more"
    );
}
