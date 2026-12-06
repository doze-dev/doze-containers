//! The frozen stretch: a container the sleep policy has frozen and not yet stopped reads `dozing` to control
//! clients (and `running` to Docker's), a use of it thaws it at once, and entering and leaving are `container`
//! events. Storyboard, transition 2: "frozen · wakes at once".

use std::sync::Arc;
use std::sync::mpsc::Receiver;

use doze_containers_proto::control::{ContainerPhase, EventKind, Sleep};
use doze_fs::sim::SimFs;
use doze_runspec::NetworkMode;

use super::net::{calls, on, up};
use super::ports::{PORTS, ask, free_port};
use crate::control::event_of;
use crate::engine::{Engine, Roused, Trigger, roused};
use crate::state::{Happening, What};
use crate::testkit::eventually;

const TRIGGERS: [Trigger; 6] = [
    Trigger::Connection { port: 5432 },
    Trigger::Datagram { port: 5353 },
    Trigger::Exec { tty: false },
    Trigger::Exec { tty: true },
    Trigger::Start,
    Trigger::Attach,
];

fn phase(engine: &Engine<SimFs>, id: &str) -> ContainerPhase {
    engine.view(&engine.inspect(id).unwrap()).phase
}

/// A running container with a sleep rule an hour away, frozen now as the policy freezes an idle one.
fn dozing(engine: &Arc<Engine<SimFs>>, name: &str, ports: &str) -> String {
    let id = on(engine, name, NetworkMode::Bridge, ports, Sleep::After(3600));
    let agent = engine.lock().agent.clone().unwrap();
    engine.freeze_idle(&id, &agent);
    id
}

/// The phases `id`'s `container` events read since the last look, as a control client gets them. An event
/// carries the state at the time it is read, so this is read after each step.
fn told(
    engine: &Arc<Engine<SimFs>>,
    live: &Receiver<Arc<Happening>>,
    id: &str,
) -> Vec<ContainerPhase> {
    live.try_iter()
        .filter_map(|h| match event_of(engine, &h)?.kind {
            EventKind::Container(c) if c.id == id => Some(c.phase),
            _ => None,
        })
        .collect()
}

fn wakes(live: &Receiver<Arc<Happening>>) -> usize {
    live.try_iter()
        .filter(|h| matches!(h.what, What::Wake { .. }))
        .count()
}

/// The row of the table for `dozing`, through the engine: whatever the use, it is thawed at once, reads
/// `running`, and nothing is counted or announced as a wake.
#[test]
fn every_use_of_a_dozing_container_thaws_it_at_once_and_is_not_a_wake() {
    for by in TRIGGERS {
        let (_, world, engine) = up();
        let id = dozing(&engine, "pg", "");
        let case = format!("dozing met by {by:?}");
        assert_eq!(phase(&engine, &id), ContainerPhase::Dozing, "{case}");
        assert_eq!(roused(ContainerPhase::Dozing, by), Roused::Thaw, "{case}");
        let docker = crate::docker::state_word_for_tests(&engine.inspect(&id).unwrap());
        assert_eq!(docker, "running", "{case}: to a Docker client it runs");
        let (_, live) = engine.subscribe(None);

        engine.rouse(&id, by).unwrap();

        assert_eq!(phase(&engine, &id), ContainerPhase::Running, "{case}");
        assert_eq!(calls(&world, "thaw"), 1, "{case}: thawed, once");
        assert_eq!(calls(&world, "start"), 1, "{case}: nothing was started");
        let record = engine.inspect(&id).unwrap();
        assert_eq!((record.wakes, record.last_wake), (0, None), "{case}");
        assert_eq!(wakes(&live), 0, "{case}: no wake");
        // A second use finds it running: nothing more is asked of the agent.
        engine.rouse(&id, by).unwrap();
        assert_eq!(calls(&world, "thaw"), 1, "{case}");
    }
}

