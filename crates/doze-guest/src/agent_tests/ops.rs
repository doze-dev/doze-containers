//! The rules of the requests about a held container's processes, limits and files.

use doze_containers_proto::ErrorCode;
use doze_containers_proto::guest::Op;
use proptest::prelude::*;

use super::*;
use crate::runtime::ExitStatus;

mod browse;
mod fake;

pub(super) use fake::fake;

fn calls(agent: &mut Agent<Fake>, prefix: &str) -> Vec<String> {
    let all = agent.runtime().calls.iter();
    all.filter(|call| call.starts_with(prefix))
        .cloned()
        .collect()
}

fn freeze(c: &str, frozen: bool) -> Op {
    let container = c.to_owned();
    if frozen {
        Op::Freeze { container }
    } else {
        Op::Thaw { container }
    }
}

fn top(c: &str) -> Op {
    Op::Top {
        container: c.to_owned(),
    }
}

fn signal_process(t: &str, signal: i32) -> Op {
    Op::SignalProcess {
        stdio: ticket(t),
        signal,
    }
}

fn update(c: &str, files: &[(&str, &str)]) -> Op {
    Op::Update {
        container: c.to_owned(),
        files: files
            .iter()
            .map(|(file, content)| ((*file).to_owned(), (*content).to_owned()))
            .collect(),
    }
}

fn stat(c: &str, path: &str) -> Op {
    Op::ArchiveStat {
        container: c.to_owned(),
        path: path.to_owned(),
    }
}

fn get(c: &str, path: &str, t: &str) -> Op {
    Op::ArchiveGet {
        container: c.to_owned(),
        path: path.to_owned(),
        stdio: ticket(t),
    }
}

fn put(c: &str, path: &str, t: &str, chown: Option<&str>) -> Op {
    Op::ArchivePut {
        container: c.to_owned(),
        path: path.to_owned(),
        stdio: ticket(t),
        no_overwrite_dir_non_dir: chown.is_some(),
        chown: chown.map(str::to_owned),
    }
}

fn export(c: &str, t: &str) -> Op {
    Op::Export {
        container: c.to_owned(),
        stdio: ticket(t),
    }
}

fn changes(c: &str, t: Option<&str>) -> Op {
    Op::Changes {
        container: c.to_owned(),
        stdio: t.map(ticket),
    }
}

#[test]
fn top_is_of_a_running_container_and_says_which_process_is_which_start_or_exec() {
    let mut agent = Agent::new(Fake::default());
    assert_eq!(code(ask(&mut agent, top("web"))), ErrorCode::NotFound);
    ask(&mut agent, prepare("web")).unwrap();
    let refused = ask(&mut agent, top("web")).unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert_eq!(refused.message, "container web is not running");
    let first = started(ask(&mut agent, start("web", "main")));
    let helper = started(ask(&mut agent, exec("web", "probe")));
    ask(&mut agent, prepare("other")).unwrap();
    started(ask(&mut agent, start("other", "other-main")));
    let Ok(Answer::Processes(all)) = ask(&mut agent, top("web")) else {
        panic!("processes")
    };
    let tickets: Vec<(u32, Option<&str>)> = all
        .iter()
        .map(|p| (p.pid, p.stdio.as_ref().map(|t| t.0.as_str())))
        .collect();
    assert_eq!(
        tickets,
        [
            // The first process is the start's; a child of it is nobody's.
            (first, Some("main")),
            (first + 1000, None),
            (first + 2000, None),
            // The agent's helper for the exec is not the exec (the real runtime does not even list it);
            // the program under it is; that program's child is not.
            (helper, None),
            (helper + 1000, Some("probe")),
            (helper + 2000, None),
        ]
    );
    assert_eq!(calls(&mut agent, "ops_top"), ["ops_top web"]);
    // A paused container's processes are still listed.
    ask(
        &mut agent,
        Op::Freeze {
            container: "web".into(),
        },
    )
    .unwrap();
    assert!(ask(&mut agent, top("web")).is_ok());
    // What the runtime refuses is the answer.
    agent.runtime().refuse.insert("ops_top");
    assert_eq!(code(ask(&mut agent, top("web"))), ErrorCode::Host);
}

