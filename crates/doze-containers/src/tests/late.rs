//! A client that connects later: what the engine keeps for it, read through the control protocol's own client on
//! a real socket. The last wake of the VM and of each container, and the notices that stand, are in the views;
//! the `wake` event names its container; a notice that ended leaves the list and is said to be over.

use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::Arc;

use doze_containers_client::Client;
use doze_containers_proto::control::{
    Answer, ContainerPhase, ContainerView, EngineView, EventKind, NeedsYouView, Op, WakeView,
};
use doze_fs::sim::SimFs;

use super::net::up;
use super::waking::sleeper;
use crate::engine::needs::PULL_FAILED;
use crate::engine::{Engine, Trigger};
use crate::testkit::World;

const ABSENT: &str = "registry.test/absent:1";

/// The engine's socket served on a real Unix socket (the engine itself on the simulated disk).
pub(super) fn listening(engine: &Arc<Engine<SimFs>>, name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dzlate-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("engine.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let engine = Arc::clone(engine);
    std::thread::spawn(move || crate::serve::accept(&engine, &listener));
    path
}

fn status(client: &mut Client) -> EngineView {
    match client.call(Op::EngineStatus).unwrap() {
        Answer::Engine(view) => view,
        other => panic!("engine.status answered {other:?}"),
    }
}

fn listed(client: &mut Client, id: &str) -> ContainerView {
    match client.call(Op::ContainerList).unwrap() {
        Answer::Containers(all) => all.into_iter().find(|c| c.id == id).unwrap(),
        other => panic!("container.list answered {other:?}"),
    }
}

/// What the event stream replays, up to and with the first event `last` accepts.
fn replayed(client: &mut Client, last: impl Fn(&EventKind) -> bool) -> Vec<EventKind> {
    let mut seen = Vec::new();
    client
        .events(Some(0), |event| {
            let ends = last(&event.kind);
            seen.push(event.kind);
            !ends
        })
        .unwrap();
    seen
}

/// The wakes among `events`: (the container woken, the cause).
fn wakes_in(events: &[EventKind]) -> Vec<(Option<String>, String)> {
    events
        .iter()
        .filter_map(|kind| match kind {
            EventKind::Wake {
                cause, container, ..
            } => Some((container.clone(), cause.clone())),
            _ => None,
        })
        .collect()
}

/// A container asleep in a VM that sleeps too, woken by `start`; then a pull that fails.
fn woken_and_in_need(engine: &Arc<Engine<SimFs>>, world: &Arc<World>) -> String {
    let id = sleeper(engine, world, "db", "");
    engine.stop_engine().unwrap();
    engine.rouse(&id, Trigger::Start).unwrap();
    engine.pull(ABSENT, None, &mut |_| {}).unwrap_err();
    id
}

#[test]
fn a_client_that_connects_after_a_wake_and_a_notice_is_told_both() {
    let (_, world, engine) = up();
    let id = woken_and_in_need(&engine, &world);
    let short = &id[..12];
    let of_container = engine.inspect(&id).unwrap().last_wake.expect("its wake");
    // The VM slept too: the engine's last wake is the same wait, with the container named.
    let of_vm = engine.last_wake().expect("the engine's wake is kept");
    assert_eq!(of_vm.took_ms, of_container.took_ms);

    // Nobody was connected while any of that happened.
    let mut client = Client::connect(&listening(&engine, "both")).unwrap();
    let view = status(&mut client);
    assert_eq!(
        view.last_wake,
        Some(WakeView {
            cause: format!("start of {short}"),
            took_ms: of_vm.took_ms,
            stages: of_vm.stages.clone(),
            at_ms: of_vm.at_ms,
            client: None,
        })
    );
    let container = listed(&mut client, &id);
    assert_eq!(container.phase, ContainerPhase::Running);
    assert_eq!(
        container.last_wake,
        Some(WakeView {
            cause: "start".into(),
            took_ms: of_container.took_ms,
            stages: of_container.stages.clone(),
            at_ms: of_container.at_ms,
            client: None,
        })
    );
    match client
        .call(Op::ContainerInspect {
            container: "db".into(),
        })
        .unwrap()
    {
        Answer::Container(one) => assert_eq!(one.last_wake, container.last_wake),
        other => panic!("container.inspect answered {other:?}"),
    }

    let [notice] = view.needs_you.as_slice() else {
        panic!("one notice stands: {:?}", view.needs_you);
    };
    assert_eq!(
        (notice.kind.as_str(), notice.subject.as_str()),
        (PULL_FAILED, ABSENT)
    );
    assert!(
        notice
            .fault
            .message
            .starts_with("Pulling registry.test/absent:1 failed: ")
    );
    assert!(!notice.cleared && notice.since_ms > 0);
    assert_eq!(notice.details["image"], ABSENT);

    // The replayed events say the same: the VM's wake names no container, the container's names it, and the
    // notice is the one that stands.
    let is_notice = |kind: &EventKind| matches!(kind, EventKind::NeedsYou(_));
    let events = replayed(&mut client, is_notice);
    let wakes = wakes_in(&events);
    let (_, last_two) = wakes.split_at(wakes.len() - 2);
    assert_eq!(
        last_two,
        [
            (None, format!("start of {short}")),
            (Some(id.clone()), "start".to_owned()),
        ]
    );
    assert_eq!(events.last(), Some(&EventKind::NeedsYou(notice.clone())));
}

#[test]
fn a_notice_that_ended_leaves_the_list_and_is_said_to_be_over() {
    let (_, _world, engine) = up();
    engine.pull(ABSENT, None, &mut |_| {}).unwrap_err();
    let path = listening(&engine, "over");
    let mut before = Client::connect(&path).unwrap();
    let stood: Vec<NeedsYouView> = status(&mut before).needs_you;
    assert_eq!(stood.len(), 1);

    engine.pull_worked(ABSENT);

    let mut after = Client::connect(&path).unwrap();
    assert_eq!(status(&mut after).needs_you, [], "nothing stands");
    let over = |kind: &EventKind| matches!(kind, EventKind::NeedsYou(n) if n.cleared);
    let notices: Vec<NeedsYouView> = replayed(&mut after, over)
        .into_iter()
        .filter_map(|kind| match kind {
            EventKind::NeedsYou(notice) => Some(notice),
            _ => None,
        })
        .collect();
    let mut taken_back = stood[0].clone();
    taken_back.cleared = true;
    assert_eq!(notices, [stood[0].clone(), taken_back]);
    // A client that keeps what stands from the events ends with nothing, as the view says.
    let mut standing: Vec<NeedsYouView> = Vec::new();
    for notice in notices {
        standing.retain(|n| !(n.kind == notice.kind && n.subject == notice.subject));
        if !notice.cleared {
            standing.push(notice);
        }
    }
    assert!(standing.is_empty());
}
