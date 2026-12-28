//! The engine's `needs-you` notices: each condition it knows of is said once when it begins, said again when
//! what there is to say changes, taken back when it ends, and kept for a client that comes later. Nothing in any
//! of them tries anything again.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;

use doze_containers_proto::ErrorCode;
use doze_containers_proto::control::{EventKind, Sleep};
use doze_fs::sim::SimFs;
use doze_oci::{Error, HttpRequest, HttpResponse, Transport};
use doze_runspec::{ContainerRequest, NetworkMode, RestartPolicy, parse_port_spec};

use super::life::{made, phase, up};
use super::net::on;
use super::ports::{PORTS, free_port};
use crate::control::event_of;
use crate::engine::needs::{KEEPS_EXITING, PORT_TAKEN, PULL_FAILED, WAKE_FAILED};
use crate::engine::{CreateSpec, Engine};
use crate::state::{Happening, Phase, What};
use crate::testkit::{FakeVmm, IMAGE, Registry, World, config, eventually};

/// What was said since the last look: (kind, subject, the sentence; `None` for a notice taken back).
fn said(live: &Receiver<Arc<Happening>>) -> Vec<(String, String, Option<String>)> {
    live.try_iter()
        .filter_map(|h| match &h.what {
            What::NeedsYou {
                kind,
                subject,
                fault,
                ..
            } => Some((
                kind.clone(),
                subject.clone(),
                fault.as_ref().map(|f| f.message.clone()),
            )),
            _ => None,
        })
        .collect()
}

fn fails(engine: &Arc<Engine<SimFs>>, world: &Arc<World>, id: &str, code: i32) {
    engine.start(id).unwrap();
    world.exit(id, code);
    eventually("exited", || phase(engine, id) == Phase::Exited);
}

#[test]
fn a_container_that_keeps_exiting_is_said_at_the_third_failure_and_taken_back_when_it_ends_well() {
    let (_, world, engine) = up();
    let id = made(&engine, "blog-api-1", RestartPolicy::No);
    let (_, live) = engine.subscribe(None);
    fails(&engine, &world, &id, 1);
    fails(&engine, &world, &id, 1);
    assert_eq!(said(&live), [], "two failures say nothing");
    assert!(engine.needs().is_empty());
    fails(&engine, &world, &id, 1);
    let told = said(&live);
    assert_eq!(told.len(), 1);
    assert_eq!(
        (told[0].0.as_str(), told[0].1.as_str()),
        (KEEPS_EXITING, id.as_str())
    );
    let sentence = told[0].2.clone().unwrap();
    assert!(
        sentence.starts_with("blog-api-1 keeps exiting: exit code 1, 3 times in "),
        "{sentence}"
    );
    // A client that connects now is told the same.
    let kept = engine.needs();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        (kept[0].kind, kept[0].fault.message.as_str()),
        (KEEPS_EXITING, sentence.as_str())
    );
    assert_eq!(kept[0].details["exit_code"], "1");
    assert_eq!(kept[0].details["times"], "3");
    // A fourth failure says it again, with the new count; nothing was restarted by the engine in between.
    fails(&engine, &world, &id, 3);
    let again = said(&live);
    assert_eq!(again.len(), 1);
    assert!(
        again[0]
            .2
            .as_ref()
            .unwrap()
            .contains("exit code 3, 4 times in ")
    );
    assert_eq!(
        engine.needs()[0].since_ms,
        kept[0].since_ms,
        "one notice, since the same moment"
    );
    // It ends well: taken back.
    fails(&engine, &world, &id, 0);
    assert_eq!(said(&live), [(KEEPS_EXITING.to_owned(), id.clone(), None)]);
    assert!(engine.needs().is_empty());
    let starts = world
        .state
        .lock()
        .unwrap()
        .calls
        .iter()
        .filter(|c| *c == "start")
        .count();
    assert_eq!(starts, 5, "five starts were asked for, and five were made");
}

