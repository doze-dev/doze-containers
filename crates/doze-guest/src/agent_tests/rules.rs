//! Each rule of the protocol, one test a rule.

use doze_containers_proto::ErrorCode;
use doze_containers_proto::guest::{Answer, Event, Frame, Op};

use super::*;
use crate::agent::{Agent, Phase};
use crate::plan::tests::plan;
use crate::runtime::ExitStatus;

/// Below zero nothing is sent: it is asked whether that signal would reach the process. A signal is sent without a look,
/// for the look reads files and everyone else waits for the agent meanwhile.
#[test]
fn a_signal_below_zero_asks_whether_it_would_be_heard_and_sends_nothing() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("c1")).unwrap();
    let pid = started(ask(&mut agent, start("c1", "t1")));
    let signal = |signal| Op::Signal {
        container: "c1".into(),
        signal,
        all: false,
    };
    assert_eq!(ask(&mut agent, signal(-15)), Ok(Answer::Done {}));
    agent.runtime().deaf.insert(pid);
    let Ok(Answer::Processes(unheard)) = ask(&mut agent, signal(-15)) else {
        panic!("the process that would not hear it")
    };
    assert_eq!(unheard.iter().map(|p| p.pid).collect::<Vec<_>>(), [pid]);
    assert_eq!(ask(&mut agent, signal(i32::MIN)), Ok(Answer::Done {}));
    assert_eq!(ask(&mut agent, signal(15)), Ok(Answer::Done {}));
    let calls = agent.runtime().calls.iter();
    let of_it: Vec<&str> = calls
        .filter(|c| c.starts_with("signal") || c.starts_with("look"))
        .map(String::as_str)
        .collect();
    let (look, sent) = (format!("look {pid} 15"), format!("signal {pid} 15"));
    assert_eq!(of_it, [&look, &look, &sent]);
}

#[test]
#[allow(clippy::too_many_lines)] // WHY: one scripted life of a container, read top to bottom
fn a_container_lives_and_dies_in_order() {
    let mut agent = Agent::new(Fake::default());
    assert_eq!(ask(&mut agent, prepare("c1")), Ok(Answer::Done {}));
    assert_eq!(agent.phase("c1"), Some(Phase::Prepared));
    let pid = started(ask(&mut agent, start("c1", "t1")));
    assert_eq!(
        agent.phase("c1"),
        Some(Phase::Running { pid, frozen: false })
    );
    assert!(agent.tracks(pid));
    let exec_pid = started(ask(&mut agent, exec("c1", "t2")));
    assert_eq!(
        ask(
            &mut agent,
            Op::Signal {
                container: "c1".into(),
                signal: 15,
                all: false
            }
        ),
        Ok(Answer::Done {})
    );
    assert_eq!(
        ask(
            &mut agent,
            Op::Signal {
                container: "c1".into(),
                signal: 9,
                all: true
            }
        ),
        Ok(Answer::Done {})
    );

    agent.runtime().running.remove(&exec_pid);
    let exited = gone(&mut agent, exec_pid, ExitStatus::Code(3)).unwrap();
    assert_eq!(
        exited,
        Frame::Event(Event::Exited {
            container: "c1".into(),
            stdio: ticket("t2"),
            exit_code: 3,
            oom: false,
            dropped_bytes: 0,
        })
    );
    assert!(
        matches!(agent.phase("c1"), Some(Phase::Running { .. })),
        "an exec ending does not end the container"
    );

    agent.runtime().running.remove(&pid);
    let exited = gone(&mut agent, pid, ExitStatus::Signal(9)).unwrap();
    assert_eq!(
        exited,
        Frame::Event(Event::Exited {
            container: "c1".into(),
            stdio: ticket("t1"),
            exit_code: 137,
            oom: false,
            dropped_bytes: 0,
        })
    );
    assert_eq!(agent.phase("c1"), Some(Phase::Exited));
    assert_eq!(
        ask(
            &mut agent,
            Op::Release {
                container: "c1".into(),
                volumes: Vec::new(),
            }
        ),
        Ok(Answer::Done {})
    );
    assert_eq!(agent.phase("c1"), None);
    assert_eq!(
        agent.runtime().calls,
        [
            "prepare c1 2 false",
            "start c1 [\"sh\"] t1 caps=14",
            "exec c1 101 [\"ps\"] t2",
            "signal 101 15",
            "signal_all c1 9",
            "release c1",
        ]
    );
}

