//! When a container is ready, and what a connection does meanwhile, against the fake guest: a program that listens a
//! while after its start, one that never does, each kind of probe passing, failing and never passing, a sleeping VM,
//! and that nothing is probed once a run is ready, late, asleep or over (counted, not timed).

use std::io::Read;
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use doze_containers_client::Client;
use doze_containers_proto::ErrorCode;
use doze_containers_proto::control::{Answer, ContainerPhase, Op, ReadyState, ReadyView, Sleep};
use doze_containers_proto::labels::{READY, READY_WITHIN};
use doze_fs::sim::SimFs;
use doze_runspec::{ContainerRequest, parse_port_spec};

use super::net::{calls, up};
use super::ports::{PORTS, ask, free_port};
use crate::engine::{CreateSpec, Engine};
use crate::testkit::{IMAGE, World, config, engine as open, eventually, joined, wakes};

const MS: fn(u64) -> Duration = Duration::from_millis;

/// A container that publishes port 5432 at `port` of this machine (0: publishes nothing), with these labels.
pub(super) fn spec(name: &str, port: u16, sleep: Sleep, labels: &[(&str, &str)]) -> CreateSpec {
    let ports = match port {
        0 => Vec::new(),
        port => parse_port_spec(&format!("127.0.0.1:{port}:5432")).unwrap(),
    };
    CreateSpec {
        name: Some(name.into()),
        image: IMAGE.into(),
        request: ContainerRequest {
            ports,
            labels: labels
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            ..ContainerRequest::default()
        },
        sleep,
        ..CreateSpec::default()
    }
}

pub(super) fn started(engine: &Arc<Engine<SimFs>>, spec: CreateSpec) -> String {
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    id
}

pub(super) fn ready(engine: &Engine<SimFs>, id: &str) -> Option<ReadyView> {
    engine.view(&engine.inspect(id).unwrap()).ready
}

pub(super) fn is(engine: &Engine<SimFs>, id: &str, state: ReadyState) -> bool {
    ready(engine, id).is_some_and(|r| r.state == state)
}

/// The engine's log lines in the container's own log.
pub(super) fn log_text(engine: &Engine<SimFs>, id: &str) -> String {
    let log = engine.logs.of(id).unwrap();
    let (mut at, mut buffer) = (log.start(), Vec::new());
    log.read(&mut at, &mut buffer, 1 << 20).unwrap();
    crate::logs::records(&buffer)
        .map(|r| String::from_utf8_lossy(r.data).into_owned())
        .collect()
}

/// Lets the program of `world`'s containers listen on 5432 `after` their start.
pub(super) fn listens(world: &World, after: Duration) {
    let mut state = world.state.lock().unwrap();
    state.listening = Some(vec![5432]);
    state.loopback = Some(Vec::new());
    state.listens_after = Some(after);
}

/// Asserts that nothing is probed for a while: far longer than the longest pause between two probes of a look.
fn nothing_is_probed(engine: &Arc<Engine<SimFs>>, when: &str) {
    let probes = wakes::of(engine, "ready");
    std::thread::sleep(MS(600));
    assert_eq!(wakes::of(engine, "ready"), probes, "probed {when}");
}

#[test]
fn clients_of_a_starting_container_are_all_held_until_its_program_listens() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    listens(&world, MS(900));
    let port = free_port();
    let id = started(&engine, spec("pg", port, Sleep::Never, &[]));
    let began = Instant::now();
    let clients: Vec<_> = (0..8)
        .map(|_| std::thread::spawn(move || (ask(port), Instant::now())))
        .collect();
    let view = ready(&engine, &id).unwrap();
    assert_eq!(
        (view.state, view.probe.as_str()),
        (ReadyState::Starting, "port 5432")
    );
    assert_eq!(view.within_ms, 120_000, "the default bound");
    for client in clients {
        let (answer, at) = joined(client, "a held client");
        assert_eq!(answer.unwrap(), b"pong", "carried, not refused");
        assert!(at - began > MS(500), "it waited for the program");
    }
    eventually("it is ready", || is(&engine, &id, ReadyState::Ready));
    assert!(ready(&engine, &id).unwrap().took_ms.unwrap() >= 850);
    nothing_is_probed(&engine, "once ready");
    // The port is known to be open: a connection asks the agent to wait for nothing.
    assert_eq!(engine.hold_for(&id, 5432, &|| false), 0);
    assert_eq!(ask(port).unwrap(), b"pong");
}