#[test]
fn entering_and_leaving_the_frozen_stretch_are_container_events() {
    let (_, world, engine) = up();
    let id = on(&engine, "pg", NetworkMode::Bridge, "", Sleep::After(3600));
    let (_, live) = engine.subscribe(None);
    let agent = engine.lock().agent.clone().unwrap();

    engine.freeze_idle(&id, &agent);
    assert_eq!(told(&engine, &live, &id), [ContainerPhase::Dozing]);
    assert_eq!(
        engine
            .list()
            .iter()
            .map(|c| engine.view(c).phase)
            .collect::<Vec<_>>(),
        [ContainerPhase::Dozing],
        "`container.list` says the same"
    );

    engine.rouse(&id, Trigger::Attach).unwrap();
    assert_eq!(told(&engine, &live, &id), [ContainerPhase::Running]);

    // A freeze the agent refuses changes nothing: it stays `running` and nothing is said.
    world.forget(&id);
    world.state.lock().unwrap().vm_up = false;
    engine.freeze_idle(&id, &agent);
    assert_eq!(phase(&engine, &id), ContainerPhase::Running);
    assert_eq!(told(&engine, &live, &id), []);
}

/// The storyboard's claim, on a real connection: a frozen container answers the connection that finds it frozen,
/// thawed before the connection is carried.
#[test]
fn a_connection_during_the_frozen_stretch_thaws_it_at_once_and_is_answered() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    let port = free_port();
    let id = dozing(&engine, "pg", &format!("127.0.0.1:{port}:80"));
    assert_eq!(phase(&engine, &id), ContainerPhase::Dozing);
    let (_, live) = engine.subscribe(None);

    assert_eq!(ask(port).unwrap(), b"pong");

    assert_eq!(phase(&engine, &id), ContainerPhase::Running);
    let asked = world.state.lock().unwrap().calls.clone();
    let at = |name: &str| asked.iter().rposition(|c| c == name);
    assert!(
        at("thaw").is_some() && at("thaw") > at("freeze"),
        "thawed after the freeze: {asked:?}"
    );
    assert_eq!(calls(&world, "start"), 1, "it was not started again");
    assert_eq!(
        told(&engine, &live, &id).first(),
        Some(&ContainerPhase::Running)
    );
    assert_eq!(wakes(&live), 0, "a thaw is not a wake");
}

/// The policy's own road, on its timers: idle for its second it is frozen and reads `dozing`; a second later it
/// is stopped and reads `asleep`.
#[test]
fn an_idle_container_dozes_and_then_sleeps() {
    let (_, world, engine) = up();
    let (_, live) = engine.subscribe(None);
    let id = on(&engine, "pg", NetworkMode::Bridge, "", Sleep::After(1));
    assert_eq!(phase(&engine, &id), ContainerPhase::Running);
    eventually("it is frozen once idle", || {
        phase(&engine, &id) == ContainerPhase::Dozing
    });
    assert_eq!(calls(&world, "freeze"), 1);
    assert!(
        world.running().contains(&id),
        "frozen, it still holds its memory"
    );
    let _ = told(&engine, &live, &id);
    eventually("it is put to sleep", || {
        phase(&engine, &id) == ContainerPhase::Asleep && !world.running().contains(&id)
    });
    assert_eq!(
        told(&engine, &live, &id).first(),
        Some(&ContainerPhase::Asleep),
        "leaving the frozen stretch for sleep is said"
    );
}

/// `stop` of a dozing container thaws it before the stop signal, which a frozen process would not take until the
/// grace ran out.
#[test]
fn a_stop_thaws_a_dozing_container_before_it_signals_it() {
    let (_, world, engine) = up();
    let id = dozing(&engine, "pg", "");
    engine.stop(&id, Some(10)).unwrap();
    let asked = world.state.lock().unwrap().calls.clone();
    let at = |name: &str| asked.iter().rposition(|c| c == name).unwrap();
    assert!(
        at("freeze") < at("thaw") && at("thaw") < at("signal"),
        "{asked:?}"
    );
    assert_eq!(phase(&engine, &id), ContainerPhase::Exited);
    assert!(!engine.lock().runtime.get(&id).is_some_and(|r| r.frozen));
}

/// The user's pause is theirs: a paused container reads `running`, as before, dozing or not when it was paused.
#[test]
fn a_container_the_user_paused_does_not_read_dozing() {
    let (_, _world, engine) = up();
    let id = dozing(&engine, "pg", "");
    engine.pause(&id, true).unwrap();
    assert_eq!(phase(&engine, &id), ContainerPhase::Running);
    engine.pause(&id, false).unwrap();
    assert_eq!(phase(&engine, &id), ContainerPhase::Running);
}
