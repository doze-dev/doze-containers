//! The sleep policy's timer: one per container, and none while the container is in use.
//!
//! A container with a sleep rule that was in use when its idle time ran out was looked at again every 500 ms, on
//! a new thread each time, for as long as the use lasted; and every connection that ended set one more such
//! timer, which then lived until the container slept. The counts here are of the engine's timer tasks, each of
//! which is a thread started.

use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::ErrorCode;
use doze_containers_proto::control::{Exec, Sleep};
use doze_fs::sim::SimFs;
use doze_runspec::NetworkMode;

use super::net::{on, up};
use crate::engine::{Engine, Trigger};
use crate::testkit::{PATIENCE, doze};

fn asleep(engine: &Engine<SimFs>, id: &str) -> bool {
    engine.inspect(id).unwrap().asleep
}

fn until(what: &str, done: impl Fn() -> bool) {
    let from = Instant::now();
    while !done() {
        assert!(from.elapsed() < PATIENCE, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn held(engine: &Arc<Engine<SimFs>>, id: &str, connections: u32) {
    engine.lock().runtime.get_mut(id).unwrap().carrying = connections;
}

/// A database behind a connection pool: one connection held open, and short ones (a health check) coming and
/// going beside it. Before: every short connection left a timer chain firing twice a second, so the count below
/// grew with every connection (measured on the old code by this test: 85 tasks in 3 s after 20 connections).
/// Now the held connection means no timer at all.
#[test]
fn a_container_in_use_costs_no_timers_however_many_connections_end() {
    let (_, _, engine) = up();
    let id = on(&engine, "db", NetworkMode::Bridge, "", Sleep::After(1));
    held(&engine, &id, 1);
    for _ in 0..20 {
        engine.touch_service(&id);
    }
    let before = engine.timers.tasks_run();
    std::thread::sleep(Duration::from_millis(3000));
    let ran = engine.timers.tasks_run() - before;
    println!("timer tasks in 3 s, in use, after 20 ended connections: {ran}");
    assert!(!asleep(&engine, &id), "it is in use");
    // What is left is not the policy's: the first sample and the looks at what it listens on, once each per
    // start, and one tick that found it in use.
    assert!(ran <= 6, "{ran} timer tasks while in use");

    // The held connection ends: the idle time runs from then, and it sleeps.
    held(&engine, &id, 0);
    engine.touch_service(&id);
    assert!(
        !asleep(&engine, &id),
        "not at once: its idle time starts now"
    );
    until("it sleeps once nothing uses it", || asleep(&engine, &id));
}

/// With no 500 ms look, the end of an exec must set the timer again, or a container that was idle but for a
/// long exec would never be looked at again. Its idle time starts when the exec ends.
#[test]
fn a_container_held_awake_by_an_exec_sleeps_after_the_exec_ends() {
    let (_, _, engine) = up();
    let id = on(&engine, "db", NetworkMode::Bridge, "", Sleep::After(1));
    let spec = Exec {
        container: id.clone(),
        argv: vec!["sleep".into(), "600".into()],
        env: Vec::new(),
        user: None,
        working_dir: None,
        tty: false,
    };
    let exec = engine.exec_create(spec).unwrap();
    let _stream = engine.exec_start(&exec).unwrap();
    let ticket = engine.lock().execs[&exec].ticket.clone();

    std::thread::sleep(Duration::from_millis(2500));
    assert!(!asleep(&engine, &id), "an exec runs in it");
    let before = engine.timers.tasks_run();
    std::thread::sleep(Duration::from_millis(1500));
    let ran = engine.timers.tasks_run() - before;
    println!("timer tasks in 1.5 s while an exec holds it awake: {ran}");
    assert!(ran <= 1, "{ran} timer tasks while an exec runs");

    assert!(engine.exec_exited(&ticket, 0));
    assert!(
        !asleep(&engine, &id),
        "not at once: its idle time starts now"
    );
    until("it sleeps once the exec has ended", || asleep(&engine, &id));
}

/// The tick decides to freeze under the engine's lock and asks the agent outside it. A connection accepted in
/// between saw "not frozen", thawed nothing, and talked to a frozen process. The freeze is taken back when the
/// container is found in use once the agent has answered.
#[test]
fn a_freeze_that_lands_under_a_connection_is_taken_back_at_once() {
    let (_, world, engine) = up();
    let id = on(&engine, "db", NetworkMode::Bridge, "", Sleep::After(3600));
    held(&engine, &id, 1);

    doze(&engine, &id);

    assert!(
        !engine.lock().runtime[&id].frozen,
        "it does not read dozing"
    );
    let calls = world.state.lock().unwrap().calls.clone();
    let last: Vec<&str> = calls
        .iter()
        .rev()
        .take(2)
        .rev()
        .map(String::as_str)
        .collect();
    assert_eq!(last, ["freeze", "thaw"], "{calls:?}");
}

/// The same window with the use of a neighbour: nothing counts that one here, and the policy was told of it. The database
/// stayed frozen beside the app that was woken with it: its connection was taken by the kernel and answered by nobody.
#[test]
fn a_freeze_that_lands_under_a_neighbours_use_is_taken_back_at_once() {
    let (_, world, engine) = up();
    engine
        .network_create(doze_runspec::net::NetworkRequest {
            name: "shop".into(),
            ..Default::default()
        })
        .unwrap();
    let shop = NetworkMode::Named("shop".into());
    let db = on(&engine, "db", shop.clone(), "", Sleep::After(3600));
    let web = on(&engine, "web", shop, "", Sleep::After(3600));
    let user = Arc::clone(&engine);
    let uses = Box::new(move || user.rouse(&web, Trigger::Connection { port: 80 }).unwrap());
    world.state.lock().unwrap().at_call = Some(("freeze", uses));

    doze(&engine, &db);

    assert!(!engine.lock().runtime[&db].frozen);
    let calls = world.state.lock().unwrap().calls.clone();
    assert_eq!(calls.last().map(String::as_str), Some("thaw"), "{calls:?}");
}

/// The same window before a stop: the rule does not stop a container that is in use by the time it would be
/// marked asleep. A client that asks for the sleep is obeyed.
#[test]
fn the_rule_does_not_stop_a_container_a_connection_reached_first() {
    use crate::engine::sleep::Asked;
    let (_, _, engine) = up();
    let id = on(&engine, "db", NetworkMode::Bridge, "", Sleep::After(3600));
    let agent = engine.agent().unwrap();
    held(&engine, &id, 1);

    let refused = engine.put_to_sleep(&id, &agent, Asked::IfUnused);
    assert_eq!(refused.unwrap_err().code, ErrorCode::InUse);
    assert!(!asleep(&engine, &id), "a connection is being carried to it");

    engine.put_to_sleep(&id, &agent, Asked::Now).unwrap();
    assert!(asleep(&engine, &id));
}

/// A process that ends by itself while its container is being put to sleep (during the agent's `stats` round
/// trip): its exit is written, and must stay written. The record read before the round trip used to be stored
/// over it as running and asleep, with no listeners: nothing could wake the container again.
#[test]
fn a_container_that_ends_as_it_is_put_to_sleep_reads_exited_not_asleep() {
    let (_, world, engine) = up();
    let id = on(&engine, "job", NetworkMode::Bridge, "", Sleep::After(3600));
    let (ender, ended) = (Arc::clone(&engine), id.clone());
    world.state.lock().unwrap().at_call = Some((
        "stats",
        Box::new(move || ender.exited(&ended, None, 3, false)),
    ));

    let _ = engine.sleep_now(&id);

    let record = engine.inspect(&id).unwrap();
    assert_eq!(record.phase, crate::state::Phase::Exited);
    assert!(!record.asleep, "an ended container is not asleep");
    assert_eq!(record.exit_code, Some(3));
}

/// The whole road of that window, by the rule's own timer: the policy has decided to stop the container when
/// a connection reaches it. It is left awake, and when that connection ends its idle time runs again and it
/// sleeps. (The policy has counted it stopped by then; the use counts it awake again.)
#[test]
fn a_container_left_awake_for_a_late_connection_sleeps_once_that_ends() {
    let (_, world, engine) = up();
    let id = on(&engine, "db", NetworkMode::Bridge, "", Sleep::After(1));
    let (user, used) = (Arc::clone(&engine), id.clone());
    world.state.lock().unwrap().at_call = Some(("stats", Box::new(move || held(&user, &used, 1))));
    until("the rule came to stop it and found it in use", || {
        world.state.lock().unwrap().at_call.is_none()
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(!asleep(&engine, &id), "a connection is being carried to it");

    held(&engine, &id, 0);
    engine.touch_service(&id);
    until("idle again, it sleeps", || asleep(&engine, &id));
}

/// A paused container is not put to sleep, and its rule's timer runs out while it is paused. Unpaused, its idle
/// time starts again: without that no timer was left, and an idle container stayed up until its next use.
#[test]
fn a_container_unpaused_after_its_idle_time_ran_out_sleeps_when_idle_again() {
    let (_, world, engine) = up();
    let id = on(&engine, "pg", NetworkMode::Bridge, "", Sleep::After(1));
    engine.pause(&id, true).unwrap();
    // Longer than the whole of its rule: frozen once idle, and due to sleep after that.
    std::thread::sleep(Duration::from_millis(3500));
    assert!(
        world.running().contains(&id),
        "paused, it is not put to sleep"
    );
    assert!(!asleep(&engine, &id));

    engine.pause(&id, false).unwrap();
    until("idle again, it is put to sleep", || {
        asleep(&engine, &id) && !world.running().contains(&id)
    });
}

/// A command whose output is collected (a health probe) and that is still running when its time is up. It
/// runs on, so it goes on holding the VM and its container awake, and when it ends at last both are let go:
/// forgotten at the timeout, its hold on the VM was kept for good.
#[test]
fn a_probe_that_outlives_its_time_gives_the_vm_back_when_it_ends() {
    let (_, _, engine) = up();
    let id = on(&engine, "db", NetworkMode::Bridge, "", Sleep::Default);
    let holds = |engine: &Engine<SimFs>| engine.lock().vm.holds();
    let before = holds(&engine);

    let (code, _) = engine
        .capture(&id, vec!["slow".into()], Duration::from_millis(200))
        .unwrap();
    assert_eq!(code, None, "still running when its time was up");
    assert_eq!(holds(&engine), before + 1, "it runs: it holds the VM");

    let ticket = {
        let inner = engine.lock();
        let running = inner.execs.values().find(|e| e.running);
        running
            .expect("the report of its exit must find it")
            .ticket
            .clone()
    };
    assert!(engine.exec_exited(&ticket, 0));
    assert_eq!(holds(&engine), before, "ended, it has let go");
}