#[test]
fn past_its_bound_clients_are_closed_cleanly_and_the_view_and_the_log_say_why() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    listens(&world, MS(2_000));
    let port = free_port();
    let id = started(
        &engine,
        spec("slow", port, Sleep::Never, &[(READY_WITHIN, "500ms")]),
    );
    // One that speaks first and one that says nothing: both read an end, neither a reset.
    let speaks = std::thread::spawn(move || ask(port));
    let silent = std::thread::spawn(move || {
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut answer = Vec::new();
        client.read_to_end(&mut answer).map(|_| answer)
    });
    assert_eq!(
        joined(speaks, "a client that speaks").unwrap(),
        b"",
        "an end, not a reset"
    );
    assert_eq!(joined(silent, "a silent client").unwrap(), b"");
    eventually("its bound goes by", || {
        is(&engine, &id, ReadyState::NotReady)
    });
    let why = "not ready within 500 ms: port 5432 does not listen";
    assert_eq!(ready(&engine, &id).unwrap().why.as_deref(), Some(why));
    assert_eq!(log_text(&engine, &id), format!("doze: {why}\n"));
    nothing_is_probed(&engine, "once late");
    // It listens after all: the next connection finds it, and it is ready from then on.
    eventually("a later connection finds it", || {
        let _ = ask(port);
        is(&engine, &id, ReadyState::Ready)
    });
    assert_eq!(ready(&engine, &id).unwrap().why, None);
    assert_eq!(ask(port).unwrap(), b"pong");
}

/// Postgres listens a moment before it takes a query: the probe that knows is named, and a connection waits for it
/// though the port is open.
#[test]
fn a_connection_waits_for_the_probe_the_container_names_though_its_port_listens() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    listens(&world, Duration::ZERO);
    world.state.lock().unwrap().exec_ends = [(2, "rejecting connections")].into();
    let port = free_port();
    let id = started(
        &engine,
        spec("pg", port, Sleep::Never, &[(READY, "exec:pg_isready")]),
    );
    let client = std::thread::spawn(move || ask(port));
    std::thread::sleep(MS(400));
    assert!(!client.is_finished(), "held, with its port open");
    assert_eq!(calls(&world, "dial"), 0);
    world.state.lock().unwrap().exec_ends = [(0, "")].into();
    assert_eq!(joined(client, "the held client").unwrap(), b"pong");
    assert!(is(&engine, &id, ReadyState::Ready));
}

#[test]
fn a_port_on_the_containers_loopback_alone_is_said_to_be_so() {
    let (_, world, engine) = up();
    {
        let mut state = world.state.lock().unwrap();
        (state.listening, state.loopback) = (Some(Vec::new()), Some(vec![5432]));
    }
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let id = started(
        &engine,
        spec("lo", free_port(), Sleep::Never, &[(READY_WITHIN, "100")]),
    );
    eventually("its bound goes by", || {
        is(&engine, &id, ReadyState::NotReady)
    });
    let why = ready(&engine, &id).unwrap().why.unwrap();
    assert!(why.contains("loopback only"), "{why}");
}

/// `docker run -P` of an image that exposes a port it never opens: ready by the one that listens, whose connections are
/// carried at once, while the other's are held on their own. `port`, asked for, still wants both.
#[test]
fn one_dead_port_of_two_keeps_neither_the_container_nor_the_other_port_waiting() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    listens(&world, Duration::ZERO);
    let two = |name: &str, labels: &[(&str, &str)]| {
        let (live, dead) = (free_port(), free_port());
        let mut spec = spec(name, live, Sleep::Never, labels);
        let more = parse_port_spec(&format!("127.0.0.1:{dead}:9999")).unwrap();
        spec.request.ports.extend(more);
        (started(&engine, spec), live)
    };
    let (id, live) = two("any", &[]);
    eventually("it is ready", || is(&engine, &id, ReadyState::Ready));
    assert_eq!(ready(&engine, &id).unwrap().probe, "port 5432 or 9999");
    assert_eq!(ask(live).unwrap(), b"pong");
    assert_eq!(engine.hold_for(&id, 5432, &|| false), 0, "carried at once");
    assert!(
        engine.hold_for(&id, 9999, &|| false) > 100_000,
        "held on its own"
    );

    let (id, live) = two("each", &[(READY, "port"), (READY_WITHIN, "300ms")]);
    assert_eq!(ready(&engine, &id).unwrap().probe, "ports 5432 and 9999");
    assert_eq!(ask(live).unwrap(), b"pong", "its own port listens");
    eventually("its bound goes by", || {
        is(&engine, &id, ReadyState::NotReady)
    });
    let why = ready(&engine, &id).unwrap().why.unwrap();
    assert!(why.ends_with("port 9999 does not listen"), "{why}");
}

