//! A sleeping container's wake as clients are told it: the `waking` phase while it lasts, the `wake` event with
//! what woke it, the last wake kept for a client that comes later, and the table of what a use does in each
//! phase, driven through the engine. The wake is held in the middle of the agent's `start` (`State::at_call`):
//! nothing here waits for a moment to happen.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use doze_containers_proto::control::{ContainerPhase, EventKind, Exec, Sleep};
use doze_fs::sim::SimFs;
use doze_runspec::NetworkMode;

use super::net::{on, up};
use super::ports::{PORTS, ask, free_port};
use crate::control::event_of;
use crate::engine::{CreateSpec, Engine, Following, Roused, Trigger, roused};
use crate::state::{Happening, What};
use crate::testkit::{World, config, engine as open, eventually, joined};

const TRIGGERS: [Trigger; 6] = [
    Trigger::Connection { port: 5432 },
    Trigger::Datagram { port: 5353 },
    Trigger::Exec { tty: false },
    Trigger::Exec { tty: true },
    Trigger::Start,
    Trigger::Attach,
];

/// A container that has gone to sleep, and from now on sleeps only after an hour idle: woken, it stays awake.
pub(super) fn sleeper(
    engine: &Arc<Engine<SimFs>>,
    world: &Arc<World>,
    name: &str,
    ports: &str,
) -> String {
    let id = on(engine, name, NetworkMode::Bridge, ports, Sleep::After(0));
    // Asleep, and the engine has taken its process's exit (which lets go of the VM): the guest ending the process
    // comes first, and a test that went on from there met a VM still held (seen on CI's Linux).
    eventually("it is put to sleep", || {
        let exit_taken = |r: &crate::engine::Runtime| r.ticket.is_none();
        engine.inspect(&id).unwrap().asleep
            && !world.running().contains(&id)
            && engine.lock().runtime.get(&id).is_some_and(exit_taken)
    });
    let mut inner = engine.lock();
    let mut record = inner.store.containers[&id].clone();
    record.sleep = Sleep::After(3600);
    inner.store.put_container(record, false).unwrap();
    id
}

fn phase(engine: &Engine<SimFs>, id: &str) -> ContainerPhase {
    engine.view(&engine.inspect(id).unwrap()).phase
}

/// The wakes announced so far: (the container woken, the cause).
fn wakes(live: &Receiver<Arc<Happening>>) -> Vec<(Option<String>, String)> {
    live.try_iter()
        .filter_map(|h| match &h.what {
            What::Wake {
                cause, container, ..
            } => Some((container.clone(), cause.clone())),
            _ => None,
        })
        .collect()
}

/// From now, the agent's next `start` runs `then` half way: the wake is in flight there.
fn mid_wake(world: &Arc<World>, then: impl FnOnce() + Send + 'static) {
    world.state.lock().unwrap().at_call = Some(("start", Box::new(then)));
}

#[test]
fn a_sleeper_reads_waking_while_it_is_woken_and_docker_clients_see_it_running() {
    let (_, world, engine) = up();
    let id = sleeper(&engine, &world, "db", "");
    assert_eq!(phase(&engine, &id), ContainerPhase::Asleep);
    let (_, live) = engine.subscribe(None);
    let (seen_tx, seen) = channel();
    let (watching, name) = (Arc::clone(&engine), id.clone());
    mid_wake(&world, move || {
        // `container.list` and `container.inspect` are this view; the event is the same view, as a reader gets it.
        let listed = watching.list().into_iter().find(|c| c.id == name).unwrap();
        let told: Vec<ContainerPhase> = live
            .try_iter()
            .filter_map(|h| match event_of(&watching, &h)?.kind {
                EventKind::Container(c) if c.id == name => Some(c.phase),
                _ => None,
            })
            .collect();
        let docker = crate::docker::state_word_for_tests(&watching.inspect(&name).unwrap());
        let _ = seen_tx.send((watching.view(&listed).phase, told, docker));
    });
    engine.rouse(&id, Trigger::Exec { tty: false }).unwrap();
    let (listed, told, docker) = seen.recv().unwrap();
    assert_eq!(listed, ContainerPhase::Waking, "list and inspect, mid-wake");
    assert_eq!(
        told,
        [ContainerPhase::Waking],
        "one `container` event when the wake began, read mid-wake"
    );
    assert_eq!(
        docker, "running",
        "to a Docker client it never stopped running"
    );
    assert_eq!(phase(&engine, &id), ContainerPhase::Running);
    assert!(world.running().contains(&id));
}

