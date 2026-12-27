//! Exits, statistics, the plan in the label, and shutdown.

use doze_containers_proto::ErrorCode;
use doze_containers_proto::guest::{Answer, Event, Frame, Op};

use super::*;
use crate::agent::{Agent, Phase};
use crate::plan::tests::plan_of;
use crate::runtime::ExitStatus;

#[test]
fn an_exit_carries_the_oom_flag_and_an_orphan_is_nothing() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("c")).unwrap();
    let pid = started(ask(&mut agent, start("c", "t")));
    assert_eq!(gone(&mut agent, 4242, ExitStatus::Code(0)), None);
    agent.runtime().oom.insert("c".into());
    agent.runtime().running.clear();
    let Some(Frame::Event(Event::Exited { exit_code, oom, .. })) =
        gone(&mut agent, pid, ExitStatus::Signal(9))
    else {
        panic!()
    };
    assert_eq!((exit_code, oom), (137, true));
    assert_eq!(
        gone(&mut agent, pid, ExitStatus::Code(0)),
        None,
        "an exit is reported once"
    );
    // It can be started again.
    started(ask(&mut agent, start("c", "t")));
}

#[test]
fn stats_cover_running_containers_and_the_rest_is_passed_on() {
    let mut agent = Agent::new(Fake::default());
    for c in ["a", "b", "c"] {
        ask(&mut agent, prepare(c)).unwrap();
    }
    started(ask(&mut agent, start("a", "ta")));
    started(ask(&mut agent, start("c", "tc")));
    let Ok(Answer::Stats(stats)) = ask(&mut agent, Op::Stats) else {
        panic!()
    };
    assert_eq!(
        stats
            .iter()
            .map(|s| s.container.as_str())
            .collect::<Vec<_>>(),
        ["a", "c"]
    );
    assert_eq!(
        ask(&mut agent, Op::SetClock { unix_nanos: 5 }),
        Ok(Answer::Done {})
    );
    assert_eq!(agent.runtime().calls.last().unwrap(), "set_clock 5");
}

#[test]
fn the_plan_sent_is_the_plan_the_runtime_gets_and_a_request_without_one_is_a_protocol_error() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("c")).unwrap();
    let request = doze_runspec::ContainerRequest {
        command: Some(vec!["sh".into()]),
        cap_drop: vec!["ALL".into()],
        ..Default::default()
    };
    let start = Op::Start {
        container: "c".into(),
        plan: Some(Box::new(plan_of(&request))),
        stop_signal: 15,
        stop_secs: 0,
        stdio: ticket("t"),
    };
    started(ask(&mut agent, start));
    assert_eq!(
        agent.runtime().calls.last().unwrap(),
        "start c [\"sh\"] t caps=0"
    );
    let calls = agent.runtime().calls.len();
    let bare = Op::Exec {
        container: "c".into(),
        plan: None,
        stdio: ticket("t2"),
    };
    let fault = ask(&mut agent, bare).unwrap_err();
    assert_eq!(
        (fault.code, fault.message.as_str()),
        (ErrorCode::Protocol, "exec carries no plan")
    );
    ask(&mut agent, prepare("d")).unwrap();
    let bare = Op::Start {
        container: "d".into(),
        plan: None,
        stop_signal: 15,
        stop_secs: 0,
        stdio: ticket("t3"),
    };
    let fault = ask(&mut agent, bare).unwrap_err();
    assert_eq!(
        (fault.code, fault.message.as_str()),
        (ErrorCode::Protocol, "start carries no plan")
    );
    assert_eq!(
        agent.runtime().calls.len(),
        calls + 1,
        "only the prepare reached the runtime"
    );
    assert_eq!(agent.phase("d"), Some(crate::agent::Phase::Prepared));
}

