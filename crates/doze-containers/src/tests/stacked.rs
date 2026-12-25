//! A doze stack's container is its stack's to stop (`engine/stacked.rs`), as a state table through the engine's
//! real front doors: every caller (the stack's daemon and another client over the control socket, and the Docker API)
//! asks every verb of a stack's container and of a plain one, and each cell is allowed, refused with the doze command
//! to type, a wake, or not a verb that door has. Then the same asks again: a refusal changes nothing, however often.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;

use doze_containers_client::Client;
use doze_containers_proto::control::{Exec, Op};
use doze_containers_proto::labels::{BLOCK, STACK};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::sim::SimFs;
use doze_runspec::ContainerRequest;

use super::doze::listening;
use super::net::up;
use crate::engine::{CreateSpec, Engine};
use crate::state::Phase;
use crate::testkit::IMAGE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Caller {
    /// doze's stack daemon, over the control socket (its hello: `doze stack`).
    StackDaemon,
    /// Any other control client (`app`, `cli`, `dzc`).
    Client,
    /// The Docker API.
    Docker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verb {
    Stop,
    Kill,
    Restart,
    Pause,
    Exec,
    Sleep,
    Remove,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Stack,
    Plain,
}

/// What a cell comes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cell {
    /// Done.
    Allowed,
    /// Refused with a conflict whose words name this doze command.
    Refused(&'static str),
    /// An exec of one asleep: woken, as a connection wakes it (its stack's daemon adopts the wake).
    Wakes,
    /// That door has no such verb (the control protocol has no restart or pause; Docker has no sleep).
    NotOffered,
}

const CALLERS: [Caller; 3] = [Caller::StackDaemon, Caller::Client, Caller::Docker];
const VERBS: [Verb; 7] = [
    Verb::Stop,
    Verb::Kill,
    Verb::Restart,
    Verb::Pause,
    Verb::Exec,
    Verb::Sleep,
    Verb::Remove,
];

/// The table: what each caller's verb on each container comes to.
fn expected(caller: Caller, verb: Verb, kind: Kind) -> Cell {
    use Cell::{Allowed, NotOffered, Refused, Wakes};
    let stack = kind == Kind::Stack;
    match (caller, verb) {
        (Caller::StackDaemon | Caller::Client, Verb::Restart | Verb::Pause)
        | (Caller::Docker, Verb::Sleep) => NotOffered,
        (_, Verb::Exec) => Wakes,
        (_, Verb::Remove) | (Caller::StackDaemon, _) => Allowed,
        (_, Verb::Stop | Verb::Kill) if stack => Refused("doze off api"),
        (_, Verb::Restart) if stack => Refused("doze restart api"),
        (_, Verb::Pause) if stack => Refused("doze sleep api"),
        (_, Verb::Sleep) if stack => Refused("doze sleep api"),
        _ => Allowed,
    }
}

fn made(engine: &Arc<Engine<SimFs>>, kind: Kind) -> String {
    let (name, labels) = match kind {
        Kind::Stack => (
            "shop-api",
            BTreeMap::from([(STACK.into(), "shop".into()), (BLOCK.into(), "api".into())]),
        ),
        Kind::Plain => ("web", BTreeMap::new()),
    };
    let spec = CreateSpec {
        name: Some(name.into()),
        image: IMAGE.into(),
        request: ContainerRequest {
            labels,
            ..ContainerRequest::default()
        },
        sleep: doze_containers_proto::control::Sleep::Never,
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    name.to_owned()
}

/// A Docker call: its status and body.
fn docker(socket: &Path, method: &str, path: &str, body: &str) -> (u16, String) {
    let mut s = UnixStream::connect(socket).unwrap();
    let request = format!(
        "{method} /v1.54{path} HTTP/1.1\r\nHost: docker\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(request.as_bytes()).unwrap();
    let mut answer = String::new();
    let _ = s.read_to_string(&mut answer);
    let status = answer
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (status, answer)
}

/// A refusal's words, or none for a call that was done.
type Said = Result<(), String>;

fn by_docker(socket: &Path, verb: Verb, name: &str) -> Option<Said> {
    let (status, answer) = match verb {
        Verb::Stop => docker(socket, "POST", &format!("/containers/{name}/stop?t=0"), ""),
        Verb::Kill => docker(socket, "POST", &format!("/containers/{name}/kill"), ""),
        Verb::Restart => docker(
            socket,
            "POST",
            &format!("/containers/{name}/restart?t=0"),
            "",
        ),
        Verb::Pause => docker(socket, "POST", &format!("/containers/{name}/pause"), ""),
        Verb::Exec => docker(
            socket,
            "POST",
            &format!("/containers/{name}/exec"),
            r#"{"Cmd":["true"]}"#,
        ),
        Verb::Remove => docker(socket, "DELETE", &format!("/containers/{name}?force=1"), ""),
        Verb::Sleep => return None,
    };
    Some(match status {
        200..=299 => Ok(()),
        409 => Err(answer),
        other => panic!("docker {verb:?} of {name}: {other}: {answer}"),
    })
}

fn by_control(socket: &Path, who: &str, verb: Verb, name: &str) -> Option<Said> {
    let container = name.to_owned();
    let op = match verb {
        Verb::Stop => Op::ContainerStop {
            container,
            grace_secs: Some(0),
        },
        Verb::Kill => Op::ContainerSignal {
            container,
            signal: "SIGKILL".into(),
        },
        Verb::Sleep => Op::ContainerSleep {
            container,
            if_unused: false,
        },
        Verb::Remove => Op::ContainerRemove {
            container,
            force: true,
            volumes: false,
        },
        Verb::Exec => Op::ContainerExec(Box::new(Exec {
            container,
            argv: vec!["true".into()],
            env: Vec::new(),
            user: None,
            working_dir: None,
            tty: false,
        })),
        Verb::Restart | Verb::Pause => return None,
    };
    let mut c = Client::connect_as(socket, who, "test").unwrap();
    Some(match c.call(op) {
        Ok(_) => Ok(()),
        Err(Fault {
            code: ErrorCode::Conflict,
            message,
            hint,
            ..
        }) => Err(format!("{message} ({})", hint.unwrap_or_default())),
        Err(f) => panic!("{who} {verb:?} of {name}: {f:?}"),
    })
}

fn ask(socket: &Path, caller: Caller, verb: Verb, name: &str) -> Option<Said> {
    match caller {
        Caller::StackDaemon => by_control(socket, crate::engine::STACK_CLIENT, verb, name),
        Caller::Client => by_control(socket, "app", verb, name),
        Caller::Docker => by_docker(socket, verb, name),
    }
}

/// One cell, on an engine of its own: what it came to, and that a stop it allowed says who stopped it.
fn run(caller: Caller, verb: Verb, kind: Kind) -> Cell {
    let (_fs, _world, engine) = up();
    let name = made(&engine, kind);
    if verb == Verb::Exec {
        engine.sleep_now(&name).unwrap();
    }
    let socket = listening(&engine, &format!("sg-{caller:?}-{verb:?}-{kind:?}"));
    let before = engine.inspect(&name).unwrap();
    let seq = engine.next_seq();
    let Some(said) = ask(&socket, caller, verb, &name) else {
        return Cell::NotOffered;
    };
    let cell = match said {
        Err(words) => {
            // Refused: nothing changed and nothing was told, and asking again says the same.
            assert_eq!(engine.inspect(&name).unwrap(), before, "{words}");
            assert_eq!(engine.next_seq(), seq, "a refusal tells nothing");
            let again = ask(&socket, caller, verb, &name).unwrap();
            assert_eq!(again, Err(words.clone()), "idempotent");
            assert_eq!(engine.inspect(&name).unwrap(), before);
            let hint = ["doze off api", "doze restart api", "doze sleep api"]
                .into_iter()
                .find(|h| words.contains(h));
            Cell::Refused(hint.unwrap_or("no doze command named"))
        }
        Ok(()) if verb == Verb::Exec => {
            let now = engine.inspect(&name).unwrap();
            assert!(before.asleep && !now.asleep && now.phase == Phase::Running);
            Cell::Wakes
        }
        Ok(()) => Cell::Allowed,
    };
    if cell == Cell::Allowed && matches!(verb, Verb::Stop | Verb::Kill) {
        crate::testkit::eventually("exited", || {
            engine.inspect(&name).unwrap().phase == Phase::Exited
        });
        let who = engine.inspect(&name).unwrap().stopped_by;
        assert!(who.is_some(), "{caller:?} {verb:?}: a stop says who");
    }
    cell
}

#[test]
fn a_stacks_container_is_stopped_only_through_its_stack() {
    let mut wrong = Vec::new();
    let mut table = String::new();
    for kind in [Kind::Stack, Kind::Plain] {
        for caller in CALLERS {
            for verb in VERBS {
                let (got, want) = (run(caller, verb, kind), expected(caller, verb, kind));
                table.push_str(&format!("{kind:?} | {caller:?} | {verb:?} | {got:?}\n"));
                if got != want {
                    wrong.push(format!(
                        "{kind:?} {caller:?} {verb:?}: {got:?}, not {want:?}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}\n\n{table}", wrong.join("\n"));
}

/// A signal that is not a stop (`docker kill -s HUP`, a reload) reaches a stack's container; its process is not
/// stopped, and no one is said to have stopped it.
#[test]
fn a_signal_that_does_not_stop_a_stacks_container_reaches_it() {
    let (_fs, _world, engine) = up();
    let name = made(&engine, Kind::Stack);
    let socket = listening(&engine, "sg-hup");
    let (status, answer) = docker(
        &socket,
        "POST",
        &format!("/containers/{name}/kill?signal=SIGHUP"),
        "",
    );
    assert_eq!(status, 204, "{answer}");
    assert_eq!(by_control(&socket, "app", Verb::Stop, &name), Some(Err(
        "shop-api is the doze stack shop's container: stopping it here, behind its stack, would leave the stack wrong about it (turn it off with doze off api in the stack's folder (doze sleep api lets the next connection wake it))".into()
    )));
}

/// Every stop the engine is asked for says who asked: a stop, a stop of a sleeper, a forced engine stop and a restart's
/// stop, by name or by the engine itself, so a stack's daemon never reads one as a crash.
#[test]
fn every_stop_says_who_stopped_it() {
    let (_fs, _world, engine) = up();
    let name = made(&engine, Kind::Plain);
    engine.stop(&name, Some(0)).unwrap();
    assert_eq!(
        engine.inspect(&name).unwrap().stopped_by.as_deref(),
        Some("the engine")
    );
    engine.start(&name).unwrap();
    engine.sleep_now(&name).unwrap();
    crate::asker::as_client("cli", || engine.stop(&name, Some(0))).unwrap();
    assert_eq!(
        engine.inspect(&name).unwrap().stopped_by.as_deref(),
        Some("cli"),
        "a sleeper"
    );
    engine.start(&name).unwrap();
    engine.kill(&name, "SIGTERM").unwrap();
    crate::testkit::eventually("exited", || {
        engine.inspect(&name).unwrap().phase == Phase::Exited
    });
    assert_eq!(
        engine.inspect(&name).unwrap().stopped_by.as_deref(),
        Some("the engine")
    );
    engine.start(&name).unwrap();
    engine.stop_engine().unwrap();
    assert_eq!(
        engine.inspect(&name).unwrap().stopped_by.as_deref(),
        Some("the engine")
    );
}
