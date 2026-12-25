//! A container that was not ready in time, against the fake guest: it is left alone while it may be setting itself up,
//! for as long as it is at work, and sleeps once it has had its time and does nothing. The hour is a few seconds here.

use std::sync::Arc;
use std::time::Duration;

use doze_containers_proto::control::{ReadyState, ReadyView, Sleep};
use doze_containers_proto::labels::{READY, READY_WITHIN};
use doze_fs::sim::SimFs;

use super::net::calls;
use super::ready::{is, listens, ready, spec, started};
use crate::engine::Engine;
use crate::testkit::{IMAGE, World, config, engine as open, eventually, wakes};

const MS: fn(u64) -> Duration = Duration::from_millis;
const LATE: (&str, &str) = (READY_WITHIN, "300ms");
/// What is said of one that is kept awake for its work, after what was missing.
const KEPT: &str = "; still at work after an hour, so it is kept awake";

/// An engine whose late containers have `setting_up` ms, and are looked at every `look`.
fn up_with(setting_up: u64, look: u64) -> (Arc<World>, Arc<Engine<SimFs>>) {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut config = config();
    (config.setting_up_ms, config.late_look_ms) = (setting_up, look);
    let engine = open(&fs, &world, config);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    // Nothing listens: a probe of a port never passes.
    listens(&world, Duration::from_secs(600));
    world.state.lock().unwrap().cpu_idle = true;
    (world, engine)
}

fn asleep(engine: &Engine<SimFs>, id: &str) -> bool {
    engine.inspect(id).unwrap().asleep
}

fn at_work(world: &World, is: bool) {
    world.state.lock().unwrap().cpu_busy = is;
}

fn late(engine: &Engine<SimFs>, id: &str) -> ReadyView {
    let view = ready(engine, id).expect("it runs");
    assert_eq!(view.state, ReadyState::NotReady, "{view:?}");
    view
}

fn kept(engine: &Engine<SimFs>, id: &str) -> bool {
    ready(engine, id).is_some_and(|r| r.why.is_some_and(|w| w.ends_with(KEPT)))
}

/// A database's first start that outlasts its bound: it is late, nothing stops it and its sleep rule leaves it alone, it
/// is ready at a later look nobody asked for, and its idle time begins then.
#[test]
fn a_late_container_goes_on_setting_itself_up_and_is_ready_by_itself() {
    let (world, engine) = up_with(60_000, 200);
    listens(&world, MS(3_000));
    let id = started(
        &engine,
        spec("seeds", 0, Sleep::After(1), &[LATE, (READY, "exec:up")]),
    );
    world.state.lock().unwrap().exec_ends = [(1, "no")].into();
    eventually("its bound goes by", || {
        is(&engine, &id, ReadyState::NotReady)
    });
    std::thread::sleep(MS(1_800));
    assert!(!asleep(&engine, &id), "longer than its rule, and idle");
    assert!(late(&engine, &id).setting_up);
    world.state.lock().unwrap().exec_ends = [(0, "")].into();
    eventually("ready by itself", || is(&engine, &id, ReadyState::Ready));
    assert_eq!(world.running(), std::slice::from_ref(&id), "never stopped");
    eventually("idle now, it sleeps", || asleep(&engine, &id));
}

/// Late and idle past its time: it sleeps by its rule, and is looked at no more.
#[test]
fn one_that_is_never_ready_and_does_nothing_sleeps_once_it_has_had_its_time() {
    let (_world, engine) = up_with(4_000, 400);
    let labels = [LATE, (READY, "port")];
    let id = started(
        &engine,
        spec("never", super::ports::free_port(), Sleep::After(1), &labels),
    );
    std::thread::sleep(MS(3_000));
    assert!(!asleep(&engine, &id), "it may be setting itself up yet");
    eventually("it has had its time", || asleep(&engine, &id));
    let looks = || wakes::of(&engine, "ready") + wakes::of(&engine, "late");
    // The look that was set before it slept still comes, and sets no other.
    std::thread::sleep(MS(600));
    let made = looks();
    std::thread::sleep(MS(1_000));
    assert_eq!(looks(), made, "and is looked at no more");
}

/// Late and busy past its time: left alone, and it says why, with what was missing. Then idle: it sleeps by its rule.
#[test]
fn one_at_work_is_left_alone_past_its_time_and_says_so_until_it_is_idle() {
    let (world, engine) = up_with(2_000, 400);
    at_work(&world, true);
    world.state.lock().unwrap().exec_ends = [(1, "")].into();
    let labels = [LATE, (READY, "exec:up")];
    let id = started(&engine, spec("busy", 0, Sleep::After(1), &labels));
    eventually("it is kept for its work", || kept(&engine, &id));
    let view = late(&engine, &id);
    assert!(view.setting_up);
    let why = "not ready within 300 ms: `/bin/sh -c up` exited 1";
    assert_eq!(view.why, Some(format!("{why}{KEPT}")));
    std::thread::sleep(MS(3_000));
    assert!(!asleep(&engine, &id), "three times its idle time");
    let probes = calls(&world, "exec");
    eventually("its probe is tried on", || calls(&world, "exec") > probes);

    at_work(&world, false);
    eventually("its idle time begins", || {
        !ready(&engine, &id).is_some_and(|r| r.setting_up)
    });
    eventually("it sleeps", || asleep(&engine, &id));
}

