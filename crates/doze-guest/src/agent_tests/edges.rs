//! Exits, statistics, the plan in the label, and shutdown.

use doze_containers_proto::ErrorCode;
use doze_containers_proto::guest::{Answer, Event, Frame, Op};

use super::*;
use crate::agent::Agent;
use crate::plan::tests::plan_of;
use crate::runtime::ExitStatus;

#[test]
fn an_exit_carries_the_oom_flag_and_an_orphan_is_nothing() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("c")).unwrap();
    let pid = started(ask(&mut agent, start("c", "t")));
    assert_eq!(agent.exited(4242, ExitStatus::Code(0)), None);
    agent.runtime().oom.insert("c".into());
    agent.runtime().running.clear();
    let Some(Frame::Event(Event::Exited { exit_code, oom, .. })) =
        agent.exited(pid, ExitStatus::Signal(9))
    else {
        panic!()
    };
    assert_eq!((exit_code, oom), (137, true));
    assert_eq!(
        agent.exited(pid, ExitStatus::Code(0)),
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