/// An attach is waking it; `by` arrives in the middle of that wake, on a thread of its own (it waits for the wake,
/// which waits for this hook).
fn joins_a_wake(
    engine: &Arc<Engine<SimFs>>,
    world: &Arc<World>,
    id: &str,
    by: Trigger,
    live: &Receiver<Arc<Happening>>,
    case: &str,
) {
    let (tx, second) = channel();
    let (joining, name) = (Arc::clone(engine), id.to_owned());
    mid_wake(world, move || {
        assert_eq!(phase(&joining, &name), ContainerPhase::Waking);
        assert_eq!(roused(phase(&joining, &name), by), Roused::Join);
        let _ = tx.send(std::thread::spawn(move || joining.rouse(&name, by)));
        // Long enough for it to be waiting on the wake; were it late it would find the container running, and
        // nothing below would differ.
        std::thread::sleep(Duration::from_millis(20));
    });
    engine.rouse(id, Trigger::Attach).unwrap();
    joined(second.recv().unwrap(), case).unwrap();
    assert_eq!(
        wakes(live),
        [(Some(id.to_owned()), "attach".to_owned())],
        "{case}: one wake, the first use's"
    );
    assert_eq!(engine.inspect(id).unwrap().wakes, 1, "{case}");
    assert_eq!(phase(engine, id), ContainerPhase::Running, "{case}");
}

/// Every (phase, trigger) pair through the engine: what the table says is what happens, and a wake says what
/// woke it.
#[test]
fn every_use_in_every_phase_does_what_the_table_says() {
    let phases = [
        ContainerPhase::Created,
        ContainerPhase::Running,
        ContainerPhase::Asleep,
        ContainerPhase::Waking,
        ContainerPhase::Exited,
    ];
    for at in phases {
        for by in TRIGGERS {
            let (_, world, engine) = up();
            let id = match at {
                ContainerPhase::Created => {
                    let spec = CreateSpec {
                        name: Some("ct".into()),
                        image: crate::testkit::IMAGE.into(),
                        sleep: Sleep::After(3600),
                        ..CreateSpec::default()
                    };
                    engine.create(spec).unwrap().id
                }
                ContainerPhase::Running | ContainerPhase::Exited => {
                    on(&engine, "ct", NetworkMode::Bridge, "", Sleep::After(3600))
                }
                _ => sleeper(&engine, &world, "ct", ""),
            };
            if at == ContainerPhase::Exited {
                world.exit(&id, 0);
                eventually("exited", || phase(&engine, &id) == at);
            }
            let (_, live) = engine.subscribe(None);
            let case = format!("{at:?} met by {by:?}");
            if at == ContainerPhase::Waking {
                joins_a_wake(&engine, &world, &id, by, &live, &case);
                continue;
            }
            assert_eq!(phase(&engine, &id), at, "{case}: the phase it starts in");
            let expected = roused(at, by);
            engine.rouse(&id, by).unwrap();
            let record = engine.inspect(&id).unwrap();
            match expected {
                Roused::Wake => {
                    assert_eq!(wakes(&live), [(Some(id.clone()), by.cause())], "{case}");
                    assert_eq!(record.wakes, 1, "{case}");
                    assert_eq!(
                        record.last_wake.map(|w| w.cause),
                        Some(by.cause()),
                        "{case}"
                    );
                    assert_eq!(phase(&engine, &id), ContainerPhase::Running, "{case}");
                    assert!(world.running().contains(&id), "{case}");
                }
                Roused::Touch | Roused::Pass => {
                    assert_eq!(wakes(&live), [], "{case}: no wake");
                    assert_eq!((record.wakes, record.last_wake), (0, None), "{case}");
                    assert_eq!(phase(&engine, &id), at, "{case}: where it was");
                    let runs = world.running().contains(&id);
                    assert_eq!(runs, at == ContainerPhase::Running, "{case}");
                }
                Roused::Join | Roused::Thaw => {
                    unreachable!("a waking container is joined, a dozing one thawed (dozing.rs)")
                }
            }
        }
    }
}