#[test]
#[allow(clippy::too_many_lines)] // WHY: one scripted life of a container, read top to bottom
fn each_thing_is_refused_in_the_wrong_state() {
    let mut agent = Agent::new(Fake::default());
    assert_eq!(
        code(ask(&mut agent, start("nope", "t"))),
        ErrorCode::NotFound
    );
    assert_eq!(
        code(ask(&mut agent, exec("nope", "t"))),
        ErrorCode::NotFound
    );
    assert_eq!(
        code(ask(
            &mut agent,
            Op::Release {
                container: "nope".into(),
                volumes: Vec::new(),
            }
        )),
        ErrorCode::NotFound
    );
    assert_eq!(
        code(ask(
            &mut agent,
            Op::Freeze {
                container: "nope".into()
            }
        )),
        ErrorCode::NotFound
    );
    assert_eq!(code(ask(&mut agent, prepare("../etc"))), ErrorCode::Invalid);
    assert_eq!(
        code(ask(
            &mut agent,
            Op::Prepare {
                container: "c".into(),
                layers: vec![],
                read_only: false
            }
        )),
        ErrorCode::Invalid
    );

    ask(&mut agent, prepare("c")).unwrap();
    assert_eq!(code(ask(&mut agent, prepare("c"))), ErrorCode::Unchanged);
    assert_eq!(code(ask(&mut agent, exec("c", "t"))), ErrorCode::Conflict);
    assert_eq!(
        code(ask(
            &mut agent,
            Op::Signal {
                container: "c".into(),
                signal: 9,
                all: false
            }
        )),
        ErrorCode::Conflict
    );
    assert_eq!(
        code(ask(
            &mut agent,
            Op::Thaw {
                container: "c".into()
            }
        )),
        ErrorCode::Conflict
    );
    assert_eq!(
        code(ask(&mut agent, start("c", "has space"))),
        ErrorCode::Invalid
    );
    let mut empty = plan(&["x"]);
    empty.process.argv.clear();
    let no_command = Op::Start {
        container: "c".into(),
        plan: Some(Box::new(empty)),
        stop_signal: 15,
        stop_secs: 0,
        stdio: ticket("t"),
    };
    assert_eq!(
        ask(&mut agent, no_command).unwrap_err().message,
        "no command specified"
    );
}

#[test]
#[allow(clippy::too_many_lines)] // WHY: one scripted life of a container, read top to bottom
fn a_running_container_refuses_what_only_a_stopped_one_allows() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("c")).unwrap();
    let pid = started(ask(&mut agent, start("c", "t")));
    assert_eq!(code(ask(&mut agent, start("c", "t9"))), ErrorCode::Conflict);
    assert_eq!(
        code(ask(&mut agent, exec("c", "t"))),
        ErrorCode::Invalid,
        "a ticket in use"
    );
    assert_eq!(
        code(ask(
            &mut agent,
            Op::Release {
                container: "c".into(),
                volumes: Vec::new(),
            }
        )),
        ErrorCode::Conflict
    );
    assert_eq!(
        code(ask(
            &mut agent,
            Op::Thaw {
                container: "c".into()
            }
        )),
        ErrorCode::Unchanged
    );
    ask(
        &mut agent,
        Op::Freeze {
            container: "c".into(),
        },
    )
    .unwrap();
    assert_eq!(agent.phase("c"), Some(Phase::Running { pid, frozen: true }));
    assert_eq!(
        code(ask(
            &mut agent,
            Op::Freeze {
                container: "c".into()
            }
        )),
        ErrorCode::Unchanged
    );
    assert_eq!(
        code(ask(&mut agent, exec("c", "t2"))),
        ErrorCode::Conflict,
        "exec into a paused container"
    );
    ask(
        &mut agent,
        Op::Thaw {
            container: "c".into(),
        },
    )
    .unwrap();
    assert_eq!(
        code(ask(
            &mut agent,
            Op::Resize {
                stdio: ticket("zz"),
                cols: 1,
                rows: 1
            }
        )),
        ErrorCode::NotFound
    );
    assert_eq!(
        ask(
            &mut agent,
            Op::Resize {
                stdio: ticket("t"),
                cols: 80,
                rows: 24
            }
        ),
        Ok(Answer::Done {})
    );
}

