//! A container is ended in one way, whoever asks (a stop, its sleep, a restart, the engine's stop): by its own stop signal,
//! with its own time before the kill. What ends one at once on purpose (`rm -f`) is `life.rs`'s.

use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::control::Sleep;
use doze_fs::sim::SimFs;

use super::life::up;
use super::ready::{spec, started};
use crate::engine::Engine;
use crate::engine::Trigger;
use crate::testkit::{World, eventually};

const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;
const SIGKILL: i32 = 9;

type End = fn(&Arc<Engine<SimFs>>, &str);

/// Every way the engine ends a container that it does not kill at once, and its sleep rule.
const ENDS: [(&str, Sleep, End); 5] = [
    ("a stop", Sleep::Never, |e, id| {
        e.stop(id, None).unwrap();
    }),
    ("a sleep someone asks for", Sleep::Never, |e, id| {
        e.sleep_now(id).unwrap();
    }),
    ("its sleep rule", Sleep::After(1), |e, id| {
        eventually("it sleeps", || {
            e.lock().runtime.get(id).is_none_or(|r| r.ticket.is_none())
        });
    }),
    ("a restart", Sleep::Never, |e, id| {
        e.restart(id, None).unwrap();
    }),
    ("the engine's stop", Sleep::Never, |e, _| {
        e.engine_stop(true, false).unwrap();
    }),
];

/// A container with this stop signal and time of its own, run and then ended by `end`: the signals it got, and how
/// long that took.
fn ended(
    (sleep, end): (Sleep, End),
    signal: Option<&str>,
    secs: Option<i64>,
    deaf: bool,
) -> (Vec<i32>, Duration) {
    let (_, world, engine): (_, Arc<World>, _) = up();
    let mut spec = spec("pg", 0, sleep, &[]);
    spec.request.stop_signal = signal.map(str::to_owned);
    spec.request.stop_timeout = secs;
    let id = started(&engine, spec);
    if deaf {
        world.state.lock().unwrap().stubborn.push(id.clone());
    }
    let from = Instant::now();
    end(&engine, &id);
    let sent = world.state.lock().unwrap().signals.clone();
    let sent = sent.into_iter().filter(|(c, _)| *c == id).map(|(_, s)| s);
    (sent.collect(), from.elapsed())
}

#[test]
fn every_end_sends_the_containers_own_stop_signal() {
    for (what, sleep, end) in ENDS {
        for (signal, sent) in [(None, SIGTERM), (Some("SIGINT"), SIGINT)] {
            let (got, _) = ended((sleep, end), signal, None, false);
            assert_eq!(got, [sent], "{what}, {signal:?}");
        }
    }
}

#[test]
fn every_end_gives_the_containers_own_time_before_it_kills() {
    for (what, sleep, end) in ENDS {
        let (got, took) = ended((sleep, end), Some("SIGQUIT"), Some(1), true);
        assert_eq!(got, [3, SIGKILL], "{what}");
        // The sleep rule's own second of idle time comes first.
        let least = Duration::from_secs(1);
        assert!(
            (least..Duration::from_secs(6)).contains(&took),
            "{what}: {took:?}"
        );
    }
}

/// A process the signal never reaches (the first of a container, with no handler for it: `bun server.ts`) is not waited for
/// by a sleep: nothing uses it, and it does not know it is to end. Whoever does come to use it waited out the ten seconds.
/// To a stop it is as Docker has it.
#[test]
fn a_sleep_does_not_wait_for_a_process_that_cannot_hear_its_signal() {
    for (what, sleep, end) in ENDS {
        let (_, world, engine) = up();
        let mut spec = spec("api", 0, sleep, &[]);
        spec.request.stop_timeout = Some(3);
        let id = started(&engine, spec);
        world.state.lock().unwrap().deaf.push(id.clone());
        let from = Instant::now();
        end(&engine, &id);
        let (took, sleeps) = (from.elapsed(), what.contains("sleep"));
        let state = world.state.lock().unwrap();
        let sent: Vec<i32> = state.signals.iter().map(|(_, s)| *s).collect();
        assert_eq!(sent, [SIGTERM, SIGKILL], "{what}: it is asked all the same");
        let waited = took >= Duration::from_secs(3);
        assert_eq!(waited, !sleeps, "{what}: {took:?}");
    }
}

