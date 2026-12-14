//! What the engine tells clients that it used to leave out (track E1c): who stopped a container, that the kernel
//! killed it for memory, what a wake is for while it wakes, its idle clock and its connections, the warm window
//! and its setting, why the VM slept early, who asked for a wake, and the step a failed wake failed at.

use std::sync::Arc;

use doze_containers_policy::Pressure;
use doze_containers_proto::control::{ContainerPhase, ContainerView, Sleep, VmPhase};
use doze_fs::sim::SimFs;
use doze_runspec::NetworkMode;

use super::net::{on, up};
use super::ports::{PORTS, ask, free_port};
use super::waking::sleeper;
use crate::asker::as_client;
use crate::engine::{Engine, Trigger};
use crate::testkit::{World, config, engine as open, eventually};

fn view(engine: &Engine<SimFs>, id: &str) -> ContainerView {
    engine.view(&engine.inspect(id).unwrap())
}

#[test]
fn a_stopped_container_says_who_stopped_it_until_it_starts_again() {
    let (_, _world, engine) = up();
    let id = on(&engine, "web", NetworkMode::Bridge, "", Sleep::Never);
    assert_eq!(view(&engine, &id).stopped_by, None, "running");
    engine
        .stop_by(&id, Some(1), Some("docker stop".into()))
        .unwrap();
    assert_eq!(
        view(&engine, &id).stopped_by.as_deref(),
        Some("docker stop")
    );
    engine.start(&id).unwrap();
    assert_eq!(view(&engine, &id).stopped_by, None, "started again");
    // Over the control protocol the client's name is who: `engine.stop` with `force` stops it for that client.
    as_client("app", || engine.engine_stop(true, false)).unwrap();
    assert_eq!(view(&engine, &id).stopped_by.as_deref(), Some("app"));
    // One that ended by itself was stopped by nobody.
    engine.start(&id).unwrap();
    engine.exited(&id, None, 1, false);
    assert_eq!(view(&engine, &id).phase, ContainerPhase::Exited);
    assert_eq!(view(&engine, &id).stopped_by, None);
}

#[test]
fn out_of_memory_is_said_only_of_an_exit_the_kernel_made_for_memory() {
    let (_, _world, engine) = up();
    let id = on(&engine, "hog", NetworkMode::Bridge, "", Sleep::Never);
    assert_eq!(view(&engine, &id).oom, None, "running: nothing to say");
    engine.exited(&id, None, 137, true);
    let ended = view(&engine, &id);
    assert_eq!((ended.exit_code, ended.oom), (Some(137), Some(true)));
    engine.start(&id).unwrap();
    assert_eq!(view(&engine, &id).oom, None, "running again");
    engine.exited(&id, None, 137, false);
    assert_eq!(
        view(&engine, &id).oom,
        Some(false),
        "a 137 the kernel did not make for memory"
    );
}

#[test]
fn a_waking_container_says_what_the_wake_is_for() {
    let (_, world, engine) = up();
    let id = sleeper(&engine, &world, "pg", "");
    assert_eq!(view(&engine, &id).waking_for, None, "asleep");
    // Looked at half way through its wake: in the middle of the agent's `start`.
    let (seen_tx, seen_rx) = std::sync::mpsc::channel();
    let (watcher, wid) = (Arc::clone(&engine), id.clone());
    world.state.lock().unwrap().at_call = Some((
        "start",
        Box::new(move || {
            let _ = seen_tx.send(watcher.view(&watcher.inspect(&wid).unwrap()));
        }),
    ));
    engine.rouse(&id, Trigger::Exec { tty: true }).unwrap();
    let during = seen_rx.recv().unwrap();
    assert_eq!(during.phase, ContainerPhase::Waking);
    assert_eq!(during.waking_for.as_deref(), Some("exec tty"));
    assert_eq!(view(&engine, &id).waking_for, None, "awake");
}