#[test]
fn a_stop_by_the_user_or_the_containers_removal_takes_the_notice_back() {
    let (_, world, engine) = up();
    let id = made(&engine, "flaky", RestartPolicy::No);
    for _ in 0..3 {
        fails(&engine, &world, &id, 2);
    }
    assert_eq!(engine.needs().len(), 1);
    engine.start(&id).unwrap();
    engine.stop(&id, Some(0)).unwrap();
    eventually("the notice is taken back by the stop", || {
        engine.needs().is_empty()
    });

    for _ in 0..3 {
        fails(&engine, &world, &id, 2);
    }
    assert_eq!(engine.needs().len(), 1);
    let (_, live) = engine.subscribe(None);
    engine.remove(&id, false, false).unwrap();
    assert_eq!(said(&live), [(KEEPS_EXITING.to_owned(), id, None)]);
    assert!(engine.needs().is_empty());
}

fn publishing(engine: &Arc<Engine<SimFs>>, name: &str, port: u16) -> String {
    let request = ContainerRequest {
        ports: parse_port_spec(&format!("127.0.0.1:{port}:80")).unwrap(),
        ..ContainerRequest::default()
    };
    let spec = CreateSpec {
        name: Some(name.into()),
        image: IMAGE.into(),
        request,
        ..CreateSpec::default()
    };
    engine.create(spec).unwrap().id
}

#[test]
fn a_port_another_program_holds_is_named_and_the_notice_ends_when_the_start_works() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, _world, engine) = up();
    let holder = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = holder.local_addr().unwrap().port();
    let id = publishing(&engine, "search", port);
    let (_, live) = engine.subscribe(None);
    engine.start(&id).unwrap_err();
    let kept = engine.needs();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        (kept[0].kind, kept[0].subject.as_str()),
        (PORT_TAKEN, id.as_str())
    );
    assert_eq!(kept[0].fault.code, ErrorCode::Host);
    assert_eq!(kept[0].details["port"], port.to_string());
    assert_eq!(kept[0].details["protocol"], "tcp");
    let sentence = &kept[0].fault.message;
    assert!(
        sentence.starts_with(&format!("search did not start: port {port} is taken by ")),
        "{sentence}"
    );
    // Where the system names the holder (it need not: no `lsof` or `ss`, or a process it may not see), it is
    // this test, which holds the port.
    if let Some(pid) = kept[0].details.get("holder_pid") {
        assert_eq!(*pid, std::process::id().to_string());
        assert!(sentence.contains(&format!("pid {pid} (")), "{sentence}");
    } else {
        assert!(sentence.ends_with("taken by another program"), "{sentence}");
    }
    assert_eq!(said(&live).len(), 1);
    // The same refusal again is the same notice: not said twice.
    engine.start(&id).unwrap_err();
    assert_eq!(said(&live), []);
    // The port comes free and the person starts it: over.
    drop(holder);
    engine.start(&id).unwrap();
    assert_eq!(said(&live), [(PORT_TAKEN.to_owned(), id, None)]);
    assert!(engine.needs().is_empty());
}

#[test]
fn a_port_another_container_of_this_engine_holds_names_that_container() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, _world, engine) = up();
    let port = free_port();
    let spec = format!("127.0.0.1:{port}:80");
    on(&engine, "first", NetworkMode::Bridge, &spec, Sleep::Default);
    let second = publishing(&engine, "second", port);
    engine.start(&second).unwrap_err();
    let kept = engine.needs();
    assert_eq!(kept[0].details["holder_container"], "first");
    assert_eq!(
        kept[0].fault.message,
        format!("second did not start: port {port} is taken by the container first")
    );
}

/// The fake registry, and a switch that takes it off the network.
struct Flaky(Registry, Arc<AtomicBool>);

impl Transport for Flaky {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, Error> {
        if self.1.load(Ordering::Relaxed) {
            return Err(Error::Transport("no route to registry.test".into()));
        }
        self.0.send(request)
    }
}