/// Shut down with containers running: each is asked to end by its own signal, thawed first if it is frozen, and has the
/// longest of their times for it, up to a shutdown's own bound.
#[test]
fn a_shutdown_asks_each_container_to_end_by_its_own_rule() {
    use doze_containers_proto::guest::StopRule;
    let rule = |signal, grace_secs| StopRule { signal, grace_secs };
    let none = StopRule::default();
    for (rules, patience) in [
        ([rule(2, 5), rule(3, 1)], 5_000),
        ([rule(2, 5), none], 8_000),
        ([rule(9, 0), rule(9, 0)], 0),
    ] {
        let mut agent = Agent::new(Fake::default());
        let mut pids = Vec::new();
        for (c, own) in ["pg", "web"].iter().zip(rules) {
            ask(&mut agent, prepare(c)).unwrap();
            let mut op = start(c, &format!("t-{c}"));
            if let Op::Start {
                stop_signal,
                stop_secs,
                ..
            } = &mut op
            {
                (*stop_signal, *stop_secs) = (own.signal, own.grace_secs);
            }
            pids.push(started(ask(&mut agent, op)));
        }
        let container = "pg".to_owned();
        ask(&mut agent, Op::Freeze { container }).unwrap();
        let before = agent.runtime().calls.len();
        ask(&mut agent, Op::Shutdown).unwrap();
        let mut asked = vec!["freeze pg false".to_owned()];
        for (pid, own) in pids.iter().zip(rules) {
            asked.push(format!("signal {pid} {}", own.signal));
        }
        asked.push(format!("shutdown {patience}"));
        assert_eq!(agent.runtime().calls[before..], asked);
    }
    // Nothing runs: nothing to wait for.
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("idle")).unwrap();
    ask(&mut agent, Op::Shutdown).unwrap();
    assert_eq!(agent.runtime().calls.last().unwrap(), "shutdown 0");
}

#[test]
fn after_shutdown_everything_is_refused() {
    let mut agent = Agent::new(Fake::default());
    agent.runtime().refuse.insert("shutdown");
    assert_eq!(
        ask(&mut agent, Op::Shutdown),
        Ok(Answer::Done {}),
        "a shutdown goes ahead whatever the runtime says"
    );
    assert!(agent.is_shut_down());
    assert_eq!(code(ask(&mut agent, prepare("c"))), ErrorCode::Conflict);
}

#[test]
#[allow(clippy::too_many_lines)] // WHY: one scripted state of three containers, read top to bottom
fn list_says_what_is_held_for_an_engine_that_was_away() {
    use doze_containers_proto::guest::{ContainerState, Listing, ProcessListing};
    let mut agent = Agent::new(Fake::default());
    for c in ["idle", "job", "web"] {
        ask(&mut agent, prepare(c)).unwrap();
    }
    let web = started(ask(&mut agent, start("web", "tw")));
    let side = started(ask(&mut agent, exec("web", "tx")));
    let job = started(ask(&mut agent, start("job", "tj")));
    ask(
        &mut agent,
        Op::Freeze {
            container: "web".into(),
        },
    )
    .unwrap();
    agent.runtime().streams.insert("tw".into(), (512, 0));
    agent.runtime().streams.insert("tj".into(), (0, 4096));
    agent.runtime().oom.insert("job".into());
    agent.runtime().running.remove(&job);
    let Some(Frame::Event(Event::Exited { dropped_bytes, .. })) =
        gone(&mut agent, job, ExitStatus::Signal(9))
    else {
        panic!()
    };
    assert_eq!(
        dropped_bytes, 4096,
        "an exit says what of its output was thrown away"
    );
    let Ok(Answer::Listed(listed)) = ask(&mut agent, Op::List) else {
        panic!()
    };
    let process = |stdio: &str, pid, first, buffered_bytes| ProcessListing {
        stdio: ticket(stdio),
        pid,
        first,
        buffered_bytes,
        dropped_bytes: 0,
    };
    assert_eq!(
        listed,
        [
            Listing {
                container: "idle".into(),
                state: ContainerState::Prepared,
                exited: None,
                processes: vec![]
            },
            Listing {
                container: "job".into(),
                state: ContainerState::Exited,
                exited: Some((137, true)),
                processes: vec![]
            },
            Listing {
                container: "web".into(),
                state: ContainerState::Paused,
                exited: None,
                processes: vec![process("tw", web, true, 512), process("tx", side, false, 0)]
            },
        ]
    );
    // A restart forgets the old exit only when the new one comes; a release forgets it for good.
    agent.runtime().frozen.clear();
    agent.runtime().running.clear();
    gone(&mut agent, side, ExitStatus::Code(0));
    gone(&mut agent, web, ExitStatus::Code(3));
    ask(
        &mut agent,
        Op::Release {
            container: "job".into(),
            volumes: Vec::new(),
        },
    )
    .unwrap();
    let Ok(Answer::Listed(listed)) = ask(&mut agent, Op::List) else {
        panic!()
    };
    assert_eq!(
        listed
            .iter()
            .map(|l| (l.container.as_str(), l.exited))
            .collect::<Vec<_>>(),
        [("idle", None), ("web", Some((3, false)))]
    );
}