#[test]
fn a_connection_to_a_sleeper_in_a_sleeping_vm_waits_for_the_program_too() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    listens(&world, MS(500));
    let port = free_port();
    let id = started(&engine, spec("pg", port, Sleep::After(3600), &[]));
    eventually("it is ready", || is(&engine, &id, ReadyState::Ready));
    engine.sleep_now(&id).unwrap();
    engine.stop_engine().unwrap();
    assert!(!world.state.lock().unwrap().vm_up);
    assert_eq!(ready(&engine, &id), None, "asleep, nothing is ready");
    nothing_is_probed(&engine, "while asleep");
    let began = Instant::now();
    assert_eq!(ask(port).unwrap(), b"pong");
    assert!(began.elapsed() > MS(400), "the wake's start was waited for");
    assert!(engine.inspect(&id).unwrap().wakes >= 1);
    eventually("ready again", || is(&engine, &id, ReadyState::Ready));
}

#[test]
fn a_container_does_not_go_to_sleep_while_it_starts_and_its_idle_time_begins_when_it_is_ready() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    listens(&world, MS(700));
    let id = started(&engine, spec("initdb", free_port(), Sleep::After(0), &[]));
    while is(&engine, &id, ReadyState::Starting) {
        assert!(
            !engine.inspect(&id).unwrap().asleep,
            "asleep while it starts"
        );
        std::thread::sleep(MS(5));
    }
    eventually("then its rule applies", || {
        engine.inspect(&id).unwrap().asleep
    });
}

#[test]
fn an_exec_probe_that_passes_at_once_fails_first_or_never_passes() {
    let (_, world, engine) = up();
    let set = |ends: &[(i32, &'static str)]| {
        world.state.lock().unwrap().exec_ends = ends.iter().copied().collect();
    };
    let pg: (&str, &str) = (READY, "exec:[\"pg_isready\",\"-U\",\"app\"]");
    set(&[(0, "")]);
    let at_once = started(&engine, spec("one", 0, Sleep::Never, &[pg]));
    eventually("it passes", || is(&engine, &at_once, ReadyState::Ready));
    assert_eq!(
        ready(&engine, &at_once).unwrap().probe,
        "exec pg_isready -U app"
    );
    assert_eq!(wakes::of(&engine, "ready"), 1, "one probe");

    set(&[(2, "no response"), (1, "rejecting connections"), (0, "")]);
    let later = started(&engine, spec("two", 0, Sleep::Never, &[pg]));
    eventually("it passes in the end", || {
        is(&engine, &later, ReadyState::Ready)
    });
    assert_eq!(wakes::of(&engine, "ready"), 4, "two misses and the pass");

    set(&[(2, "/run/postgresql:5432 - no response\n")]);
    let never = started(
        &engine,
        spec("three", 0, Sleep::Never, &[pg, (READY_WITHIN, "400ms")]),
    );
    eventually("its bound goes by", || {
        is(&engine, &never, ReadyState::NotReady)
    });
    assert_eq!(
        ready(&engine, &never).unwrap().why.unwrap(),
        "not ready within 400 ms: `pg_isready -U app` exited 2 (/run/postgresql:5432 - no response)"
    );
    nothing_is_probed(&engine, "after any of the three outcomes");
    let left = engine.lock().execs.len();
    assert_eq!(left, 0, "no exec of a probe is kept");
}

/// A stack's container whose health check hangs, each time it is run.
fn hanging(engine: &Arc<Engine<SimFs>>, sleep: Sleep) -> String {
    let labels = [(READY, "health"), (READY_WITHIN, "1500ms")];
    let mut spec = spec("hangs", 0, sleep, &labels);
    let check = doze_runspec::HealthOverride {
        test: vec!["CMD".into(), "check".into()],
        timeout: 50_000_000,
        ..doze_runspec::HealthOverride::default()
    };
    spec.request.healthcheck = Some(check);
    started(engine, spec)
}

/// A probe's command that never ends is killed when its time is up and tried again: one runs at any moment, and
/// none is left when the bound has gone by.
#[test]
fn a_probe_that_hangs_is_killed_and_none_runs_beside_another() {
    let (_, world, engine) = up();
    let id = hanging(&engine, Sleep::Never);
    eventually("it is tried again", || {
        assert!(world.execs_running() <= 1);
        calls(&world, "exec") >= 3
    });
    eventually("its bound goes by", || {
        is(&engine, &id, ReadyState::NotReady)
    });
    let why = ready(&engine, &id).unwrap().why.unwrap();
    assert!(why.ends_with("`check` did not end in time"), "{why}");
    eventually("none is left", || {
        world.execs_running() == 0 && engine.lock().execs.is_empty()
    });
}

/// One that cannot even be killed is left alone: no second one is run, and it stands in the way of neither the
/// container's sleep nor the VM's.
#[test]
fn a_probe_that_cannot_be_killed_is_the_only_one_and_keeps_nothing_awake() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut config = config();
    config.setting_up_ms = 2_000;
    let engine = open(&fs, &world, config);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    world.state.lock().unwrap().exec_deaf = true;
    let id = hanging(&engine, Sleep::After(1));
    eventually("its bound goes by", || {
        is(&engine, &id, ReadyState::NotReady)
    });
    assert_eq!((calls(&world, "exec"), world.execs_running()), (1, 1));
    eventually("it sleeps, with the probe still there", || {
        engine.inspect(&id).unwrap().asleep
    });
    eventually("nothing holds the VM", || engine.lock().vm.holds() == 0);
}

