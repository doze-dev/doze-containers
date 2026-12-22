//! The `out-of-memory` notice: an out-of-memory kill is said with the limit it met and the fix, and taken back when
//! the container ends another way, is started again by somebody, or is removed.

use std::sync::Arc;

use doze_containers_proto::control::EventKind;
use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, Resources, RestartPolicy};

use super::life::{made, phase, up};
use crate::control::event_of;
use crate::engine::needs::OUT_OF_MEMORY;
use crate::engine::{CreateSpec, Engine};
use crate::state::{Phase, What};
use crate::testkit::{IMAGE, World, eventually};

fn killed(engine: &Arc<Engine<SimFs>>, world: &Arc<World>, id: &str) {
    engine.start(id).unwrap();
    world.exit_oom(id);
    eventually("exited", || phase(engine, id) == Phase::Exited);
}

fn limited(engine: &Arc<Engine<SimFs>>, name: &str, bytes: i64) -> String {
    let request = ContainerRequest {
        resources: Resources {
            memory: bytes,
            ..Resources::default()
        },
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

#[test]
fn a_kill_at_the_containers_own_limit_names_that_limit_and_the_fix() {
    let (_, world, engine) = up();
    let id = limited(&engine, "cache", 256 << 20);
    let (_, live) = engine.subscribe(None);
    killed(&engine, &world, &id);
    let needs = engine.needs();
    assert_eq!(needs.len(), 1);
    let need = &needs[0];
    assert_eq!(
        (need.kind, need.subject.as_str()),
        (OUT_OF_MEMORY, id.as_str())
    );
    assert_eq!(
        need.fault.message,
        "cache ran out of memory: the kernel stopped it at its limit of 256 MiB"
    );
    assert!(
        need.fault
            .hint
            .as_deref()
            .unwrap()
            .contains("higher memory limit")
    );
    assert_eq!(need.details["limit"], "container");
    assert_eq!(need.details["limit_bytes"], (256u64 << 20).to_string());
    assert_eq!(need.details["exit_code"], "137");
    // Said as an event too, to whoever listens: the engine's own and Docker's.
    let said: Vec<_> = live
        .try_iter()
        .filter(|h| matches!(&h.what, What::NeedsYou { kind, .. } if kind == OUT_OF_MEMORY))
        .collect();
    assert_eq!(said.len(), 1);
    match event_of(&engine, &said[0]).map(|e| e.kind) {
        Some(EventKind::NeedsYou(notice)) => {
            assert_eq!(notice.details["limit"], "container");
            assert!(!notice.cleared);
        }
        other => panic!("the notice on the wire: {other:?}"),
    }
}

#[test]
fn a_kill_with_no_limit_of_its_own_names_the_engines_memory_and_ends_with_a_better_run() {
    let (_, world, engine) = up();
    let id = made(&engine, "builder", RestartPolicy::No);
    killed(&engine, &world, &id);
    let need = engine.needs().remove(0);
    let all = u64::from(engine.config.memory_mb) << 20;
    assert_eq!(need.details["limit"], "vm");
    assert_eq!(need.details["limit_bytes"], all.to_string());
    assert!(
        need.fault
            .message
            .starts_with("builder ran out of memory: all containers together may use "),
        "{}",
        need.fault.message
    );
    let hint = need.fault.hint.as_deref().unwrap();
    assert!(
        hint.contains("doze containers settings memory 8g")
            && hint.contains("dzc settings memory 8g"),
        "the setting a person can reach, by both commands: {hint}"
    );
    assert!(!hint.contains("doze-containersd"), "{hint}");
    // Started again by somebody: over. Killed again: said again. Ends another way: over.
    engine.start(&id).unwrap();
    eventually("taken back by the start", || engine.needs().is_empty());
    world.exit_oom(&id);
    eventually("said again", || engine.needs().len() == 1);
    engine.start(&id).unwrap();
    world.exit(&id, 0);
    eventually("exited", || phase(&engine, &id) == Phase::Exited);
    assert!(engine.needs().is_empty());
}

#[test]
fn a_removed_container_takes_its_notice_with_it() {
    let (_, world, engine) = up();
    let id = made(&engine, "gone", RestartPolicy::No);
    killed(&engine, &world, &id);
    assert_eq!(engine.needs().len(), 1);
    engine.remove(&id, true, false).unwrap();
    assert!(engine.needs().is_empty());
}
