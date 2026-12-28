//! The VM and the daemon around a container's life: the warm window, a daemon that goes away and comes back, a VM
//! that dies, the warm deadline a daemon leaves, `engine stop`, file events and the balloon.

use std::sync::Arc;

use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, RestartPolicy};

use super::life::{log_text, made, phase, up};
use crate::engine::{CreateSpec, Engine};
use crate::state::Phase;
use crate::testkit::{IMAGE, World, config, engine, eventually, joined};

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

/// A daemon left the warm VM a deadline and exited; the next daemon ran containers on it
/// and the deadline powered the guest off under them ("unexpected EOF"). Starts run across the deadline, under a
/// daemon that took the VM over before it and under one that came after it.
#[test]
fn starts_across_a_warm_vm_deadline_left_by_the_last_daemon_all_work() {
    let (fs, world, engine) = up();
    let id = made(&engine, "runs", RestartPolicy::No);
    engine.start(&id).unwrap();
    let stays = engine.hand_over().unwrap();
    assert!(
        stays.starts_with("containers running: 1, left so"),
        "{stays}"
    );
    assert_eq!(
        world.state.lock().unwrap().deadline,
        None,
        "a VM that runs a container gets no deadline"
    );
    world.exit(&id, 0);
    eventually("it has ended", || phase(&engine, &id) == Phase::Exited);
    let stays = engine.hand_over().unwrap();
    assert!(stays.contains("stops by itself in"), "{stays}");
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

/// `dzc-test engine stop` after the daemon exited idle: the client starts a new daemon, whose `resume` may not have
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

/// The continuous balloon: the guest is shrunk gradually towards what it uses plus headroom, and let go at once under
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
    world.event(doze_containers_proto::guest::Event::Pressure {
        level: "some".into(),
    });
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

/// A daemon that came back serves no request before it has taken up what the last one left: a request in that
/// first moment (socket activation starts the daemon for it) found containers the agent still ran not taken over
/// yet, and `docker exec` of one answered 409 "is not running" (seen on Linux).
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

/// `engine.stop` with `exit` (`doze containers stop`) lets the daemon go whatever state the VM is in: one that
/// never woke, and one that woke and has since gone back to sleep, both answer with the engine asleep and ask the
/// daemon to exit.
#[test]
fn engine_stop_with_exit_on_an_asleep_vm_asks_the_daemon_to_exit() {
    use doze_containers_proto::control::VmPhase;
    let (_, _, never) = up();
    let view = never.engine_stop(false, true).unwrap();
    assert_eq!(view.vm, VmPhase::Asleep);
    assert!(never.exit_asked(), "a VM that never woke: the daemon goes");

    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut settings = config();
    settings.warm_ms = 40;
    let slept = engine(&fs, &world, settings);
    slept.pull(IMAGE, None, &mut |_| {}).unwrap();
    let id = made(&slept, "short", RestartPolicy::No);
    slept.start(&id).unwrap();
    world.exit(&id, 0);
    eventually("the VM sleeps", || !world.state.lock().unwrap().vm_up);
    let view = slept.engine_stop(false, true).unwrap();
    assert_eq!(view.vm, VmPhase::Asleep);
    assert!(
        slept.exit_asked(),
        "a VM gone back to sleep: the daemon goes"
    );
    assert_eq!(
        world.state.lock().unwrap().boots,
        1,
        "and nothing woke it to stop it"
    );
}

/// A running container with a sleep rule an hour away and a health check, as a labelled sleeper has them.
fn watched(engine: &Arc<Engine<SimFs>>, name: &str) -> String {
    let healthcheck = doze_runspec::HealthOverride {
        test: vec!["CMD".into(), "true".into()],
        interval: 3_600_000_000_000,
        ..doze_runspec::HealthOverride::default()
    };
    let spec = CreateSpec {
        name: Some(name.to_owned()),
        image: IMAGE.to_owned(),
        request: ContainerRequest {
            healthcheck: Some(healthcheck),
            ..ContainerRequest::default()
        },
        sleep: doze_containers_proto::control::Sleep::After(3600),
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    id
}

/// The daemon goes away and another comes to the same VM and data.
pub(super) fn replaced(
    fs: &SimFs,
    world: &Arc<World>,
    engine: Arc<Engine<SimFs>>,
) -> Arc<Engine<SimFs>> {
    engine.hand_over();
    crate::agent::Agent::close(&*engine.agent().unwrap());
    drop(engine);
    let engine = crate::testkit::engine(&fs.process_restart(), world, config());
    engine.resume();
    engine
}

/// A sleep rule and a health check live in the daemon's memory: the daemon that takes a running container over
/// begins both again, or the container never sleeps and `docker inspect` shows no health until its next start.
#[test]
fn a_daemon_that_comes_back_begins_the_sleep_rule_and_health_check_of_what_runs() {
    let (fs, world, engine) = up();
    let id = watched(&engine, "pg");
    assert!(engine.health_of(&id).is_some());

    let engine = replaced(&fs, &world, engine);

    assert_eq!(phase(&engine, &id), Phase::Running);
    assert!(
        engine.health_of(&id).is_some(),
        "an adopted container keeps its health check"
    );
    let inner = engine.lock();
    let service = inner.runtime[&id].service.as_ref();
    assert!(
        service.is_some_and(|s| s.deadline().is_some()),
        "an adopted container's idle clock runs"
    );
}

/// The daemon died while its sleep policy held a container frozen: the next daemon does not take that for a
/// pause by the user (which nothing but `unpause` would end). It thaws it and starts its idle time again.
#[test]
fn a_container_the_last_daemon_had_frozen_as_idle_is_thawed_and_not_called_paused() {
    let (fs, world, engine) = up();
    let dozing = watched(&engine, "dozing");
    let paused = watched(&engine, "paused");
    crate::testkit::doze(&engine, &dozing);
    engine.pause(&paused, true).unwrap();
    world.state.lock().unwrap().calls.clear();

    let engine = replaced(&fs, &world, engine);

    assert_eq!(phase(&engine, &dozing), Phase::Running);
    assert_eq!(
        phase(&engine, &paused),
        Phase::Paused,
        "a user's pause stays"
    );
    let thaws = |world: &World| {
        let state = world.state.lock().unwrap();
        state.calls.iter().filter(|c| *c == "thaw").count()
    };
    assert_eq!(thaws(&world), 1, "only the one the policy froze is thawed");
    assert!(!engine.lock().runtime[&dozing].frozen);
}

/// A container's name is claimed where its published ports are opened. The daemon that came back did that only
/// for containers with a published port, so one started without `-p` kept running with no name, and a sleeper
/// reached only by its name could no longer be woken by a connection.
#[test]
fn a_daemon_that_comes_back_makes_a_container_with_no_published_port_reachable_too() {
    let (fs, world, engine) = up();
    let runs = watched(&engine, "runs");
    let sleeps = watched(&engine, "sleeps");
    engine.sleep_now(&sleeps).unwrap();
    assert!(engine.lock().listeners.contains_key(&runs));

    let engine = replaced(&fs, &world, engine);

    let inner = engine.lock();
    assert!(inner.listeners.contains_key(&runs), "what runs");
    assert!(inner.listeners.contains_key(&sleeps), "what sleeps");
}

/// The kernel tells of stalls on memory when one container meets its own limit too: the VM has room, and nothing may
/// say that it has not.
#[test]
fn a_moment_of_memory_pressure_is_no_problem_of_the_vm() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut settings = config();
    settings.balloon_continuous = true;
    settings.balloon_tick_ms = 10;
    settings.memory_mb = 2048;
    let engine = engine(&fs, &world, settings);
    engine.agent().unwrap();
    eventually("the balloon holds some", || {
        world.state.lock().unwrap().balloons.last() == Some(&Some(256))
    });
    world.event(doze_containers_proto::guest::Event::Pressure {
        level: "full".into(),
    });
    eventually("the event is taken: the balloon lets go", || {
        world.state.lock().unwrap().balloons.last() == Some(&None)
    });
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(engine.engine_view().problem, None);
}