/// A database's first start that outlasts its bound: it is late, nothing stops it and its sleep rule leaves it alone, it
/// is ready at a later look nobody asked for, and its idle time begins then. One that never gets there sleeps by its
/// rule once it has had its time.
#[test]
fn a_late_container_goes_on_setting_itself_up_and_sleeps_only_after_that() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut config = config();
    (config.setting_up_ms, config.late_look_ms) = (5_000, 200);
    let engine = open(&fs, &world, config);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let labels = [(READY_WITHIN, "300ms")];
    listens(&world, MS(3_000));
    let id = started(
        &engine,
        spec("seeds", free_port(), Sleep::After(1), &labels),
    );
    eventually("its bound goes by", || {
        is(&engine, &id, ReadyState::NotReady)
    });
    std::thread::sleep(MS(1_800));
    assert!(!engine.inspect(&id).unwrap().asleep, "longer than its rule");
    eventually("ready by itself", || is(&engine, &id, ReadyState::Ready));
    assert_eq!(world.running(), std::slice::from_ref(&id), "never stopped");
    eventually("idle now, it sleeps", || {
        engine.inspect(&id).unwrap().asleep
    });

    listens(&world, Duration::from_secs(60));
    let id = started(
        &engine,
        spec("never", free_port(), Sleep::After(1), &labels),
    );
    std::thread::sleep(MS(4_000));
    assert!(!engine.inspect(&id).unwrap().asleep, "it may be busy yet");
    let probes = || wakes::of(&engine, "ready");
    eventually("it has had its time", || {
        engine.inspect(&id).unwrap().asleep
    });
    let made = probes();
    std::thread::sleep(MS(600));
    assert_eq!(probes(), made, "and is looked at no more");
}

/// What a probe's command writes is the program's own: its colours, bells and cursor moves reach no log and no list.
#[test]
fn a_probes_last_line_is_said_without_its_control_characters() {
    let (_, world, engine) = up();
    world.state.lock().unwrap().exec_ends = [(1, "\x1b[31mno\x07 answer\x1b[2J\r\n")].into();
    let labels = [
        (READY, "exec:[\"check\",\"a\\tb\\u001b[1m\"]"),
        (READY_WITHIN, "200ms"),
    ];
    let id = started(&engine, spec("red", 0, Sleep::Never, &labels));
    eventually("its bound goes by", || {
        is(&engine, &id, ReadyState::NotReady)
    });
    let view = ready(&engine, &id).unwrap();
    let why = "not ready within 200 ms: `check a b[1m` exited 1 ([31mno answer[2J)";
    assert_eq!(view.why.as_deref(), Some(why));
    assert_eq!(view.probe, "exec check a b[1m");
    assert_eq!(log_text(&engine, &id), format!("doze: {why}\n"));
}