/// It is killed unasked only when that is certain. Whatever leaves a doubt (a look that cannot tell, one that finds it
/// would hear it after others that did not, an agent that never can tell) gives it its whole time: it may be a database
/// behind an init that waits for its signals by hand.
#[test]
fn a_sleep_gives_a_process_its_time_unless_it_surely_cannot_hear_its_signal() {
    let (no, unsure) = (Some(false), None);
    let rows: [(&str, Vec<Option<bool>>, bool); 9] = [
        ("sure at once", vec![no; 6], false),
        (
            "sure after a while",
            vec![unsure, no, unsure, no, no, no, no, no, no],
            false,
        ),
        ("it would hear it", vec![Some(true)], true),
        ("found out late", vec![no, no, Some(true)], true),
        (
            "a handler came just before the signal",
            vec![no, no, no, Some(true)],
            true,
        ),
        (
            "unsure for a moment once it was sent",
            vec![no, no, no, unsure, no, no, no],
            false,
        ),
        (
            "unsure ever after it was sent",
            [vec![no; 3], vec![unsure; 500]].concat(),
            true,
        ),
        ("never sure", vec![unsure; 500], true),
        (
            "never sure for long enough",
            [no, no, unsure].repeat(200),
            true,
        ),
    ];
    for (what, looks, waits) in rows {
        let (_, world, engine) = up();
        let mut spec = spec("db", 0, Sleep::After(3600), &[]);
        spec.request.stop_timeout = Some(2);
        let id = started(&engine, spec);
        {
            let mut state = world.state.lock().unwrap();
            state.stubborn.push(id.clone());
            state.looks = looks.into();
        }
        let from = Instant::now();
        engine.sleep_now(&id).unwrap();
        let took = from.elapsed();
        let waited = took >= Duration::from_secs(2);
        assert_eq!(waited, waits, "{what}: {took:?}");
        let state = world.state.lock().unwrap();
        let sent: Vec<i32> = state.signals.iter().map(|(_, s)| *s).collect();
        assert_eq!(sent, [SIGTERM, SIGKILL], "{what}");
    }
}

/// Its process may end by itself while it is being asked to: the agent then refuses the signal, and that is the end that
/// was asked for, not a failure (`docker restart -t 0` answered 409 now and then).
#[test]
fn a_process_that_ended_before_the_signal_reached_it_is_ended_all_the_same() {
    for (what, sleep, end) in ENDS {
        let (_, world, engine) = up();
        let id = started(&engine, spec("pg", 0, sleep, &[]));
        let (ends, of) = (Arc::clone(&world), id.clone());
        let then = Box::new(move || ends.exit(&of, 0));
        world.state.lock().unwrap().at_call = Some(("signal", then));
        end(&engine, &id);
        assert!(world.state.lock().unwrap().signals.is_empty(), "{what}");
    }
}

/// The engine is stopped while a container is going to sleep and does not heed its signal: the stop waits for that ending,
/// and then stops the VM. The container still sleeps, and its next use wakes it.
#[test]
fn the_engines_stop_waits_for_a_container_that_is_going_to_sleep() {
    let (_, world, engine) = up();
    let mut spec = spec("pg", 0, Sleep::Never, &[]);
    spec.request.stop_timeout = Some(1);
    let id = started(&engine, spec);
    world.state.lock().unwrap().stubborn.push(id.clone());
    let (sleeping, name) = (Arc::clone(&engine), id.clone());
    let sleep = std::thread::spawn(move || sleeping.sleep_now(&name).map(|_| ()));
    eventually("it is asked to end", || {
        !world.state.lock().unwrap().signals.is_empty()
    });
    engine.engine_stop(true, false).unwrap();
    crate::testkit::joined(sleep, "the sleep").unwrap();
    assert!(!world.state.lock().unwrap().vm_up);
    assert!(engine.inspect(&id).unwrap().asleep);
}