/// It does nothing but write to the disk, now and then: kept as one that uses the CPU is. (That it is quiet a while
/// after its last write is `doze-containers-policy`'s to test: the while is two minutes.)
#[test]
fn one_that_only_writes_is_at_work() {
    let (world, engine) = up_with(1_000, 1_100);
    world.state.lock().unwrap().written = Some(0);
    let labels = [LATE, (READY, "port")];
    let id = started(
        &engine,
        spec("dump", super::ports::free_port(), Sleep::After(1), &labels),
    );
    for _ in 0..6 {
        // What is written now lasts for two seconds or so of steady writing.
        if let Some(written) = &mut world.state.lock().unwrap().written {
            *written += 80 << 10;
        }
        std::thread::sleep(MS(1_000));
    }
    assert!(kept(&engine, &id), "{:?}", ready(&engine, &id));
    assert!(!asleep(&engine, &id));
}

/// Ready after the hour, from its work or from doing nothing: ready as any, and it sleeps by its rule.
#[test]
fn one_that_is_ready_after_its_time_is_ready() {
    for busy in [true, false] {
        let (world, engine) = up_with(1_000, 400);
        at_work(&world, busy);
        world.state.lock().unwrap().exec_ends = [(1, "")].into();
        let labels = [LATE, (READY, "exec:up")];
        let id = started(&engine, spec("slow", 0, Sleep::After(1), &labels));
        eventually("its time is over", || {
            ready(&engine, &id).is_some_and(|r| r.setting_up == busy)
                && kept(&engine, &id) == busy
                && is(&engine, &id, ReadyState::NotReady)
                && wakes::of(&engine, "late") >= 4
        });
        world.state.lock().unwrap().exec_ends = [(0, "")].into();
        eventually("ready", || is(&engine, &id, ReadyState::Ready));
        let view = ready(&engine, &id).unwrap();
        assert_eq!((view.why, view.setting_up), (None, false));
        assert!(!asleep(&engine, &id), "its idle time begins now");
        // At work or not: once ready, only a use keeps it awake.
        eventually("it sleeps by its rule", || asleep(&engine, &id));
    }
}

/// What the engine's own checks cost is not the container's work: with a probe and a health check of 300 ms of CPU each,
/// one that does nothing sleeps all the same.
#[test]
fn a_costly_check_does_not_pass_for_work() {
    let (world, engine) = up_with(1_000, 500);
    {
        let mut state = world.state.lock().unwrap();
        state.exec_ends = [(1, "")].into();
        state.exec_cpu_usec = 300_000;
    }
    let mut spec = spec("jvm", 0, Sleep::After(1), &[LATE, (READY, "exec:check")]);
    spec.request.healthcheck = Some(doze_runspec::HealthOverride {
        test: vec!["CMD".into(), "health".into()],
        interval: 200_000_000,
        ..doze_runspec::HealthOverride::default()
    });
    let id = started(&engine, spec);
    eventually("it sleeps", || asleep(&engine, &id));
}

/// It goes back to work after the last look and before its rule has it: seen then, and left alone.
#[test]
fn one_back_at_work_when_its_rule_has_it_is_left_alone() {
    let (world, engine) = up_with(1_000, 1_500);
    let labels = [LATE, (READY, "port")];
    let id = started(
        &engine,
        spec("again", super::ports::free_port(), Sleep::After(1), &labels),
    );
    eventually("its idle time begins", || {
        ready(&engine, &id).is_some_and(|r| r.state == ReadyState::NotReady && !r.setting_up)
    });
    at_work(&world, true);
    std::thread::sleep(MS(4_000));
    assert!(!asleep(&engine, &id));
    assert!(kept(&engine, &id));
}

/// A stack's container has no rule here: the stack puts it to sleep, by what the engine says of it. It is said for as
/// long as it runs. One that nothing puts to sleep is looked at no more once it does nothing.
#[test]
fn a_stacks_container_is_followed_and_one_nothing_sleeps_is_not() {
    for stacked in [true, false] {
        let (world, engine) = up_with(1_000, 500);
        let labels = [LATE, (READY, "port")];
        let mut spec = spec("pg", super::ports::free_port(), Sleep::Never, &labels);
        spec.stack = stacked.then(|| "shop".into());
        let id = started(&engine, spec);
        let said = |setting_up| {
            ready(&engine, &id)
                .is_some_and(|r| r.state == ReadyState::NotReady && r.setting_up == setting_up)
        };
        eventually("it does nothing", || said(false));
        at_work(&world, true);
        if stacked {
            eventually("it is at work again", || said(true) && kept(&engine, &id));
            at_work(&world, false);
            eventually("and is not", || said(false) && !kept(&engine, &id));
        } else {
            let looks = wakes::of(&engine, "late");
            std::thread::sleep(MS(2_000));
            assert_eq!(wakes::of(&engine, "late"), looks);
        }
        assert!(!asleep(&engine, &id));
    }
}