/// The ways in a client has, each saying what it was: a connection names the port on this machine, and an exec
/// says whether it had a terminal (a shell a person opened) or not (a command, a health check).
#[test]
fn a_connection_and_an_exec_each_say_what_woke_the_container() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    let port = free_port();
    let id = sleeper(&engine, &world, "web", &format!("127.0.0.1:{port}:80"));
    let (_, live) = engine.subscribe(None);
    assert_eq!(ask(port).unwrap(), b"pong");
    assert_eq!(
        wakes(&live),
        [(Some(id.clone()), format!("published port {port}"))]
    );

    let other = sleeper(&engine, &world, "worker", "");
    let exec = Exec {
        container: other.clone(),
        argv: vec!["true".into()],
        env: Vec::new(),
        user: None,
        working_dir: None,
        tty: false,
    };
    engine.exec_create(exec.clone()).unwrap();
    assert_eq!(wakes(&live), [(Some(other), "exec".to_owned())]);

    // The same exec with a terminal attached is a person's shell, and says so; with the VM asleep too, the VM's
    // wake says the same.
    let shell = sleeper(&engine, &world, "shell", "");
    engine.stop_engine().unwrap();
    let _ = wakes(&live);
    let with_terminal = Exec {
        container: shell.clone(),
        tty: true,
        ..exec
    };
    engine.exec_create(with_terminal).unwrap();
    assert_eq!(
        wakes(&live),
        [
            (None, format!("exec tty of {}", &shell[..12])),
            (Some(shell), "exec tty".to_owned())
        ]
    );
}

/// A wake that fails: the container is asleep again (a later use tries again; nothing here does), it was told,
/// and no wake is announced or counted.
#[test]
fn a_wake_that_fails_leaves_the_container_asleep_and_announces_no_wake() {
    let (_, world, engine) = up();
    let id = sleeper(&engine, &world, "broken", "");
    let (_, live) = engine.subscribe(None);
    // The agent has no root for it when `start` comes: it refuses.
    let (forgetful, name) = (Arc::clone(&world), id.clone());
    mid_wake(&world, move || forgetful.forget(&name));
    let refused = engine.rouse(&id, Trigger::Start).unwrap_err();
    assert_eq!(refused.message, "not prepared");
    assert_eq!(phase(&engine, &id), ContainerPhase::Asleep);
    let happenings: Vec<Arc<Happening>> = live.try_iter().collect();
    let told = |h: &&Arc<Happening>| matches!(&h.what, What::Container { id: c } if *c == id);
    assert_eq!(
        happenings.iter().filter(told).count(),
        2,
        "told when the wake began and when it ended without it"
    );
    assert!(
        !happenings
            .iter()
            .any(|h| matches!(h.what, What::Wake { .. }))
    );
    let record = engine.inspect(&id).unwrap();
    assert_eq!((record.wakes, record.last_wake), (0, None));
    assert_eq!(
        world
            .state
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|c| *c == "start")
            .count(),
        2,
        "its own start, and the one start of the wake: nothing tried again"
    );
}