#[test]
fn an_exec_probe_never_wakes_a_container_that_was_put_to_sleep() {
    let (_, world, engine) = up();
    world.state.lock().unwrap().exec_ends = [(1, "")].into();
    let id = started(
        &engine,
        spec("one", 0, Sleep::After(3600), &[(READY, "exec:false")]),
    );
    engine.sleep_now(&id).unwrap();
    let execs = calls(&world, "exec");
    nothing_is_probed(&engine, "once put to sleep");
    assert_eq!(calls(&world, "exec"), execs);
    assert!(engine.inspect(&id).unwrap().asleep, "still asleep");
}

#[test]
fn an_http_probe_wants_2xx_or_3xx() {
    let (_, world, engine) = up();
    let answers = |a| world.state.lock().unwrap().http_answer = a;
    let label = (READY, "http:8080/healthz");
    answers("HTTP/1.1 503 Service Unavailable\r\n\r\n");
    let id = started(
        &engine,
        spec("web", 0, Sleep::Never, &[label, (READY_WITHIN, "5s")]),
    );
    eventually("it was asked", || wakes::of(&engine, "ready") >= 2);
    assert!(is(&engine, &id, ReadyState::Starting));
    answers("HTTP/1.1 204 No Content\r\n\r\n");
    eventually("it passes", || is(&engine, &id, ReadyState::Ready));
    assert_eq!(ready(&engine, &id).unwrap().probe, "http :8080/healthz");
    answers("HTTP/1.1 500 Oops\r\n\r\n");
    let bad = started(
        &engine,
        spec("bad", 0, Sleep::Never, &[label, (READY_WITHIN, "300ms")]),
    );
    eventually("its bound goes by", || {
        is(&engine, &bad, ReadyState::NotReady)
    });
    let why = ready(&engine, &bad).unwrap().why.unwrap();
    assert!(
        why.ends_with("GET /healthz on port 8080 answered 500"),
        "{why}"
    );
}

#[test]
fn a_log_probe_reads_this_run_and_not_the_one_before() {
    let (_, world, engine) = up();
    let label = (READY, "log:ready to accept");
    let id = started(
        &engine,
        spec("pg", 0, Sleep::Never, &[label, (READY_WITHIN, "20s")]),
    );
    eventually("its stream is carried", || {
        !world.state.lock().unwrap().streams.is_empty()
    });
    world.output(&id, 1, b"starting\n");
    assert!(is(&engine, &id, ReadyState::Starting));
    world.output(
        &id,
        1,
        b"LOG: database system is ready to accept connections\n",
    );
    eventually("the line is seen", || is(&engine, &id, ReadyState::Ready));
    engine.stop(&id, Some(1)).unwrap();
    assert_eq!(ready(&engine, &id), None);
    let probes = wakes::of(&engine, "ready");
    engine.start(&id).unwrap();
    eventually("the second run is probed", || {
        wakes::of(&engine, "ready") > probes + 3
    });
    assert!(
        is(&engine, &id, ReadyState::Starting),
        "the first run's line is not this one's"
    );
    eventually("its stream is carried", || {
        !world.state.lock().unwrap().streams.is_empty()
    });
    world.output(&id, 2, b"ready to accept\n");
    eventually("and its own is", || is(&engine, &id, ReadyState::Ready));
}

