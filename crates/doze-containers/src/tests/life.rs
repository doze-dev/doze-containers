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
use crate::testkit::{IMAGE, World, config, engine, eventually, joined, waited};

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
    assert_eq!(
        joined(waiter, "the waiter of a removed container").unwrap(),
        9
    );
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

/// The h2h soak's failure: a daemon left the warm VM a deadline and exited; the next daemon ran containers on it
/// and the deadline powered the guest off under them ("unexpected EOF"). Starts run across the deadline, under a
/// daemon that took the VM over before it and under one that came after it.
#[test]
fn starts_across_a_warm_vm_deadline_left_by_the_last_daemon_all_work() {
    let (fs, world, engine) = up();
    let id = made(&engine, "runs", RestartPolicy::No);
    engine.start(&id).unwrap();
    engine.hand_over();
    assert_eq!(
        world.state.lock().unwrap().deadline,
        None,
        "a VM that runs a container gets no deadline"
    );
    world.exit(&id, 0);
    eventually("it has ended", || phase(&engine, &id) == Phase::Exited);
    engine.hand_over();
    crate::agent::Agent::close(&*engine.agent().unwrap());
    drop(engine);
    for (round, deadline_in_ms) in [(0, 150_i64), (1, -50)] {
        // The deadline the last daemon left: still to come, then already past when the next one connects.
        world.state.lock().unwrap().deadline =
            Some(crate::util::now_ms().saturating_add_signed(deadline_in_ms));
        let engine = crate::testkit::engine(&fs.process_restart(), &world, config());
        engine.resume();
        let began = std::time::Instant::now();
        let mut n = 0;
        while began.elapsed() < std::time::Duration::from_millis(400) {
            let id = made(&engine, &format!("r{round}-{n}"), RestartPolicy::No);
            engine
                .start(&id)
                .unwrap_or_else(|f| panic!("start {n} of round {round}: {}", f.message));
            world.exit(&id, 0);
            eventually("it has ended", || phase(&engine, &id) == Phase::Exited);
            n += 1;
        }
        assert!(n > 3, "starts ran across the deadline");
        assert!(world.state.lock().unwrap().vm_up);
        engine.hand_over();
        crate::agent::Agent::close(&*engine.agent().unwrap());
    }
}

/// `dzc engine stop` after the daemon exited idle: the client starts a new daemon, whose `resume` may not have
/// taken over the VM the last one left warm. That VM (and so its helper) is stopped all the same, and a `resume`
/// that comes after the stop does not boot it again. Before, the stop answered at once and the VM ran on.
#[test]
fn engine_stop_after_the_daemon_exited_idle_stops_the_vm_it_left_warm() {
    let (fs, world, engine) = up();
    let id = made(&engine, "short", RestartPolicy::No);
    engine.start(&id).unwrap();
    world.exit(&id, 0);
    eventually("it has ended", || phase(&engine, &id) == Phase::Exited);
    let leave = |engine: Arc<Engine<SimFs>>| {
        engine.hand_over();
        crate::agent::Agent::close(&*engine.agent().unwrap());
        drop(engine);
        let state = world.state.lock().unwrap();
        assert!(
            state.vm_up && state.deadline.is_some(),
            "a warm VM with its deadline"
        );
    };
    leave(engine);
    // The stop before `resume` has run.
    let engine = crate::testkit::engine(&fs.process_restart(), &world, config());
    engine.stop_engine().unwrap();
    assert!(
        !world.state.lock().unwrap().vm_up,
        "the VM left warm is stopped"
    );
    engine.resume();
    let state = world.state.lock().unwrap();
    assert!(
        !state.vm_up && state.boots == 1,
        "and not booted again by `resume`"
    );
    drop(state);
    // Again, with `resume` under way at the same time as the stop.
    engine.agent().unwrap();
    leave(engine);
    let engine = crate::testkit::engine(&fs.process_restart(), &world, config());
    let resuming = Arc::clone(&engine);
    let resume = std::thread::spawn(move || resuming.resume());
    engine.stop_engine().unwrap();
    joined(resume, "resume beside engine stop");
    let state = world.state.lock().unwrap();
    assert!(!state.vm_up, "the VM is stopped whichever came first");
    assert_eq!(state.boots, 2, "only the explicit wake booted one");
}