#[test]
fn a_failed_pull_says_the_registrys_reason_and_a_pull_that_works_takes_it_back() {
    let (fs, world, down) = (
        SimFs::new(),
        Arc::new(World::default()),
        Arc::new(AtomicBool::new(true)),
    );
    let transport = Box::new(Flaky(Registry::new("no"), Arc::clone(&down)));
    let engine = Engine::open(config(), fs, Arc::new(FakeVmm(world)), transport).unwrap();
    let (_, live) = engine.subscribe(None);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap_err();
    assert_eq!(
        said(&live),
        [(
            PULL_FAILED.to_owned(),
            IMAGE.to_owned(),
            Some(format!("Pulling {IMAGE} failed: no route to registry.test"))
        )]
    );
    down.store(false, Ordering::Relaxed);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    assert_eq!(
        said(&live),
        [(PULL_FAILED.to_owned(), IMAGE.to_owned(), None)]
    );

    // A registry that wants a login says so in those words, and one that has no such image says that.
    engine
        .pull("registry.test/private/billing:5", None, &mut |_| {})
        .unwrap_err();
    engine
        .pull("registry.test/absent:1", None, &mut |_| {})
        .unwrap_err();
    let kept = engine.needs();
    assert_eq!(kept.len(), 2);
    assert_eq!(
        kept[0].fault.message,
        "Pulling registry.test/private/billing:5 failed: registry.test wants a login, or has no such repository"
    );
    assert_eq!(
        kept[0].fault.hint.as_deref(),
        Some(
            "check the name; if it needs a login, run `docker login registry.test`, then `docker pull registry.test/private/billing:5`"
        )
    );
    assert_eq!(kept[0].details["wants_login"], "true");
    assert_eq!(kept[0].details["refusal"], "wants-login");
    assert_eq!(
        kept[1].fault.message,
        "Pulling registry.test/absent:1 failed: registry.test has no image \"absent:1\""
    );
    assert!(!kept[1].details.contains_key("wants_login"));
    // A reference that is not one is the caller's slip, told to the caller alone.
    engine
        .pull("NOT A REFERENCE", None, &mut |_| {})
        .unwrap_err();
    assert_eq!(engine.needs().len(), 2);
}

/// Docker Hub answers a name it does not have as one that wants a login. An official image wants none of anybody, so
/// the person is told of the name, and no client offers a login for it.
#[test]
fn a_mistyped_name_is_told_as_one_and_not_as_a_login_that_is_missing() {
    struct Hub;
    impl Transport for Hub {
        fn send(&self, _: &HttpRequest) -> Result<HttpResponse, Error> {
            Ok(HttpResponse {
                status: 401,
                headers: Vec::new(),
                body: Box::new(std::io::empty()),
            })
        }
    }
    let vmm = Arc::new(FakeVmm(Arc::new(World::default())));
    let engine = Engine::open(config(), SimFs::new(), vmm, Box::new(Hub)).unwrap();
    engine.pull("postgrs:18", None, &mut |_| {}).unwrap_err();
    engine.pull("team/app:1", None, &mut |_| {}).unwrap_err();
    let kept = engine.needs();
    assert_eq!(
        kept[0].fault.message,
        "Pulling postgrs:18 failed: there is no image \"postgrs\" on Docker Hub"
    );
    assert_eq!(
        kept[0].fault.hint.as_deref(),
        Some("check the spelling; did you mean postgres?")
    );
    assert!(!kept[0].details.contains_key("wants_login"));
    assert!(!kept[0].details.contains_key("refusal"));
    // Somebody's image may be a private one.
    assert_eq!(kept[1].details["wants_login"], "true");
}