/// Past its bound the log says why, and quotes the wanted text: that line is the engine's, and no later look takes it for
/// the program's. The program's own, which had begun a line of its own when the engine wrote, still counts.
#[test]
fn a_late_log_probe_is_not_passed_by_the_engines_own_line() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    listens(&world, Duration::ZERO);
    let port = free_port();
    let labels = [(READY, "log:ready to accept"), (READY_WITHIN, "300ms")];
    let id = started(&engine, spec("pg", port, Sleep::Never, &labels));
    eventually("its stream is carried", || {
        !world.state.lock().unwrap().streams.is_empty()
    });
    world.output(&id, 2, b"database system is ");
    eventually("its bound goes by", || {
        is(&engine, &id, ReadyState::NotReady)
    });
    let why = "not ready within 300 ms: the log does not have \"ready to accept\"";
    assert_eq!(log_text(&engine, &id), format!("doze: {why}\n"));
    for _ in 0..3 {
        let probes = wakes::of(&engine, "ready");
        assert_eq!(ask(port).unwrap(), b"pong", "its port listens: carried");
        eventually("a connection asks for a look", || {
            wakes::of(&engine, "ready") > probes
        });
    }
    std::thread::sleep(MS(100));
    assert!(is(&engine, &id, ReadyState::NotReady));
    world.output(&id, 2, b"ready to accept connections\n");
    eventually("a later look finds the program's line", || {
        let _ = ask(port);
        is(&engine, &id, ReadyState::Ready)
    });
}

#[test]
fn a_health_check_is_the_probe_only_when_it_is_asked_for() {
    let (_, world, engine) = up();
    // The image's check is broken: it never passes.
    world.state.lock().unwrap().exec_ends = [(1, "curl: not found")].into();
    let check = doze_runspec::HealthOverride {
        test: vec!["CMD".into(), "healthy".into()],
        ..doze_runspec::HealthOverride::default()
    };
    let with_check = |name: &str, labels: &[(&str, &str)]| {
        let mut spec = spec(name, 0, Sleep::Never, labels);
        spec.request.healthcheck = Some(check.clone());
        started(&engine, spec)
    };
    let stack = [("dev.doze.stack", "shop")];
    for (name, labels, probe) in [
        ("mine", &[][..], "running"),
        ("stacks", &stack[..], "running"),
        ("chosen", &[stack[0], (READY, "port")][..], "running"),
    ] {
        let id = with_check(name, labels);
        eventually("it is ready", || is(&engine, &id, ReadyState::Ready));
        assert_eq!(ready(&engine, &id).unwrap().probe, probe, "{name}");
    }
    for (name, labels) in [
        ("asked", &[(READY, "health")][..]),
        ("asked-of-a-stacks", &[stack[0], (READY, "health")][..]),
    ] {
        let id = with_check(name, labels);
        eventually("it is probed", || calls(&world, "exec") > 0);
        let view = ready(&engine, &id).unwrap();
        assert_eq!(
            (view.state, view.probe.as_str()),
            (ReadyState::Starting, "health check"),
            "{name}"
        );
    }
}

#[test]
fn a_label_that_cannot_be_probed_is_refused_at_create() {
    let (_, _, engine) = up();
    for (label, value, says) in [
        (READY, "sometimes", "want port, health, exec:COMMAND"),
        (READY, "health", "needs a health check"),
        (READY, "http:/healthz", "names no port"),
        (READY_WITHIN, "soon", "want milliseconds"),
    ] {
        let refused = engine
            .create(spec("x", 0, Sleep::Never, &[(label, value)]))
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::Invalid);
        assert!(refused.message.contains(says), "{}", refused.message);
    }
}

#[test]
fn a_connection_that_waits_for_a_container_that_ends_is_closed_soon_after() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    listens(&world, Duration::from_secs(25));
    let port = free_port();
    let id = started(&engine, spec("crash", port, Sleep::Never, &[]));
    let client = std::thread::spawn(move || (ask(port), Instant::now()));
    eventually("it waits", || !engine.holds.waiting(&id).is_empty());
    let ended = Instant::now();
    world.exit(&id, 1);
    let (answer, at) = joined(client, "the client is let go");
    assert_eq!(answer.unwrap(), b"");
    assert!(at - ended < Duration::from_secs(9), "not at the bound");
    assert_eq!(ready(&engine, &id), None);
}

#[test]
fn a_daemon_that_takes_a_container_over_probes_it_again() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (fs, world, engine) = up();
    listens(&world, Duration::ZERO);
    let id = started(&engine, spec("pg", free_port(), Sleep::Never, &[]));
    eventually("it is ready", || is(&engine, &id, ReadyState::Ready));
    engine.hand_over();
    drop(engine);
    let engine = open(&fs, &world, config());
    engine.resume();
    eventually("ready to the new daemon", || {
        is(&engine, &id, ReadyState::Ready)
    });
    assert_eq!(
        ready(&engine, &id).unwrap().took_ms,
        None,
        "it did not see the start"
    );
}