#[test]
fn a_runtime_refusal_changes_nothing() {
    let mut agent = Agent::new(Fake::default());
    agent.runtime().refuse.insert("prepare");
    assert_eq!(code(ask(&mut agent, prepare("c"))), ErrorCode::Host);
    assert_eq!(agent.phase("c"), None);
    agent.runtime().refuse.clear();
    ask(&mut agent, prepare("c")).unwrap();
    agent.runtime().refuse.insert("start");
    assert_eq!(code(ask(&mut agent, start("c", "t"))), ErrorCode::Host);
    assert_eq!(agent.phase("c"), Some(Phase::Prepared));
    agent.runtime().refuse.clear();
    let pid = started(ask(&mut agent, start("c", "t")));
    agent.runtime().refuse.extend(["freeze", "exec", "release"]);
    assert_eq!(
        code(ask(
            &mut agent,
            Op::Freeze {
                container: "c".into()
            }
        )),
        ErrorCode::Host
    );
    assert_eq!(
        agent.phase("c"),
        Some(Phase::Running { pid, frozen: false })
    );
    assert_eq!(code(ask(&mut agent, exec("c", "t2"))), ErrorCode::Host);
    // The ticket of the exec that never started is free again.
    agent.runtime().refuse.remove("exec");
    started(ask(&mut agent, exec("c", "t2")));
    agent.runtime().running.clear();
    gone(&mut agent, pid, ExitStatus::Code(0)).unwrap();
    assert_eq!(
        code(ask(
            &mut agent,
            Op::Release {
                container: "c".into(),
                volumes: Vec::new(),
            }
        )),
        ErrorCode::Conflict,
        "the exec has not been reaped"
    );
    gone(&mut agent, pid + 1, ExitStatus::Signal(9)).unwrap();
    assert_eq!(
        code(ask(
            &mut agent,
            Op::Release {
                container: "c".into(),
                volumes: Vec::new(),
            }
        )),
        ErrorCode::Host
    );
    assert_eq!(
        agent.phase("c"),
        Some(Phase::Exited),
        "a failed release can be asked again"
    );
    agent.runtime().refuse.clear();
    ask(
        &mut agent,
        Op::Release {
            container: "c".into(),
            volumes: Vec::new(),
        },
    )
    .unwrap();
}

/// A case the property test found: a paused container is killed, starts again and
/// is paused again. The new start runs unpaused in a cgroup made anew, so the second pause is a real one.
#[test]
fn a_container_killed_while_paused_starts_unpaused_and_pauses_again() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("a")).unwrap();
    let pid = started(ask(&mut agent, start("a", "t1")));
    let pause = || Op::Freeze {
        container: "a".into(),
    };
    ask(&mut agent, pause()).unwrap();
    let ended = end(&mut agent, pid, ExitStatus::Signal(9));
    assert!(matches!(
        ended[..],
        [Some(Frame::Event(Event::Exited { .. }))]
    ));
    assert_eq!(agent.phase("a"), Some(Phase::Exited));
    assert_eq!(code(ask(&mut agent, pause())), ErrorCode::Conflict);
    let again = started(ask(&mut agent, start("a", "t1")));
    assert_eq!(
        agent.phase("a"),
        Some(Phase::Running {
            pid: again,
            frozen: false
        })
    );
    ask(&mut agent, pause()).unwrap();
    assert_eq!(
        agent.phase("a"),
        Some(Phase::Running {
            pid: again,
            frozen: true
        })
    );
    assert!(agent.runtime().frozen.contains("a"));
}

/// The kernel's part in `end`, without the agent's: `pid` was reaped, and its last output is not delivered yet.
fn reap(agent: &mut Agent<Fake>, pid: u32) -> StreamTicket {
    agent.runtime().running.remove(&pid);
    agent.reaped(pid).unwrap()
}

/// An exec whose output nobody reads is reaped with its container and told as ended only once its client has read or left.
/// The container starts again beside it, and nothing cuts off what it printed; its exit is told as ever. Refused, a restart
/// failed and left the container down.
#[test]
fn a_container_starts_again_beside_an_exec_whose_output_is_not_delivered_yet() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("c")).unwrap();
    let first = started(ask(&mut agent, start("c", "first")));
    let unread = started(ask(&mut agent, exec("c", "unread")));
    let status = ExitStatus::Code(0);
    let ticket = reap(&mut agent, first);
    assert!(agent.exited(&ticket, status).is_some());
    let refused = ask(&mut agent, start("c", "early"));
    assert_eq!(code(refused), ErrorCode::Conflict, "it runs still");
    let unread = reap(&mut agent, unread);
    let next = started(ask(&mut agent, start("c", "next")));
    let kills = |agent: &mut Agent<Fake>| {
        let calls = &agent.runtime().calls;
        calls.iter().filter(|c| c.starts_with("signal_all")).count()
    };
    assert_eq!(kills(&mut agent), 0, "its output is the client's still");
    let told = agent.exited(&unread, status);
    assert!(
        matches!(&told, Some(Frame::Event(Event::Exited { stdio, .. })) if stdio.0 == "unread"),
        "{told:?}"
    );
    assert!(matches!(
        agent.phase("c"),
        Some(Phase::Running { pid, .. }) if pid == next
    ));
}

