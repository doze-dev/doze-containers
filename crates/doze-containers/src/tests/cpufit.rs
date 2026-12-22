//! A container made with CPU limits the VM could give then, in a VM that has fewer CPUs now.

use std::sync::Arc;

use doze_containers_proto::control::Configure;
use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, Resources};

use super::life::log_text;
use crate::engine::{CreateSpec, Engine};
use crate::testkit::{IMAGE, World, config, engine as open, eventually};

fn spec(name: &str, resources: Resources) -> CreateSpec {
    CreateSpec {
        name: Some(name.to_owned()),
        image: IMAGE.to_owned(),
        request: ContainerRequest {
            resources,
            ..ContainerRequest::default()
        },
        ..CreateSpec::default()
    }
}

/// The cgroup files the agent was last told to start a process with.
fn started_with(engine: &Arc<Engine<SimFs>>, world: &World, id: &str) -> String {
    engine.start(id).unwrap();
    let start = world.state.lock().unwrap().last_start.clone().unwrap();
    let files = start["plan"]["cgroup"]["files"].to_string();
    world.exit(id, 0);
    eventually("it has ended", || {
        engine.inspect(id).unwrap().phase == crate::state::Phase::Exited
    });
    files
}

/// A machine of ten cores whose VM had all ten when the containers were made, and has the engine's own eight now.
fn shrunk() -> (Arc<World>, Arc<Engine<SimFs>>, String, String) {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut machine = config();
    machine.machine_cpus = 10;
    machine.size_to_machine();
    let engine = open(&fs, &world, machine);
    let cpus = |n| Configure {
        cpus: Some(n),
        ..Configure::default()
    };
    engine.configure(cpus(10)).unwrap();
    engine.wake().unwrap();
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let limited = Resources {
        nano_cpus: 10_000_000_000,
        ..Resources::default()
    };
    let pinned = Resources {
        cpuset_cpus: "6-9".into(),
        ..Resources::default()
    };
    let limited = engine.create(spec("limited", limited)).unwrap().id;
    let pinned = engine.create(spec("pinned", pinned)).unwrap().id;
    engine.configure(cpus(0)).unwrap();
    engine.engine_stop(true, false).unwrap();
    engine.wake().unwrap();
    assert_eq!(engine.vm_size().cpus, 8);
    (world, engine, limited, pinned)
}

/// It used to fail every start, wake, exec and health probe from then on: the plan refuses a limit above the
/// VM's CPUs. A container that exists keeps starting, with what the VM has, and its log says so once.
#[test]
fn a_container_made_with_more_cpus_than_the_vm_has_now_still_starts() {
    let (world, engine, limited, pinned) = shrunk();

    let files = started_with(&engine, &world, &limited);
    assert!(
        files.contains("800000 100000"),
        "eight CPUs' quota: {files}"
    );
    let said = log_text(&engine, &limited);
    let line =
        "doze: the VM has 8 CPUs now: it was made with a limit of 10.00 CPUs and runs with 8\n";
    assert_eq!(said.matches(line).count(), 1, "{said}");
    started_with(&engine, &world, &limited);
    assert_eq!(
        log_text(&engine, &limited).matches(line).count(),
        1,
        "said once"
    );

    let files = started_with(&engine, &world, &pinned);
    assert!(files.contains("6-7"), "the CPUs that exist: {files}");
    assert!(!files.contains("6-9"), "{files}");
    assert!(log_text(&engine, &pinned).contains("it was made for CPUs 6-9 and runs on 6-7"));

    // The record keeps what was asked: a VM given its CPUs back gives the container its own again.
    assert_eq!(
        engine
            .inspect(&limited)
            .unwrap()
            .request
            .resources
            .nano_cpus,
        10_000_000_000
    );
}

/// A new container is checked against the VM as it is, as before, and the refusal names its count.
#[test]
fn a_new_container_that_asks_for_more_cpus_than_the_vm_has_is_refused_with_the_count() {
    let (_world, engine, _, _) = shrunk();
    let asks = Resources {
        nano_cpus: 10_000_000_000,
        ..Resources::default()
    };
    let refused = engine.create(spec("new", asks)).unwrap_err();
    assert!(
        refused.message.contains("only 8 CPUs available"),
        "{}",
        refused.message
    );
    let pins = Resources {
        cpuset_cpus: "9".into(),
        ..Resources::default()
    };
    assert!(engine.create(spec("pin", pins)).is_err());
}