#[test]
fn a_failed_wake_says_the_step_and_the_problem_once_and_a_wake_that_works_takes_it_back() {
    let (_, world, engine) = up();
    let (_, live) = engine.subscribe(None);
    let dies = |world: &Arc<World>| {
        let dying = Arc::clone(world);
        world.state.lock().unwrap().at_call = Some(("set-clock", Box::new(move || dying.crash())));
    };
    dies(&world);
    assert!(engine.agent().is_err());
    let sentence =
        "The containers engine could not wake, at agent: unexpected EOF: the guest powered off";
    assert_eq!(
        said(&live),
        [(
            WAKE_FAILED.to_owned(),
            String::new(),
            Some(sentence.to_owned())
        )]
    );
    let kept = engine.needs();
    assert_eq!(kept[0].fault.code, ErrorCode::WakeFailed);
    assert_eq!(kept[0].details["step"], "agent");
    assert_eq!(
        world.state.lock().unwrap().boots,
        1,
        "nothing booted it again by itself"
    );
    // A person tries again and it fails the same way: the same notice, not a second one.
    dies(&world);
    assert!(engine.agent().is_err());
    assert_eq!(said(&live), []);
    assert_eq!(engine.needs().len(), 1);
    // And then it works.
    engine.agent().unwrap();
    assert_eq!(said(&live), [(WAKE_FAILED.to_owned(), String::new(), None)]);
    assert!(engine.needs().is_empty());
}

/// The control protocol carries a notice with its kind, its subject, when it began and its facts, and says when
/// it has ended, with the sentence it takes back; Docker's event stream carries the same.
#[test]
fn the_wire_carries_a_notice_and_its_taking_back_and_so_do_dockers_events() {
    let (_, _world, engine) = up();
    let (_, live) = engine.subscribe(None);
    engine
        .pull("registry.test/absent:1", None, &mut |_| {})
        .unwrap_err();
    engine.pull_worked("registry.test/absent:1");
    let all: Vec<Arc<Happening>> = live.try_iter().collect();
    let notices: Vec<&Arc<Happening>> = all
        .iter()
        .filter(|h| matches!(h.what, What::NeedsYou { .. }))
        .collect();
    assert_eq!(notices.len(), 2);
    let sent = |h: &Arc<Happening>| match event_of(&engine, h).map(|e| e.kind) {
        Some(EventKind::NeedsYou(notice)) => notice,
        other => panic!("the notice on the wire: {other:?}"),
    };
    let (raised, cleared) = (sent(notices[0]), sent(notices[1]));
    assert_eq!(raised.fault.code, ErrorCode::Registry);
    assert!(
        raised
            .fault
            .message
            .starts_with("Pulling registry.test/absent:1 failed: ")
    );
    assert_eq!(
        (raised.kind.as_str(), raised.subject.as_str()),
        (PULL_FAILED, "registry.test/absent:1")
    );
    assert_eq!(raised.details["image"], "registry.test/absent:1");
    assert!(raised.since_ms > 0 && !raised.cleared);
    // Taken back: the same notice, said to be over.
    let mut over = raised.clone();
    over.cleared = true;
    assert_eq!(cleared, over);
    let states: Vec<(String, String, String)> = notices
        .iter()
        .map(|h| {
            let docker = h.docker.clone().unwrap();
            assert_eq!(
                (docker.kind.as_str(), docker.action.as_str()),
                ("daemon", "needs-you")
            );
            (
                docker.attributes["kind"].clone(),
                docker.attributes["subject"].clone(),
                docker.attributes["state"].clone(),
            )
        })
        .collect();
    let about = |state: &str| {
        (
            PULL_FAILED.to_owned(),
            "registry.test/absent:1".to_owned(),
            state.to_owned(),
        )
    };
    assert_eq!(states, [about("raised"), about("cleared")]);
}

#[test]
fn the_notices_kept_are_bounded_and_the_oldest_is_taken_back() {
    let (_, _world, engine) = up();
    let (_, live) = engine.subscribe(None);
    for n in 0..70 {
        engine
            .pull(&format!("registry.test/absent{n}:1"), None, &mut |_| {})
            .unwrap_err();
    }
    let kept = engine.needs();
    assert_eq!(kept.len(), 64);
    assert_eq!(kept[0].subject, "registry.test/absent6:1");
    let taken_back = said(&live)
        .iter()
        .filter(|(_, _, fault)| fault.is_none())
        .count();
    assert_eq!(taken_back, 6);
}