/// The ends of those going to sleep and of those the stop ends run beside each other: one after the other, their times
/// added up.
#[test]
fn the_engines_stop_ends_the_others_while_a_container_goes_to_sleep() {
    let (_, world, engine) = up();
    let made = ["pg", "web"].map(|name| {
        let mut spec = spec(name, 0, Sleep::Never, &[]);
        spec.request.stop_timeout = Some(2);
        started(&engine, spec)
    });
    let [pg, web] = &made;
    world.state.lock().unwrap().stubborn.push(pg.clone());
    let (sleeping, name) = (Arc::clone(&engine), pg.clone());
    let sleep = std::thread::spawn(move || sleeping.sleep_now(&name).map(|_| ()));
    eventually("it is asked to end", || {
        !world.state.lock().unwrap().signals.is_empty()
    });
    engine.engine_stop(true, false).unwrap();
    crate::testkit::joined(sleep, "the sleep").unwrap();
    let sent = world.state.lock().unwrap().signals.clone();
    let sent: Vec<(&str, i32)> = sent.iter().map(|(c, s)| (c.as_str(), *s)).collect();
    assert_eq!(
        sent,
        [(pg.as_str(), SIGTERM), (web, SIGTERM), (pg, SIGKILL)]
    );
}

/// The agent is told with the start, for the one end that is its own to make: the VM's, with the container running.
#[test]
fn a_start_says_how_the_container_is_asked_to_end() {
    let (_, world, engine) = up();
    let mut spec = spec("pg", 0, Sleep::Never, &[]);
    spec.request.stop_signal = Some("SIGINT".into());
    spec.request.stop_timeout = Some(60);
    let _ = started(&engine, spec);
    let start = world.state.lock().unwrap().last_start.clone().unwrap();
    assert_eq!(
        (&start["stop_signal"], &start["stop_secs"]),
        (&2.into(), &60.into())
    );
}

/// Its process may have ended by itself with output that a client does not read: no signal finds it, and its end is told
/// only once the kill lets that output go. `docker stop` failed, and a sleep left the record asleep beside it.
#[test]
fn a_process_that_ended_with_output_nobody_reads_is_ended_all_the_same() {
    for (what, sleep, end) in ENDS {
        let (_, world, engine) = up();
        let id = started(&engine, spec("loud", 0, sleep, &[]));
        world.state.lock().unwrap().unread.push(id.clone());
        end(&engine, &id);
        let sent = world.state.lock().unwrap().signals.clone();
        assert_eq!(sent, [(id, SIGKILL)], "{what}: only the kill is heard");
    }
}

/// A sleep that fails leaves the container as it was, awake: asleep on the record beside a process that runs, its next use
/// started a second one.
#[test]
fn a_sleep_that_could_not_end_the_process_leaves_the_container_awake() {
    let (_, world, engine) = up();
    let id = started(&engine, spec("pg", 0, Sleep::After(3600), &[]));
    world.state.lock().unwrap().refuses_signals = true;
    engine.sleep_now(&id).unwrap_err();
    let record = engine.inspect(&id).unwrap();
    assert!(!record.asleep && record.slept_ms.is_none(), "{record:?}");
    engine.rouse(&id, Trigger::Start).unwrap();
    assert_eq!(world.state.lock().unwrap().started.len(), 1, "one process");
    world.state.lock().unwrap().refuses_signals = false;
    engine.sleep_now(&id).unwrap();
    assert!(engine.inspect(&id).unwrap().asleep);
    eventually("nothing holds the VM", || !engine.in_use());
}

/// The VM dies under a container that is going to sleep: its process has ended with it, and holds no VM from then on.
#[test]
fn a_vm_that_dies_under_a_container_going_to_sleep_ends_its_process_too() {
    let (_, world, engine) = up();
    let mut spec = spec("pg", 0, Sleep::Never, &[]);
    spec.request.stop_timeout = Some(3);
    let id = started(&engine, spec);
    world.state.lock().unwrap().stubborn.push(id.clone());
    let (sleeping, name) = (Arc::clone(&engine), id.clone());
    let sleep = std::thread::spawn(move || sleeping.sleep_now(&name).map(|_| ()));
    eventually("it is asked to end", || {
        !world.state.lock().unwrap().signals.is_empty()
    });
    world.crash();
    let _ = crate::testkit::joined(sleep, "the sleep");
    eventually("nothing holds the VM", || !engine.in_use());
    assert!(engine.inspect(&id).unwrap().asleep);
}