/// A release throws away what is undelivered, and is refused until that is done.
#[test]
fn a_release_ends_the_wait_for_an_execs_reader() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("c")).unwrap();
    let first = started(ask(&mut agent, start("c", "first")));
    let unread = started(ask(&mut agent, exec("c", "unread")));
    let status = ExitStatus::Code(0);
    let first = reap(&mut agent, first);
    let unread = reap(&mut agent, unread);
    let _ = agent.exited(&first, status);
    let release = || Op::Release {
        container: "c".into(),
        volumes: Vec::new(),
    };
    assert_eq!(code(ask(&mut agent, release())), ErrorCode::Conflict);
    assert_eq!(
        agent.runtime().calls.last().map(String::as_str),
        Some("signal_all c 9")
    );
    let _ = agent.exited(&unread, status);
    ask(&mut agent, release()).unwrap();
}

/// The first process was reaped and its output is not delivered: the container counts as running, and its number may be
/// another process's by now. No signal goes to that number; the kill of all of the container is what ends the wait.
#[test]
fn a_reaped_process_is_sent_no_signal_by_its_number() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("c")).unwrap();
    let first = started(ask(&mut agent, start("c", "first")));
    reap(&mut agent, first);
    let signal = |signal, all| Op::Signal {
        container: "c".into(),
        signal,
        all,
    };
    for number in [15, 9, -15] {
        let answer = ask(&mut agent, signal(number, false));
        assert_eq!(code(answer), ErrorCode::Conflict, "{number}");
    }
    assert_eq!(code(ask(&mut agent, exec("c", "x"))), ErrorCode::Conflict);
    ask(&mut agent, signal(9, true)).unwrap();
}

/// While what a process printed waits for a reader, the kernel gives its number to another. Each keeps its own exit: the
/// late one's was told of the other, and a container that ran was called exited.
#[test]
fn a_number_used_again_ends_only_the_process_that_has_ended() {
    let status = ExitStatus::Code(0);
    for (late, exec_is_late) in [("an exec", true), ("a first process", false)] {
        for next_is_exec in [true, false] {
            let mut agent = Agent::new(Fake::default());
            for c in ["old", "web"] {
                ask(&mut agent, prepare(c)).unwrap();
            }
            let mut old = started(ask(&mut agent, start("old", "late")));
            let mut name = "late";
            if exec_is_late {
                old = started(ask(&mut agent, exec("old", "late-exec")));
                name = "late-exec";
            }
            if next_is_exec {
                started(ask(&mut agent, start("web", "first")));
            }
            let unread = reap(&mut agent, old);
            // The fake counts up from here: the next process gets that number.
            agent.runtime().next_pid = old - 101;
            let next = if next_is_exec {
                exec("web", "next")
            } else {
                start("web", "next")
            };
            assert_eq!(started(ask(&mut agent, next)), old, "the same number");
            let told = |frame: Option<Frame>| match frame {
                Some(Frame::Event(Event::Exited {
                    container, stdio, ..
                })) => (container, stdio.0),
                other => panic!("no exit: {other:?}"),
            };
            let what = format!("{late}, then an exec: {next_is_exec}");
            let late = told(agent.exited(&unread, status));
            assert_eq!(late, ("old".to_owned(), name.to_owned()), "{what}");
            assert!(
                matches!(agent.phase("web"), Some(Phase::Running { .. })),
                "{what}"
            );
            assert!(agent.tracks(old), "{what}: the new process runs");
            let ended = told(gone(&mut agent, old, status));
            assert_eq!(ended, ("web".to_owned(), "next".to_owned()), "{what}");
        }
    }
    // The other way round: the new one ends first.
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("c")).unwrap();
    started(ask(&mut agent, start("c", "first")));
    let number = started(ask(&mut agent, exec("c", "late")));
    let unread = reap(&mut agent, number);
    agent.runtime().next_pid = number - 101;
    started(ask(&mut agent, exec("c", "next")));
    assert_eq!(reap(&mut agent, number).0, "next");
    assert_eq!(unread.0, "late");
    assert!(agent.exited(&unread, status).is_some());
    assert!(agent.exited(&ticket("next"), status).is_some());
}

/// What an engine without the container's record asks for: the signal of its own `start`, and not the engine's guess; and
/// the time of its own `start` until it is killed.
#[test]
fn a_container_is_asked_to_stop_by_the_signal_of_its_start() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("pg")).unwrap();
    let mut op = start("pg", "t1");
    if let Op::Start {
        stop_signal,
        stop_secs,
        ..
    } = &mut op
    {
        (*stop_signal, *stop_secs) = (2, 60);
    }
    let pid = started(ask(&mut agent, op));
    let own = Op::Signal {
        container: "pg".into(),
        signal: crate::agent::OWN_STOP,
        all: false,
    };
    assert_eq!(ask(&mut agent, own), Ok(Answer::Done {}));
    let calls = &agent.runtime().calls;
    assert_eq!(
        calls[calls.len() - 2..],
        [format!("signal {pid} 2"), format!("kill_after pg {pid} 60")]
    );
}