#[test]
fn a_running_container_says_its_idle_clock_and_its_connections() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, _world, engine) = up();
    let port = free_port();
    let before = crate::util::now_ms();
    let id = on(
        &engine,
        "web",
        NetworkMode::Bridge,
        &format!("127.0.0.1:{port}:80"),
        Sleep::After(3600),
    );
    let idle = view(&engine, &id);
    assert!(idle.idle_since_ms.is_some_and(|t| t >= before), "{idle:?}");
    assert_eq!(idle.connections, Some(0), "its port is relayed: a count");
    // A connection held open: in use, so no idle clock runs.
    let held = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    eventually("the connection is counted", || {
        view(&engine, &id).connections == Some(1)
    });
    assert_eq!(view(&engine, &id).idle_since_ms, None);
    drop(held);
    eventually("it is let go of", || {
        view(&engine, &id).connections == Some(0)
    });
    let again = view(&engine, &id).idle_since_ms.unwrap();
    assert!(
        again >= idle.idle_since_ms.unwrap(),
        "the clock started again"
    );
    assert_eq!(ask(port).unwrap(), b"pong");

    // No sleep rule: no clock. No published port: no count.
    let plain = on(&engine, "plain", NetworkMode::Bridge, "", Sleep::Never);
    let plain = view(&engine, &plain);
    assert_eq!((plain.idle_since_ms, plain.connections), (None, None));
}

#[test]
fn the_warm_window_is_told_set_and_kept_across_daemons() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = open(&fs, &world, config());
    assert_eq!(
        engine.engine_view().warm_secs,
        Some(30 * 60),
        "the daemon's flag"
    );
    assert_eq!(engine.set_warm(Some(300)).unwrap().warm_secs, Some(300));
    assert_eq!(engine.set_warm(None).unwrap().warm_secs, None, "always");
    drop(engine);
    let later = open(&fs, &world, config());
    assert_eq!(later.engine_view().warm_secs, None, "kept: always");
    later.set_warm(Some(0)).unwrap();
    drop(later);
    assert_eq!(open(&fs, &world, config()).engine_view().warm_secs, Some(0));
}

#[test]
fn a_new_window_shorter_than_the_idle_time_puts_the_vm_to_sleep_on_schedule() {
    let (_, world, engine) = up();
    engine.wake().unwrap();
    engine.set_warm(Some(0)).unwrap();
    eventually("the VM sleeps", || !world.state.lock().unwrap().vm_up);
    let asleep = engine.engine_view();
    assert_eq!(asleep.vm, VmPhase::Asleep);
    assert_eq!(
        asleep.slept_because, None,
        "its window ran out: on schedule"
    );
}

#[test]
fn the_vm_says_why_it_slept_before_its_window_ran_out() {
    let (_, world, engine) = up();
    engine.wake().unwrap();
    engine.host_pressure(Pressure::Critical);
    eventually("the VM sleeps", || !world.state.lock().unwrap().vm_up);
    let view = engine.engine_view();
    assert_eq!(view.slept_because.as_deref(), Some("memory was short"));
    engine.host_pressure(Pressure::Normal);
    engine.wake().unwrap();
    assert_eq!(engine.engine_view().slept_because, None, "awake");
    as_client("cli", || engine.engine_stop(false, false)).unwrap();
    assert_eq!(
        engine.engine_view().slept_because.as_deref(),
        Some("asked by cli")
    );
}

#[test]
fn a_wake_asked_for_over_the_control_protocol_names_its_client() {
    let (_, world, engine) = up();
    as_client("top", || engine.wake()).unwrap();
    let woke = engine.engine_view().last_wake.unwrap();
    assert_eq!(woke.cause, "control: engine.wake");
    assert_eq!(woke.client.as_deref(), Some("top"));
    // A container woken for the app, and one woken by a connection, which is nobody's.
    let id = sleeper(&engine, &world, "pg", "");
    as_client("app", || engine.rouse(&id, Trigger::Start)).unwrap();
    let woke = view(&engine, &id).last_wake.unwrap();
    assert_eq!(
        (woke.cause.as_str(), woke.client.as_deref()),
        ("start", Some("app"))
    );
    engine.stop_engine().unwrap();
    engine.wake().unwrap();
    assert_eq!(engine.engine_view().last_wake.unwrap().client, None);
}