#[test]
fn a_signal_goes_to_the_one_process_its_ticket_names() {
    let mut agent = Agent::new(Fake::default());
    assert_eq!(
        code(ask(&mut agent, signal_process("main", 15))),
        ErrorCode::NotFound
    );
    assert_eq!(
        code(ask(&mut agent, signal_process("../x", 15))),
        ErrorCode::Invalid
    );
    ask(&mut agent, prepare("web")).unwrap();
    let first = started(ask(&mut agent, start("web", "main")));
    let probe = started(ask(&mut agent, exec("web", "probe")));
    let other = started(ask(&mut agent, exec("web", "other")));
    ask(&mut agent, signal_process("probe", 9)).unwrap();
    ask(&mut agent, signal_process("main", 15)).unwrap();
    assert_eq!(
        calls(&mut agent, "ops_signal"),
        [
            format!("ops_signal web {probe} false 9"),
            format!("ops_signal web {first} true 15")
        ]
    );
    // Nothing went to the container as a whole, or to the other exec.
    assert!(calls(&mut agent, "signal").is_empty());
    // A paused container's process can still be signalled (a kill reaches a frozen process).
    ask(
        &mut agent,
        Op::Freeze {
            container: "web".into(),
        },
    )
    .unwrap();
    assert!(ask(&mut agent, signal_process("other", 9)).is_ok());
    // Once the process has ended, its ticket names nothing.
    agent.runtime().running.remove(&probe);
    assert!(gone(&mut agent, probe, ExitStatus::Signal(9)).is_some());
    let gone = ask(&mut agent, signal_process("probe", 9)).unwrap_err();
    assert_eq!(
        (gone.code, gone.message.as_str()),
        (ErrorCode::NotFound, "no process has that stream")
    );
    let _ = other;
}

#[test]
fn update_is_of_a_running_container_and_refuses_what_is_no_limit_by_name() {
    let mut agent = Agent::new(Fake::default());
    let limits = [("memory.max", "268435456"), ("cpu.max", "50000 100000")];
    assert_eq!(
        code(ask(&mut agent, update("web", &limits))),
        ErrorCode::NotFound
    );
    ask(&mut agent, prepare("web")).unwrap();
    // Not running: the engine keeps the limits and the next start carries them.
    assert_eq!(
        code(ask(&mut agent, update("web", &limits))),
        ErrorCode::Conflict
    );
    started(ask(&mut agent, start("web", "main")));
    assert_eq!(
        ask(&mut agent, update("web", &limits)).unwrap(),
        Answer::Updated(vec!["memory.max".into(), "cpu.max".into()])
    );
    // No limits at all is a plan too: everything goes back to its default.
    assert!(ask(&mut agent, update("web", &[])).is_ok());
    for file in [
        "cgroup.freeze",
        "cgroup.procs",
        "memory.reclaim",
        "../memory.max",
    ] {
        let refused = ask(
            &mut agent,
            update("web", &[("memory.max", "1"), (file, "1")]),
        )
        .unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unsupported, "{file}");
        assert!(
            refused
                .message
                .starts_with(&format!("{file} cannot be changed")),
            "{}",
            refused.message
        );
    }
    assert_eq!(
        calls(&mut agent, "ops_update"),
        ["ops_update web 2", "ops_update web 0"]
    );
    // Paused is running, as far as limits go.
    ask(
        &mut agent,
        Op::Freeze {
            container: "web".into(),
        },
    )
    .unwrap();
    assert!(ask(&mut agent, update("web", &limits)).is_ok());
}

