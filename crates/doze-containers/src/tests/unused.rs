//! A sleep asked for because the container is idle (`container.sleep` with `if_unused`): refused with a code of its own
//! by the rule the engine's own sleep goes by, whoever is asked and through whichever door the use came.

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;

use doze_containers_client::Client;
use doze_containers_proto::control::{Exec, Op, Sleep};
use doze_containers_proto::{ErrorCode, StreamTicket};
use doze_fs::sim::SimFs;
use doze_runspec::ContainerRequest;

use super::doze::listening;
use super::net::up;
use crate::engine::{CreateSpec, Engine, STACK_CLIENT};
use crate::state::What;
use crate::testkit::{IMAGE, eventually};

fn asleep(engine: &Engine<SimFs>, id: &str) -> bool {
    engine.inspect(id).unwrap().asleep
}

/// `db`, which runs and can be typed into, with this sleep rule.
fn db(engine: &Arc<Engine<SimFs>>, sleep: Sleep) -> String {
    let spec = CreateSpec {
        name: Some("db".into()),
        image: IMAGE.into(),
        request: ContainerRequest {
            open_stdin: true,
            ..ContainerRequest::default()
        },
        sleep,
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    id
}

fn exec(container: &str) -> Exec {
    Exec {
        container: container.to_owned(),
        argv: vec!["psql".into()],
        env: Vec::new(),
        user: None,
        working_dir: None,
        tty: false,
    }
}

/// `container.sleep` as doze's daemon asks it: what the refusal says, with its code.
fn ask(socket: &Path, if_unused: bool) -> Result<(), (ErrorCode, String)> {
    let mut c = Client::connect_as(socket, STACK_CLIENT, "test").unwrap();
    let op = Op::ContainerSleep {
        container: "db".into(),
        if_unused,
    };
    c.call(op).map(|_| ()).map_err(|f| (f.code, f.message))
}

fn in_use(why: &str) -> Result<(), (ErrorCode, String)> {
    Err((ErrorCode::InUse, why.to_owned()))
}

#[test]
fn a_command_run_in_it_keeps_it_from_an_idle_sleep_until_it_ends() {
    let (_, _, engine) = up();
    let id = db(&engine, Sleep::Never);
    let socket = listening(&engine, "unused-exec");
    let exec = engine.exec_create(exec(&id)).unwrap();
    let _stream = engine.exec_start(&exec).unwrap();
    let ticket = engine.lock().execs[&exec].ticket.clone();

    let why = "a command run in it has not ended";
    assert_eq!(ask(&socket, true), in_use(why));
    assert_eq!(ask(&socket, true), in_use(why), "however often");
    assert!(!asleep(&engine, &id));

    let (_, live) = engine.subscribe(None);
    assert!(engine.exec_exited(&ticket, 0));
    let whose = live.try_iter().find_map(|h| match &h.what {
        What::ExecExited { container, .. } => Some(container.clone()),
        _ => None,
    });
    assert_eq!(whose, Some(Some(id.clone())), "its end says whose it was");
    assert_eq!(ask(&socket, true), Ok(()));
    assert!(asleep(&engine, &id));
}

#[test]
fn a_person_who_asks_is_obeyed_whatever_uses_it() {
    let (_, _, engine) = up();
    let id = db(&engine, Sleep::Never);
    let socket = listening(&engine, "unused-now");
    let exec = engine.exec_create(exec(&id)).unwrap();
    let _stream = engine.exec_start(&exec).unwrap();
    assert_eq!(ask(&socket, false), Ok(()));
    assert!(asleep(&engine, &id));
}

/// A health check that runs at that moment is the engine's own look, and nobody waits for its end.
#[test]
fn a_check_of_the_engines_own_does_not_count() {
    let (_, _, engine) = up();
    let id = db(&engine, Sleep::Never);
    let socket = listening(&engine, "unused-probe");
    let probe = engine.exec_of_the_awake(exec(&id), true).unwrap();
    let _stream = engine.exec_start(&probe).unwrap();
    let ticket: StreamTicket = engine.lock().execs[&probe].ticket.clone();
    let (_, live) = engine.subscribe(None);
    assert_eq!(ask(&socket, true), Ok(()));
    assert!(asleep(&engine, &id));
    let _ = engine.exec_exited(&ticket, 0);
    let said = live.try_iter().any(|h| {
        matches!(
            &h.what,
            What::ExecExited {
                container: Some(_),
                ..
            }
        )
    });
    assert!(!said, "its end is no end of a use");
}

/// `docker attach` of a container that takes input: a person is at a prompt. One that only watches the output is no
/// use, as `docker compose up` watches all it started.
#[test]
fn a_terminal_attached_to_it_counts_and_a_watcher_of_its_output_does_not() {
    let (_, _, engine) = up();
    let id = db(&engine, Sleep::Never);
    let socket = listening(&engine, "unused-attach");
    let attach = |what: &str| {
        let mut s = UnixStream::connect(&socket).unwrap();
        let head = format!(
            "POST /v1.54/containers/db/attach?stream=1&stdout=1{what} HTTP/1.1\r\nHost: docker\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n"
        );
        s.write_all(head.as_bytes()).unwrap();
        let mut head = [0u8; 12];
        std::io::Read::read_exact(&mut s, &mut head).unwrap();
        assert_eq!(&head, b"HTTP/1.1 101");
        s
    };
    let typing = attach("&stdin=1");
    eventually("it is attached", || engine.lock().runtime[&id].typing == 1);
    assert_eq!(ask(&socket, true), in_use("a terminal is attached to it"));
    drop(typing);
    eventually("it has left", || engine.lock().runtime[&id].typing == 0);

    let _watching = attach("");
    assert_eq!(ask(&socket, true), Ok(()));
    assert!(asleep(&engine, &id));
}

/// The same rule for the engine's own sleep: a container whose rule is a second stays up under a terminal, and its
/// idle time begins when that leaves.
#[test]
fn its_own_rule_goes_by_the_same() {
    let (_, _, engine) = up();
    let id = db(&engine, Sleep::After(1));
    let typing = engine.typed_into(&id, std::io::empty());
    std::thread::sleep(std::time::Duration::from_millis(2500));
    assert!(!asleep(&engine, &id));
    drop(typing);
    eventually("it sleeps once nobody types", || asleep(&engine, &id));
}