#[test]
fn releasing_what_is_not_held_clears_its_leftovers_and_is_still_not_found() {
    let mut agent = Agent::new(Fake::default());
    let release = |c: &str| Op::Release {
        container: c.to_owned(),
        volumes: Vec::new(),
    };
    assert_eq!(
        code(ask(&mut agent, release("gone-while-asleep"))),
        ErrorCode::NotFound
    );
    assert_eq!(
        agent.runtime().calls,
        vec!["forget gone-while-asleep".to_owned()]
    );
    // A name that is no container id is refused before anything is touched.
    assert_eq!(code(ask(&mut agent, release("../x"))), ErrorCode::Invalid);
    assert_eq!(agent.runtime().calls.len(), 1);
}

/// A process that ends at once, its end seen at every point of what follows its `start`: before anything
/// else is asked, after a `list`, after a `resize` of a ticket it has none for, after a second container's
/// start, after a refused `release`. Each time: exactly one `exited`, under the process's own ticket, and the
/// container is exited. (Of the real agent's half: the answer to `start` is written before the reaper can
/// take the agent's lock to make the exit, see `linux/serve.rs`, `frame`; ring b checks the order on the wire.)
#[test]
fn a_process_that_ends_at_once_is_reported_once_whatever_comes_between() {
    let between: [Option<Op>; 5] = [
        None,
        Some(Op::List),
        Some(Op::Resize {
            stdio: ticket("nobody"),
            cols: 80,
            rows: 24,
        }),
        Some(start("other", "t-other")),
        Some(Op::Release {
            container: "c".into(),
            volumes: Vec::new(),
        }),
    ];
    for (n, step) in between.into_iter().enumerate() {
        let mut agent = Agent::new(Fake::default());
        ask(&mut agent, prepare("c")).unwrap();
        ask(&mut agent, prepare("other")).unwrap();
        let pid = started(ask(&mut agent, start("c", "t1")));
        if let Some(op) = step {
            let _ = ask(&mut agent, op);
        }
        let frame = gone(&mut agent, pid, ExitStatus::Code(0));
        assert!(
            matches!(&frame, Some(Frame::Event(Event::Exited { stdio, exit_code: 0, .. })) if stdio.0 == "t1"),
            "point {n}: {frame:?}"
        );
        assert_eq!(agent.phase("c"), Some(Phase::Exited), "point {n}");
        assert!(
            gone(&mut agent, pid, ExitStatus::Code(0)).is_none(),
            "point {n}: reported twice"
        );
    }
    // An end the agent does not know (a child that failed before it was registered, an orphan) is no event.
    let mut agent = Agent::new(Fake::default());
    assert!(gone(&mut agent, 4242, ExitStatus::Code(0)).is_none());
}