/// `container.ready` over the engine's socket.
#[test]
fn a_client_waits_for_the_outcome_and_is_told_when_there_will_be_none() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    listens(&world, MS(400));
    let socket = super::late::listening(&engine, "ready");
    let wait = |id: &str| {
        let (socket, container) = (socket.clone(), id.to_owned());
        std::thread::spawn(move || {
            let mut client = Client::connect(&socket).unwrap();
            match client.call(Op::ContainerReady {
                container,
                by: None,
            })? {
                Answer::Container(view) => Ok(*view),
                other => panic!("container.ready answered {other:?}"),
            }
        })
    };
    let id = started(&engine, spec("pg", free_port(), Sleep::Never, &[]));
    let view = joined(wait(&id), "the wait").unwrap();
    assert_eq!(view.ready.unwrap().state, ReadyState::Ready);
    // Settled already: at once.
    assert_eq!(
        joined(wait("pg"), "a second wait").unwrap().phase,
        ContainerPhase::Running
    );

    engine.stop(&id, Some(1)).unwrap();
    let refused = |done: Result<_, doze_containers_proto::Fault>| {
        let said: Result<doze_containers_proto::control::ContainerView, _> = done;
        said.unwrap_err().message
    };
    let not_running = refused(joined(wait(&id), "a stopped one"));
    assert!(not_running.contains("is not running"), "{not_running}");

    listens(&world, Duration::from_secs(25));
    engine.start(&id).unwrap();
    let begun = Arc::new(AtomicBool::new(false));
    let (theirs, flag, container) = (Arc::clone(&engine), Arc::clone(&begun), id.clone());
    let waiting = std::thread::spawn(move || {
        // Asked under the engine's lock, which is let go only to wait.
        let over = || {
            flag.store(true, Ordering::Relaxed);
            false
        };
        theirs.wait_ready(&container, &over).map(|_| ())
    });
    eventually("the wait has begun", || begun.load(Ordering::Relaxed));
    world.exit(&id, 1);
    let ended = joined(waiting, "one that ends while it starts").unwrap_err();
    assert_eq!(
        ended.message,
        format!("Container {id} ended while it was starting")
    );
}

/// The run ends between the outcome and the view made of it (held up here at the names' lock): the client still reads
/// the outcome it waited for, never a container that says nothing of its readiness.
#[test]
fn a_run_that_ends_as_it_settles_is_answered_with_the_outcome() {
    let (_, world, engine) = up();
    let id = started(
        &engine,
        spec("pg", 0, Sleep::Never, &[(READY, "exec:true")]),
    );
    let socket = super::late::listening(&engine, "settles");
    let container = id.clone();
    let waiting = std::thread::spawn(move || {
        let mut client = Client::connect(&socket).unwrap();
        client.call(Op::ContainerReady {
            container,
            by: None,
        })
    });
    eventually("it is probed", || calls(&world, "exec") > 0);
    std::thread::sleep(MS(100));
    let names = engine.names_lock();
    world.end_execs(0);
    eventually("it is ready", || {
        engine.lock().runtime[&id].ready.is_ready()
    });
    std::thread::sleep(MS(100));
    world.exit(&id, 1);
    // Not asked for: an exit may hold the engine's lock while it waits for the names'.
    std::thread::sleep(MS(200));
    drop(names);
    let Ok(Answer::Container(view)) = joined(waiting, "the wait") else {
        panic!("no container was answered");
    };
    assert_eq!(view.ready.map(|r| r.state), Some(ReadyState::Ready));
}

/// The agent's answer about a run comes after that run ended and the next began: it says nothing of the new one.
#[test]
fn what_one_run_listened_on_is_not_taken_for_the_next_ones() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    listens(&world, Duration::from_secs(25));
    let id = started(&engine, spec("pg", free_port(), Sleep::Never, &[]));
    let first = engine.lock().runtime[&id].generation;
    engine.stop(&id, Some(1)).unwrap();
    engine.start(&id).unwrap();
    let open = crate::engine::listening::Heard::open(vec![5432]);
    engine.hear(&id, first, open.clone());
    assert!(is(&engine, &id, ReadyState::Starting));
    assert!(
        engine.hold_for(&id, 5432, &|| false) > 0,
        "its connections wait"
    );
    engine.hear(&id, first + 1, open);
    assert!(is(&engine, &id, ReadyState::Ready));
}