/// A file changed on the Mac under a directory a running container binds is told to the agent (`file-events`).
#[test]
#[ignore = "real FSEvents: its first report took 2 to 15 s on this busy Mac (fseventsd near 90 % CPU); run with --ignored"]
fn a_change_on_the_mac_under_a_bound_directory_is_told_to_the_agent() {
    let (_fs, world, engine) = up();
    let dir = std::path::PathBuf::from(format!("/private/tmp/doze-watch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = std::fs::canonicalize(&dir).unwrap();
    let request = ContainerRequest {
        mounts: vec![doze_runspec::Mount::Bind {
            source: dir.display().to_string(),
            target: "/w".into(),
            read_only: false,
            propagation: None,
        }],
        ..ContainerRequest::default()
    };
    let spec = CreateSpec {
        name: Some("watches".into()),
        image: IMAGE.to_owned(),
        request,
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    // FSEvents starts reporting a moment after the watch is made (a change in the first second or so after it can
    // be missed): the file is written again every half second, as an editor would, until one is heard.
    let told = || {
        world
            .state
            .lock()
            .unwrap()
            .calls
            .iter()
            .any(|c| c == "file-events")
    };
    for n in 0..40 {
        if told() {
            break;
        }
        std::fs::write(dir.join("changed.txt"), format!("{n}")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        told(),
        "the agent heard of the change: {:?}",
        world.state.lock().unwrap().calls
    );
}

/// Kiri's balloon: the guest is shrunk gradually towards what it uses plus headroom, and let go at once under
/// pressure.
#[test]
fn the_continuous_balloon_shrinks_in_steps_and_lets_go_at_once_under_pressure() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut settings = config();
    settings.balloon_continuous = true;
    settings.balloon_tick_ms = 10;
    settings.memory_mb = 2048;
    let engine = engine(&fs, &world, settings);
    engine.agent().unwrap();
    eventually("down to the floor", || {
        world.state.lock().unwrap().balloons.last() == Some(&Some(256))
    });
    let steps = world.state.lock().unwrap().balloons.clone();
    assert_eq!(
        steps,
        [1792, 1536, 1280, 1024, 768, 512, 256].map(Some),
        "256 MB a tick, never at once"
    );
    world.pressure();
    eventually("let go", || {
        world.state.lock().unwrap().balloons.last() == Some(&None)
    });
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(
        world.state.lock().unwrap().balloons.last(),
        Some(&None),
        "and held let go after pressure"
    );
    // The pure rule: growing is at once, to what is used plus headroom.
    assert_eq!(
        crate::engine::balloon_next_for_tests(512, 900, 2048),
        Some(1156)
    );
    assert_eq!(
        crate::engine::balloon_next_for_tests(2048, 1900, 2048),
        None
    );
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
/// holds. Taken under the start, it deadlocked (`dzc run --rm`, 41 minutes, 30 Nov 14:21).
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

/// A daemon that came back serves no request before it has taken up what the last one left: a request in that
/// first moment (socket activation starts the daemon for it) found containers the agent still ran not taken over
/// yet, and `docker exec` of one answered 409 "is not running" (seen on Linux, 1 Dec).
#[test]
fn a_request_waits_until_the_engine_has_taken_up_what_the_last_daemon_left() {
    use std::io::{Read, Write};
    let (fs, world) = (
        doze_fs::sim::SimFs::new(),
        std::sync::Arc::new(crate::testkit::World::default()),
    );
    let engine = crate::testkit::engine(&fs, &world, crate::testkit::config());
    engine.hold_until_resumed();
    let (mut client, server) = std::os::unix::net::UnixStream::pair().unwrap();
    crate::serve::connection(&engine, server);
    client
        .write_all(b"GET /_ping HTTP/1.1\r\nHost: d\r\n\r\n")
        .unwrap();
    client
        .set_read_timeout(Some(std::time::Duration::from_millis(300)))
        .unwrap();
    let mut buffer = [0u8; 256];
    assert!(
        client.read(&mut buffer).is_err(),
        "answered before the engine resumed"
    );
    engine.resume();
    client
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let n = client.read(&mut buffer).unwrap();
    assert!(
        buffer[..n].starts_with(b"HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&buffer[..n])
    );
}
