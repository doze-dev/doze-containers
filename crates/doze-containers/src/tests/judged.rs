//! How a container is judged ready as a client says it with `container.ready`: when it may be said, what a run under way
//! does then, and that it is kept.

use std::time::Duration;

use doze_containers_client::Client;
use doze_containers_proto::ErrorCode;
use doze_containers_proto::control::{Answer, Op, ReadyAsk, ReadyState, Sleep};
use doze_containers_proto::labels::READY;
use doze_fs::sim::SimFs;

use super::net::{calls, up};
use super::ports::{PORTS, free_port};
use super::ready::{is, listens, ready, spec, started};
use crate::engine::Engine;
use crate::testkit::{config, engine as open, eventually, wakes};

const MS: fn(u64) -> Duration = Duration::from_millis;

fn ask(probe: Option<&str>, within_ms: Option<u64>) -> ReadyAsk {
    ReadyAsk {
        probe: probe.map(str::to_owned),
        within_ms,
    }
}

/// How a container is judged is said with `container.ready` and kept with it: before it has run, for a run that starts,
/// is ready or is late, and for the runs after a sleep and under another daemon. Its container is never made again.
#[test]
fn how_it_is_judged_may_change_while_the_container_lives() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (fs, world, engine) = up();
    listens(&world, Duration::ZERO);
    let port = free_port();
    let id = engine
        .create(spec("pg", port, Sleep::Default, &[]))
        .unwrap()
        .id;
    let never = ask(Some("log:up"), Some(700));
    engine.ask_ready("pg", &never).unwrap();
    engine.start(&id).unwrap();
    let said = |engine: &Engine<SimFs>| {
        let view = ready(engine, &id).unwrap();
        (view.state, view.probe, view.within_ms)
    };
    assert_eq!(
        said(&engine),
        (ReadyState::Starting, "log \"up\"".into(), 700)
    );
    eventually("its bound goes by", || {
        is(&engine, &id, ReadyState::NotReady)
    });
    // More time: it is starting again, and a client waits.
    engine
        .ask_ready(&id, &ask(Some("log:up"), Some(60_000)))
        .unwrap();
    assert_eq!(said(&engine).0, ReadyState::Starting);
    assert!(engine.keeps_waiting(&id, 5432));
    // By its ports, as when nothing is asked: ready at once.
    engine.ask_ready(&id, &ask(None, None)).unwrap();
    let by_port = (ReadyState::Ready, "port 5432".to_owned(), 120_000);
    eventually("ready by its port", || said(&engine) == by_port);
    // Ready, and judged by a line it has written already: this run's log is read from its beginning.
    eventually("its stream is carried", || {
        !world.state.lock().unwrap().streams.is_empty()
    });
    world.output(&id, 1, b"up\n");
    let up = ask(Some("log:up"), None);
    engine.ask_ready(&id, &up).unwrap();
    let by_log = (ReadyState::Ready, "log \"up\"".to_owned(), 120_000);
    eventually("ready by its log", || said(&engine) == by_log);
    let probes = wakes::of(&engine, "ready");
    engine.ask_ready(&id, &up).unwrap();
    std::thread::sleep(MS(100));
    assert_eq!(wakes::of(&engine, "ready"), probes, "said before: nothing");
    // The next run, and another daemon.
    engine.stop(&id, Some(1)).unwrap();
    engine.start(&id).unwrap();
    assert_eq!(
        said(&engine).0,
        ReadyState::Starting,
        "the line was the last run's"
    );
    engine.hand_over();
    drop(engine);
    let engine = open(&fs, &world, config());
    engine.resume();
    eventually("taken over", || ready(&engine, &id).is_some());
    assert_eq!(said(&engine).1, "log \"up\"");
}

#[test]
fn what_cannot_be_probed_is_refused_and_changes_nothing() {
    let (_, _, engine) = up();
    let id = started(&engine, spec("pg", 0, Sleep::Never, &[(READY, "log:up")]));
    let said = || ready(&engine, &id).unwrap().probe;
    for (wrong, says) in [
        (ask(Some("sometimes"), None), "want port, health"),
        (ask(Some("health"), None), "needs a health check"),
        (ask(None, Some(0)), "want from 1"),
    ] {
        let refused = engine.ask_ready(&id, &wrong).unwrap_err();
        assert_eq!(refused.code, ErrorCode::Invalid);
        assert!(refused.message.contains(says), "{}", refused.message);
    }
    assert_eq!(said(), "log \"up\"");
}

/// A probe of the old way that is under way when the way changes says nothing of the new one.
#[test]
fn a_probe_under_way_is_not_taken_for_the_next_ones() {
    let (_, world, engine) = up();
    let id = started(
        &engine,
        spec("web", 0, Sleep::Never, &[(READY, "exec:old")]),
    );
    eventually("the old one runs", || world.execs_running() == 1);
    engine.ask_ready(&id, &ask(Some("log:new"), None)).unwrap();
    world.end_execs(0);
    std::thread::sleep(MS(500));
    assert_eq!(ready(&engine, &id).unwrap().state, ReadyState::Starting);
    assert_eq!(calls(&world, "exec"), 1, "and it is not run again");
}

/// The wait and the way in one request, as doze's daemon sends it.
#[test]
fn a_wait_over_the_socket_says_how_to_judge() {
    let (_, world, engine) = up();
    world.state.lock().unwrap().exec_ends = [(1, "no"), (0, "")].into();
    let id = started(&engine, spec("web", 0, Sleep::Never, &[]));
    let mut client = Client::connect(&super::late::listening(&engine, "asks")).unwrap();
    let asked = client.call(Op::ContainerReady {
        container: id,
        by: Some(ask(Some("exec:check"), Some(30_000))),
    });
    let Ok(Answer::Container(view)) = asked else {
        panic!("container.ready answered {asked:?}");
    };
    let view = view.ready.unwrap();
    assert_eq!((view.state, view.within_ms), (ReadyState::Ready, 30_000));
    assert_eq!(view.probe, "exec /bin/sh -c check");
}