#[test]
fn a_container_s_files_are_reached_whether_it_runs_or_not() {
    let mut agent = Agent::new(Fake::default());
    for op in [
        stat("web", "/etc"),
        get("web", "/etc", "g"),
        put("web", "/etc", "p", None),
        export("web", "e"),
        changes("web", None),
    ] {
        assert_eq!(code(ask(&mut agent, op)), ErrorCode::NotFound);
    }
    ask(&mut agent, prepare("web")).unwrap();
    // Prepared: there is no process, and the root is there.
    assert!(matches!(
        ask(&mut agent, stat("web", "/etc")),
        Ok(Answer::Path(_))
    ));
    assert!(matches!(
        ask(&mut agent, get("web", "/etc/.", "g1")),
        Ok(Answer::Path(_))
    ));
    let pid = started(ask(&mut agent, start("web", "main")));
    ask(&mut agent, put("web", "/srv", "p1", Some("app:staff"))).unwrap();
    ask(&mut agent, put("web", "srv/", "p2", None)).unwrap();
    // An empty user is no user.
    let mut unnamed = put("web", "/srv", "p3", None);
    if let Op::ArchivePut { chown, .. } = &mut unnamed {
        *chown = Some(String::new());
    }
    ask(&mut agent, unnamed).unwrap();
    ask(&mut agent, freeze("web", true)).unwrap();
    ask(&mut agent, export("web", "e1")).unwrap();
    assert_eq!(
        ask(&mut agent, changes("web", None)).unwrap(),
        Answer::Changes(Vec::new())
    );
    ask(&mut agent, freeze("web", false)).unwrap();
    agent.runtime().running.remove(&pid);
    gone(&mut agent, pid, ExitStatus::Code(0)).unwrap();
    // Exited: no process again.
    ask(&mut agent, stat("web", "/etc")).unwrap();
    ask(&mut agent, changes("web", Some("d1"))).unwrap();
    assert_eq!(
        calls(&mut agent, "ops_"),
        [
            "ops_stat web stopped /etc".to_owned(),
            "ops_get web stopped /etc/. g1".to_owned(),
            format!("ops_put web {pid} /srv p1 true Some(\"app:staff\")"),
            format!("ops_put web {pid} srv/ p2 false None"),
            format!("ops_put web {pid} /srv p3 false None"),
            "ops_export web e1".to_owned(),
            "ops_changes web ".to_owned(),
            "ops_stat web stopped /etc".to_owned(),
            "ops_changes web d1".to_owned(),
        ]
    );
    ask(
        &mut agent,
        Op::Release {
            container: "web".into(),
            volumes: Vec::new(),
        },
    )
    .unwrap();
    assert_eq!(
        code(ask(&mut agent, stat("web", "/etc"))),
        ErrorCode::NotFound
    );
}

#[test]
fn a_bad_path_or_a_ticket_in_use_is_refused_before_the_runtime_is_asked() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("web")).unwrap();
    started(ask(&mut agent, start("web", "main")));
    let empty = ask(&mut agent, stat("web", "")).unwrap_err();
    assert_eq!(
        (empty.code, empty.message.as_str()),
        (ErrorCode::Invalid, "path cannot be empty")
    );
    assert_eq!(
        code(ask(&mut agent, get("web", "", "g"))),
        ErrorCode::Invalid
    );
    assert_eq!(
        code(ask(&mut agent, put("web", "a\0b", "p", None))),
        ErrorCode::Invalid
    );
    // The ticket of a process that runs, and a ticket that is no ticket.
    for op in [
        get("web", "/etc", "main"),
        put("web", "/etc", "main", None),
        export("web", "main"),
        changes("web", Some("main")),
        get("web", "/etc", "no/ticket"),
        export("web", ""),
        changes("web", Some("..")),
    ] {
        assert_eq!(code(ask(&mut agent, op)), ErrorCode::Invalid);
    }
    assert!(calls(&mut agent, "ops_").is_empty());
}