/// The VM asleep too: its wake and the container's are two events with one cause, the container's stages run
/// from the request through the VM's boot to its process, and the wake is kept for a client that connects
/// later, across a daemon's restart: as the container's, and as the engine's with the container named.
#[test]
fn a_cold_wake_is_kept_for_the_vm_and_for_the_container_across_daemons() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = open(&fs, &world, config());
    engine
        .pull(crate::testkit::IMAGE, None, &mut |_| {})
        .unwrap();
    let id = sleeper(&engine, &world, "db", "");
    engine.stop_engine().unwrap();
    assert_eq!(phase(&engine, &id), ContainerPhase::Asleep);
    let (_, live) = engine.subscribe(None);
    engine.rouse(&id, Trigger::Start).unwrap();
    let short = &id[..12];
    assert_eq!(
        wakes(&live),
        [
            (None, format!("start of {short}")),
            (Some(id.clone()), "start".to_owned())
        ]
    );
    let of_vm = engine.last_wake().expect("the engine's last wake");
    let of_container = engine
        .inspect(&id)
        .unwrap()
        .last_wake
        .expect("its last wake");
    assert_eq!(of_vm.cause, format!("start of {short}"));
    assert!(of_vm.at_ms > 0);
    let names: Vec<&str> = of_container
        .stages
        .iter()
        .map(|(n, _)| n.as_str())
        .collect();
    assert_eq!(
        names[..2],
        [crate::engine::ENGINE, "helper started, sockets bound"]
    );
    assert!(names.contains(&crate::engine::CONTAINER));
    assert_eq!(names.last(), Some(&"process started"));
    // One wait, said once: the engine's last wake is the container's, with the container named in its cause.
    let named = crate::state::WakeRecord {
        cause: format!("start of {short}"),
        ..of_container.clone()
    };
    assert_eq!(of_vm, named);

    // A daemon that comes later reads the same two.
    drop(engine);
    let later = open(&fs, &world, config());
    assert_eq!(later.last_wake(), Some(of_vm));
    assert_eq!(later.inspect(&id).unwrap().last_wake, Some(of_container));
}

/// While its container sleeps a follower waits on the log, not on a clock: the VM is asleep and nothing of the
/// engine's may tick for it. What it waits for wakes it: here, the sleeper being stopped.
#[test]
fn a_follower_of_a_sleeper_looks_at_nothing_until_it_is_told() {
    let (_, world, engine) = up();
    let id = sleeper(&engine, &world, "quiet", "");
    let log = engine.log(&id).unwrap();
    let seen = log.nudges();
    let began = std::time::Instant::now();
    let waiter = {
        let log = Arc::clone(&log);
        std::thread::spawn(move || log.wait_begun(seen, Duration::from_secs(20)))
    };
    std::thread::sleep(Duration::from_millis(400));
    assert!(!waiter.is_finished(), "nothing happened: it still waits");
    engine.stop(&id, Some(1)).unwrap();
    waiter.join().unwrap();
    assert!(
        began.elapsed() < Duration::from_secs(10),
        "the stop told it"
    );
    assert_eq!(log.nudges(), seen + 1);
}

/// Bytes a follower was sent, shared with the test.
#[derive(Clone, Default)]
struct Sent(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Sent {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A sleeper is running to its clients, and `docker logs -f` of a running container does not end. It used to
/// end the moment the sleep stopped the process, and after the wake nobody was following.
#[test]
fn a_follower_of_the_log_stays_through_a_sleep_and_reads_what_the_wake_writes() {
    let (_, world, engine) = up();
    let id = sleeper(&engine, &world, "pg", "");
    let gone = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sent = Sent::default();
    let follower = {
        let (engine, id, gone, mut out) = (
            Arc::clone(&engine),
            id.clone(),
            Arc::clone(&gone),
            sent.clone(),
        );
        std::thread::spawn(move || {
            let options = crate::streams::LogOptions {
                follow: true,
                framed: false,
                ..crate::streams::LogOptions::default()
            };
            let left = || gone.load(std::sync::atomic::Ordering::Relaxed);
            crate::streams::send_logs(&engine, &id, &options, &mut out, &left)
        })
    };
    std::thread::sleep(std::time::Duration::from_millis(700));
    assert!(!follower.is_finished(), "asleep is not ended");
    assert_eq!(engine.log_goes_on(&id), Following::Asleep);

    engine.rouse(&id, Trigger::Exec { tty: false }).unwrap();
    world.output(&id, 1, b"after the wake\n");
    eventually("the follower reads what the new process writes", || {
        String::from_utf8_lossy(&sent.0.lock().unwrap()).contains("after the wake")
    });
    // Up, whatever the log says of its process: a follower that looks while a wake is still on its way to
    // carrying output (the record says running first) stays.
    assert_eq!(engine.log_goes_on(&id), Following::Between);

    // And a container that is stopped ends its follower.
    engine.stop(&id, Some(1)).unwrap();
    eventually("the follower of a stopped container is done", || {
        follower.is_finished()
    });
    assert_eq!(engine.log_goes_on(&id), Following::Ended);
    gone.store(true, std::sync::atomic::Ordering::Relaxed);
    follower.join().unwrap().unwrap();
}
