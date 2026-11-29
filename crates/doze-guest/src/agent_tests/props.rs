//! Any sequence of requests, exits and refusals: the agent never panics, always answers, and its table always
//! agrees with what is really mounted and running.

use std::collections::BTreeSet;

use doze_containers_proto::guest::{Event, Frame, Op, Request};
use proptest::prelude::*;

use super::*;
use crate::agent::{Agent, Phase};
use crate::plan::tests::plan;
use crate::runtime::ExitStatus;

fn any_op() -> impl Strategy<Value = Op> {
    let c = prop_oneof![Just("a"), Just("b"), Just("c"), Just("../x"), Just("")]
        .prop_map(str::to_owned);
    let t = prop_oneof![Just("t1"), Just("t2"), Just("t3"), Just("bad ticket")].prop_map(ticket);
    prop_oneof![
        (c.clone(), 0usize..3, any::<bool>()).prop_map(|(container, n, read_only)| Op::Prepare {
            container,
            layers: layers(n),
            read_only
        }),
        (c.clone(), t.clone()).prop_map(|(container, stdio)| Op::Start {
            container,
            // One start in eight carries no plan: a protocol error that must change nothing.
            plan: (stdio.0 != "t3").then(|| Box::new(plan(&["sh"]))),
            stdio
        }),
        (c.clone(), t.clone()).prop_map(|(container, stdio)| Op::Exec {
            container,
            plan: Some(Box::new(plan(&["ps"]))),
            stdio
        }),
        (c.clone(), -1i32..70, any::<bool>()).prop_map(|(container, signal, all)| Op::Signal {
            container,
            signal,
            all
        }),
        c.clone().prop_map(|container| Op::Freeze { container }),
        c.clone().prop_map(|container| Op::Thaw { container }),
        c.prop_map(|container| Op::Release {
            container,
            volumes: Vec::new()
        }),
        (t, any::<u16>(), any::<u16>()).prop_map(|(stdio, cols, rows)| Op::Resize {
            stdio,
            cols,
            rows
        }),
        any::<u64>().prop_map(|unix_nanos| Op::SetClock { unix_nanos }),
        Just(Op::Stats),
    ]
}

#[derive(Debug, Clone)]
enum Move {
    Ask(Op),
    /// The nth running process (if any) ends.
    Exit(usize, i32),
    /// A process the agent never started ends.
    Orphan(u32),
    /// The runtime starts or stops refusing a call.
    Refuse(&'static str, bool),
}

fn any_move() -> impl Strategy<Value = Move> {
    let name = prop_oneof![
        Just("prepare"),
        Just("start"),
        Just("exec"),
        Just("release"),
        Just("freeze"),
        Just("stats"),
        Just("signal")
    ];
    prop_oneof![
        8 => any_op().prop_map(Move::Ask),
        3 => (any::<usize>(), -1i32..300).prop_map(|(n, code)| Move::Exit(n, code)),
        1 => any::<u32>().prop_map(Move::Orphan),
        1 => (name, any::<bool>()).prop_map(|(n, on)| Move::Refuse(n, on)),
    ]
}

/// What must hold after every move: the agent's table and the system (the fake) agree exactly.
fn agree(agent: &mut Agent<Fake>) {
    let known: BTreeSet<String> = agent.containers().map(|(id, _)| id.to_owned()).collect();
    let phases: Vec<(String, Phase)> = agent
        .containers()
        .map(|(id, p)| (id.to_owned(), p))
        .collect();
    let fake = agent.runtime();
    assert_eq!(
        known, fake.prepared,
        "a root is mounted that the agent does not know, or the reverse"
    );
    let (running, frozen) = (fake.running.clone(), fake.frozen.clone());
    for (id, phase) in phases {
        match phase {
            Phase::Running { pid, frozen: is } => {
                assert_eq!(
                    running.get(&pid),
                    Some(&id),
                    "{id} runs as a process that is not there"
                );
                assert_eq!(frozen.contains(&id), is);
            }
            Phase::Prepared | Phase::Exited => assert!(!frozen.contains(&id)),
        }
    }
    for pid in running.keys() {
        assert!(agent.tracks(*pid), "process {pid} runs untracked");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    #[test]
    fn no_sequence_panics_or_leaks(moves in proptest::collection::vec(any_move(), 0..60)) {
        let mut agent = Agent::new(Fake::default());
        for (n, step) in moves.into_iter().enumerate() {
            match step {
                Move::Ask(op) => {
                    let id = n as u64;
                    match agent.handle(Request { id, op }) {
                        Frame::Ok { id: got, .. } | Frame::Err { id: got, .. } => prop_assert_eq!(got, id),
                        other => prop_assert!(false, "not an answer: {:?}", other),
                    }
                }
                Move::Exit(nth, code) => {
                    let pids: Vec<u32> = agent.runtime().running.keys().copied().collect();
                    if let Some(pid) = pids.get(nth % pids.len().max(1)).copied() {
                        let container = agent.runtime().running.remove(&pid).unwrap();
                        // A first process takes its container's other processes with it (the pid namespace dies).
                        let first = matches!(agent.phase(&container), Some(Phase::Running { pid: p, .. }) if p == pid);
                        let mut gone = vec![pid];
                        if first {
                            agent.runtime().frozen.remove(&container);
                            let rest: Vec<u32> = agent.runtime().running.iter().filter(|(_, c)| **c == container).map(|(p, _)| *p).collect();
                            for p in &rest {
                                agent.runtime().running.remove(p);
                            }
                            gone.extend(rest);
                        }
                        for p in gone {
                            let status = if code < 0 { ExitStatus::Signal(9) } else { ExitStatus::Code(code) };
                            let event = agent.exited(p, status);
                            let reported = matches!(event, Some(Frame::Event(Event::Exited { .. })));
                            prop_assert!(reported);
                        }
                    }
                }
                Move::Orphan(pid) => {
                    if !agent.tracks(pid) {
                        prop_assert_eq!(agent.exited(pid, ExitStatus::Code(0)), None);
                    }
                }
                Move::Refuse(name, on) => {
                    if on { agent.runtime().refuse.insert(name); } else { agent.runtime().refuse.remove(name); }
                }
            }
            agree(&mut agent);
        }
        // Whatever happened, everything can be torn down: nothing is stuck.
        agent.runtime().refuse.clear();
        let pids: Vec<u32> = agent.runtime().running.keys().copied().collect();
        agent.runtime().running.clear();
        agent.runtime().frozen.clear();
        for pid in pids {
            prop_assert!(agent.exited(pid, ExitStatus::Signal(9)).is_some());
        }
        let ids: Vec<String> = agent.containers().map(|(id, _)| id.to_owned()).collect();
        for id in ids {
            let released = matches!(agent.handle(Request { id: 0, op: Op::Release { container: id, volumes: Vec::new() } }), Frame::Ok { .. });
            prop_assert!(released);
        }
        prop_assert!(agent.runtime().prepared.is_empty());
        prop_assert_eq!(agent.containers().count(), 0);
    }
}