#[test]
fn a_wake_tells_each_step_and_a_failed_one_keeps_the_step_it_failed_at() {
    let (_, world, engine) = up();
    let (_, live) = engine.subscribe(None);
    engine.wake().unwrap();
    // Told as each begins: `boot`, `agent`, `mounts`, then awake (before, only `boot` and awake were).
    let told = live
        .try_iter()
        .filter(|h| matches!(h.what, crate::state::What::Engine))
        .count();
    assert!(told >= 4, "{told} engine events");
    engine.stop_engine().unwrap();
    let dying = Arc::clone(&world);
    world.state.lock().unwrap().at_call = Some(("set-clock", Box::new(move || dying.crash())));
    assert!(engine.agent().is_err());
    let failed = engine.engine_view();
    assert_eq!(failed.vm, VmPhase::Failed);
    assert_eq!(failed.step.as_deref(), Some("agent"));
    engine.wake().unwrap();
    assert_eq!(engine.engine_view().step, None, "awake: no step");
}

/// Audit 2026-12-09 (cli-04, cli-06): a `docker run` wakes the VM at its create and pulls while it boots. What
/// asks while the wake is under way waits on it and did not cause it: the wake was said as "docker (POST
/// /images/create)". And the engine reads `waking` from when the wake began, not from when it fell asleep
/// (`waking 11s` for a wake of 200 ms).
#[test]
fn a_wake_keeps_the_cause_it_began_with_and_its_clock_starts_at_the_wake() {
    let (fs, world) = (
        doze_fs::sim::SimFs::new(),
        std::sync::Arc::new(crate::testkit::World::default()),
    );
    let engine = crate::testkit::engine(&fs, &world, crate::testkit::config());
    engine.stop_engine().unwrap();
    let before = crate::util::now_ms();
    engine.lock().vm_since_ms = Some(before - 11_000);
    let (asks, seen) = (
        std::sync::Arc::clone(&engine),
        std::sync::Arc::new(std::sync::Mutex::new(None)),
    );
    let saw = std::sync::Arc::clone(&seen);
    world.state.lock().unwrap().at_call = Some((
        "list",
        Box::new(move || {
            asks.because("docker: POST /images/create");
            *saw.lock().unwrap() = asks.lock().vm_since_ms;
        }),
    ));
    engine.because("early, for docker: POST /containers/create");
    engine.agent().unwrap();
    assert_eq!(
        engine.last_wake().unwrap().cause,
        "early, for docker: POST /containers/create"
    );
    let since = seen.lock().unwrap().expect("asked mid-wake");
    assert!(
        since >= before,
        "waking since the wake began, not since it fell asleep"
    );
}

#[test]
fn a_stop_that_needed_sigkill_says_after_what_grace_and_a_kill_nobody_asked_for_does_not() {
    let (_, world, engine) = up();
    let id = on(&engine, "cron", NetworkMode::Bridge, "", Sleep::Never);
    world.state.lock().unwrap().stubborn.push(id.clone());
    as_client("cli", || engine.stop(&id, Some(0))).unwrap();
    let v = view(&engine, &id);
    assert_eq!(
        (v.exit_code, v.stopped_by.as_deref(), v.killed_after_secs),
        (Some(137), Some("cli"), Some(0)),
        "dzc stop on a process that ignores SIGTERM"
    );
    engine.start(&id).unwrap();
    assert_eq!(view(&engine, &id).killed_after_secs, None, "running again");
    engine.exited(&id, None, 137, false);
    let v = view(&engine, &id);
    assert_eq!(
        (v.exit_code, v.stopped_by, v.killed_after_secs),
        (Some(137), None, None),
        "killed, and nobody asked"
    );
}
