//! Any order of the things that can happen to containers: clients' requests, processes ending by themselves, the
//! daemon going away and coming back, the VM dying. After every step the stored state, the engine's memory and
//! the guest must tell one story.

use std::sync::Arc;

use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, RestartPolicy};
use proptest::prelude::*;

use crate::engine::{CreateSpec, Engine};
use crate::state::Phase;
use crate::testkit::{IMAGE, World, config, engine, eventually};

#[derive(Debug, Clone)]
enum Step {
    Create(u8, bool),
    Start(u8),
    Exit(u8, u8),
    Stop(u8),
    Kill(u8),
    Pause(u8, bool),
    Remove(u8, bool),
    DaemonRestart,
    VmCrash,
}

fn step() -> impl Strategy<Value = Step> {
    let which = 0u8..3;
    prop_oneof![
        3 => (which.clone(), any::<bool>()).prop_map(|(c, rm)| Step::Create(c, rm)),
        4 => which.clone().prop_map(Step::Start),
        3 => (which.clone(), 0u8..3).prop_map(|(c, code)| Step::Exit(c, code)),
        2 => which.clone().prop_map(Step::Stop),
        1 => which.clone().prop_map(Step::Kill),
        1 => (which.clone(), any::<bool>()).prop_map(|(c, p)| Step::Pause(c, p)),
        2 => (which, any::<bool>()).prop_map(|(c, force)| Step::Remove(c, force)),
        1 => Just(Step::DaemonRestart),
        1 => Just(Step::VmCrash),
    ]
}

fn name(which: u8) -> String {
    format!("c{which}")
}

fn is_up(engine: &Engine<SimFs>, id: &str) -> bool {
    engine
        .inspect(id)
        .is_ok_and(|r| matches!(r.phase, Phase::Running | Phase::Paused))
}

/// The story must be one: a container the state calls running is running in the guest and nothing else is.
fn agree(engine: &Arc<Engine<SimFs>>, world: &Arc<World>, after: &Step) {
    let settled = || {
        let mut stored: Vec<String> = engine
            .list()
            .into_iter()
            .filter(|c| matches!(c.phase, Phase::Running | Phase::Paused))
            .map(|c| c.id)
            .collect();
        stored.sort();
        let mut guest = world.running();
        guest.sort();
        stored == guest
    };
    eventually(&format!("state and guest agree after {after:?}"), settled);
    for record in engine.list() {
        let exited = record.phase == Phase::Exited;
        assert_eq!(
            exited,
            record.exit_code.is_some() && record.finished_ms.is_some()
                || exited && record.exit_code.is_some(),
            "{record:?}"
        );
    }
}

fn apply(engine: &mut Arc<Engine<SimFs>>, world: &Arc<World>, fs: &SimFs, step: &Step) {
    match step {
        Step::Create(c, rm) => {
            let request = ContainerRequest {
                restart: RestartPolicy::No,
                ..ContainerRequest::default()
            };
            let spec = CreateSpec {
                name: Some(name(*c)),
                image: IMAGE.into(),
                request,
                auto_remove: *rm,
                ..CreateSpec::default()
            };
            let _ = engine.create(spec);
        }
        Step::Start(c) => drop(engine.start(&name(*c))),
        Step::Exit(c, code) => {
            if let Ok(record) = engine.inspect(&name(*c)) {
                world.exit(&record.id, i32::from(*code));
                let id = record.id;
                eventually("the exit is recorded", || !is_up(engine, &id));
            }
        }
        Step::Stop(c) => drop(engine.stop(&name(*c), Some(1))),
        Step::Kill(c) => drop(engine.kill(&name(*c), "KILL")),
        Step::Pause(c, pause) => drop(engine.pause(&name(*c), *pause)),
        Step::Remove(c, force) => drop(engine.remove(&name(*c), *force, true)),
        Step::DaemonRestart => {
            if let Ok(agent) = engine.agent() {
                crate::agent::Agent::close(&*agent);
            }
            *engine = crate::testkit::engine(&fs.process_restart(), world, config());
            engine.resume();
        }
        Step::VmCrash => world.crash(),
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, .. ProptestConfig::default() })]

    #[test]
    fn state_memory_and_guest_tell_one_story(steps in proptest::collection::vec(step(), 1..24)) {
        let (fs, world) = (SimFs::new(), Arc::new(World::default()));
        let mut engine = engine(&fs, &world, config());
        engine.pull(IMAGE, None, &mut |_| {}).unwrap();
        for step in &steps {
            apply(&mut engine, &world, &fs, step);
            agree(&engine, &world, step);
        }
        // Whatever happened, everything can still be stopped and removed, and then nothing is left anywhere.
        for record in engine.list() {
            // A `--rm` container may finish removing itself between the list and this.
            match engine.remove(&record.id, true, true) {
                Ok(()) => {}
                Err(f) => prop_assert_eq!(f.code, doze_containers_proto::ErrorCode::NotFound),
            }
        }
        eventually("the guest holds nothing", || world.running().is_empty());
        prop_assert!(engine.list().is_empty());
    }
}