fn any_op() -> impl Strategy<Value = Op> {
    let c = prop_oneof![Just("a"), Just("b"), Just("../x")];
    let t = prop_oneof![Just("t1"), Just("t2"), Just("t3"), Just("bad ticket")];
    let path = prop_oneof![Just("/etc"), Just(""), Just("../.."), Just("a/./b/")];
    let file = prop_oneof![Just("memory.max"), Just("cgroup.freeze"), Just("pids.max")];
    prop_oneof![
        c.clone().prop_map(prepare),
        (c.clone(), t.clone()).prop_map(|(c, t)| start(c, t)),
        (c.clone(), t.clone()).prop_map(|(c, t)| exec(c, t)),
        c.clone().prop_map(|container| Op::Freeze {
            container: container.to_owned()
        }),
        c.clone().prop_map(|container| Op::Release {
            container: container.to_owned(),
            volumes: Vec::new()
        }),
        c.clone().prop_map(top),
        (t.clone(), 0i32..65).prop_map(|(t, signal)| signal_process(t, signal)),
        (c.clone(), prop::collection::vec(file, 0..3)).prop_map(|(c, files)| update(
            c,
            &files.into_iter().map(|f| (f, "1")).collect::<Vec<_>>()
        )),
        (c.clone(), path.clone()).prop_map(|(c, path)| stat(c, path)),
        (c.clone(), path.clone(), t.clone()).prop_map(|(c, path, t)| get(c, path, t)),
        (c.clone(), path, t.clone(), any::<bool>()).prop_map(|(c, path, t, own)| put(
            c,
            path,
            t,
            own.then_some("app")
        )),
        (c.clone(), t.clone()).prop_map(|(c, t)| export(c, t)),
        (c, prop::option::of(t)).prop_map(|(c, t)| changes(c, t)),
    ]
}

proptest! {
    /// Whatever is asked in whatever order, with processes ending in between, the agent asks the runtime
    /// only what the fake's checks allow: processes and limits of running containers, files of held ones,
    /// signals to processes that are there.
    #[test]
    fn any_sequence_keeps_the_rules(ops in prop::collection::vec((any_op(), any::<bool>()), 0..40)) {
        let mut agent = Agent::new(Fake::default());
        for (op, end_one) in ops {
            let _ = ask(&mut agent, op);
            let running = agent.runtime().running.keys().next().copied();
            if let (true, Some(pid)) = (end_one, running) {
                end(&mut agent, pid, ExitStatus::Code(0));
            }
        }
    }
}

#[test]
fn listening_is_of_a_running_container_and_asks_by_its_first_process() {
    let mut agent = Agent::new(Fake::default());
    let listening = |c: &str| Op::Listening {
        container: c.to_owned(),
    };
    assert_eq!(code(ask(&mut agent, listening("web"))), ErrorCode::NotFound);
    ask(&mut agent, prepare("web")).unwrap();
    assert_eq!(code(ask(&mut agent, listening("web"))), ErrorCode::Conflict);
    let first = started(ask(&mut agent, start("web", "main")));
    let Ok(Answer::Listening(ports)) = ask(&mut agent, listening("web")) else {
        panic!("listening")
    };
    assert_eq!(ports, [80, 5432]);
    assert_eq!(
        calls(&mut agent, "ops_listening"),
        [format!("ops_listening {first}")]
    );
}

#[test]
fn listeners_are_of_a_running_container_and_ask_by_its_first_process() {
    let mut agent = Agent::new(Fake::default());
    let listeners = |c: &str| Op::Listeners {
        container: c.to_owned(),
    };
    assert_eq!(code(ask(&mut agent, listeners("web"))), ErrorCode::NotFound);
    ask(&mut agent, prepare("web")).unwrap();
    assert_eq!(code(ask(&mut agent, listeners("web"))), ErrorCode::Conflict);
    let first = started(ask(&mut agent, start("web", "main")));
    let Ok(Answer::Listeners(split)) = ask(&mut agent, listeners("web")) else {
        panic!("listeners")
    };
    assert_eq!((split.open, split.loopback), (vec![80], vec![5173]));
    assert_eq!(
        calls(&mut agent, "ops_listeners"),
        [format!("ops_listeners {first}")]
    );
}