/// Each port is the kernel's or the relay's on its own: a published port nobody ever opens keeps neither the live one
/// nor the UDP one from the kernel, with the default probe, with `port` past its bound, and with a command that never
/// passes past its own.
#[test]
fn a_dead_port_keeps_no_other_port_from_a_linux_hosts_kernel() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let dir = std::path::Path::new;
    let config = crate::config::Config::hosted(dir("/data"), dir("/run"), dir("/assets"));
    let engine = open(&fs, &world, config);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    listens(&world, Duration::ZERO);
    world.state.lock().unwrap().exec_ends = [(1, "no")].into();
    let given = || {
        let state = world.state.lock().unwrap();
        let sent = serde_json::to_string(&state.firewall).unwrap();
        ["5432", "9999", "5353"].map(|port| sent.contains(port))
    };
    for (name, probe, live_at_once) in [
        ("default", None, true),
        ("each", Some("port"), true),
        ("named", Some("exec:false"), false),
    ] {
        let labels: Vec<_> = probe
            .iter()
            .flat_map(|p| [(READY, *p), (READY_WITHIN, "700ms")])
            .collect();
        let mut spec = spec(name, free_port(), Sleep::Default, &labels);
        for more in [":9999", ":5353/udp"] {
            let more = format!("127.0.0.1:{}{more}", free_port());
            spec.request.ports.extend(parse_port_spec(&more).unwrap());
        }
        let id = started(&engine, spec);
        if live_at_once {
            eventually("the live port is the kernel's", || given()[0]);
        } else {
            std::thread::sleep(MS(200));
            assert_eq!(given(), [false; 3], "{name}: its probe is waited for");
        }
        if probe.is_some() {
            assert!(!given()[2], "{name}: its UDP port may not be bound yet");
        }
        let settled = || given() == [true, false, true];
        eventually("all but the dead one are the kernel's", settled);
        assert_eq!(is(&engine, &id, ReadyState::Ready), probe.is_none());
        engine.stop(&id, Some(1)).unwrap();
        assert_eq!(given(), [false; 3], "{name}: stopped");
    }
}

/// On a Linux host the kernel carries a published port only once the container is ready: before that it would have the
/// connection refused, and the engine's relay holds it.
#[test]
fn a_linux_hosts_kernel_is_given_a_port_only_once_the_container_is_ready() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let dir = std::path::Path::new;
    let config = crate::config::Config::hosted(dir("/data"), dir("/run"), dir("/assets"));
    let engine = open(&fs, &world, config);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    listens(&world, MS(500));
    let translated = || {
        let state = world.state.lock().unwrap();
        state
            .firewall
            .as_ref()
            .is_some_and(|p| serde_json::to_string(p).unwrap().contains("5432"))
    };
    let id = started(&engine, spec("pg", free_port(), Sleep::Default, &[]));
    assert!(is(&engine, &id, ReadyState::Starting) && !translated());
    eventually("ready, and the kernel's to carry", translated);
    assert!(is(&engine, &id, ReadyState::Ready));
    engine.stop(&id, Some(1)).unwrap();
    assert!(!translated());

    // A probe that passes says nothing of the port (`pg_isready` on its socket, a line in the log): the relay holds
    // its connections until it listens too.
    listens(&world, MS(700));
    world.state.lock().unwrap().exec_ends = [(0, "")].into();
    let probed = spec(
        "probed",
        free_port(),
        Sleep::Default,
        &[(READY, "exec:true")],
    );
    let id = started(&engine, probed);
    engine.wait_ready(&id, &|| false).unwrap();
    assert!(is(&engine, &id, ReadyState::Ready) && !translated());
    std::thread::sleep(MS(800));
    let agent = engine.lock().agent.clone().unwrap();
    engine.look_listening(&*agent, &[id], true);
    assert!(translated(), "heard to listen by a later look");
}
