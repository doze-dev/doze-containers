//! The rules about the host's files: shares, the engine's socket, file events, and what a start is told.
#![allow(clippy::unwrap_used)]

use doze_containers_proto::guest::{Raised, ShareSpec};
use doze_runspec::{ContainerRequest, Mount};

use super::*;
use crate::binds::HostBind;
use crate::plan::tests::plan_of;

fn share(path: &str, name: &str, read_only: bool) -> Op {
    Op::ShareAdd(ShareSpec {
        host_path: path.to_owned(),
        tag: "binds".to_owned(),
        name: Some(name.to_owned()),
        read_only,
    })
}

fn start_with(c: &str, t: &str, binds: &[(&str, &str, bool)]) -> Op {
    let mounts = binds.iter().map(|(source, target, read_only)| Mount::Bind {
        source: (*source).to_owned(),
        target: (*target).to_owned(),
        read_only: *read_only,
        propagation: None,
    });
    let request = ContainerRequest {
        mounts: mounts.collect(),
        command: Some(vec!["sh".to_owned()]),
        ..ContainerRequest::default()
    };
    Op::Start {
        container: c.to_owned(),
        plan: Some(Box::new(plan_of(&request))),
        stop_signal: 15,
        stop_secs: 0,
        stdio: ticket(t),
    }
}

fn vm() -> Agent<Fake> {
    Agent::new(Fake {
        remote: true,
        ..Fake::default()
    })
}

#[test]
fn in_a_vm_a_bind_source_is_in_a_share_or_refused_by_name() {
    let mut agent = vm();
    ask(&mut agent, prepare("a")).unwrap();
    // Nothing shared: every host path is refused, the guest's own among them.
    for path in ["/Users/me/app", "/proc", "/data/volumes", "/"] {
        let fault = ask(&mut agent, start_with("a", "t1", &[(path, "/m", false)])).unwrap_err();
        assert_eq!(fault.code, ErrorCode::Invalid, "{path}");
        assert!(fault.message.contains(&format!(
            "bind source path {path} is not in a directory the host shares"
        )));
        assert_eq!(fault.exit_code, Some(125));
    }
    assert!(
        !agent
            .runtime()
            .calls
            .iter()
            .any(|call| call.starts_with("start"))
    );
    ask(&mut agent, share("/Users/me/app", "s1", false)).unwrap();
    ask(
        &mut agent,
        start_with(
            "a",
            "t1",
            &[
                ("/Users/me/app/src", "/src", true),
                ("/Users/me/app", "/app", false),
            ],
        ),
    )
    .unwrap();
    let told = agent.runtime().host_binds.get("a").unwrap().clone();
    assert_eq!(
        told.binds.get("/src"),
        Some(&HostBind::Shared {
            root: "binds/s1".into(),
            relative: "src".into(),
            host: "/Users/me/app/src".into()
        })
    );
    assert!(
        matches!(told.binds.get("/app"), Some(HostBind::Shared { relative, .. }) if relative.is_empty())
    );
}

#[test]
fn on_a_linux_host_a_bind_source_is_the_agents_own_path() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("a")).unwrap();
    ask(
        &mut agent,
        start_with("a", "t1", &[("/srv/data", "/m", false)]),
    )
    .unwrap();
    assert!(
        agent
            .runtime()
            .host_binds
            .get("a")
            .unwrap()
            .binds
            .is_empty()
    );
}

#[test]
fn a_read_only_share_gives_read_only_binds_only() {
    let mut agent = vm();
    ask(&mut agent, prepare("a")).unwrap();
    ask(&mut agent, share("/Users/me/keys", "s1", true)).unwrap();
    let fault = ask(
        &mut agent,
        start_with("a", "t1", &[("/Users/me/keys", "/k", false)]),
    )
    .unwrap_err();
    assert!(fault.message.contains("shares read-only"), "{fault:?}");
    ask(
        &mut agent,
        start_with("a", "t1", &[("/Users/me/keys", "/k", true)]),
    )
    .unwrap();
}

/// The folder is made again while one container runs from the old one: another start binds from the new one.
#[test]
fn a_share_in_use_takes_a_new_name_for_the_next_start() {
    let mut agent = vm();
    for c in ["a", "b"] {
        ask(&mut agent, prepare(c)).unwrap();
    }
    let binds = [("/Users/me/app", "/app", false)];
    ask(&mut agent, share("/Users/me/app", "s1", false)).unwrap();
    ask(&mut agent, start_with("a", "t1", &binds)).unwrap();
    ask(&mut agent, share("/Users/me/app", "s2", false)).unwrap();
    ask(&mut agent, start_with("b", "t2", &binds)).unwrap();
    let told = agent.runtime().host_binds.get("b").unwrap().clone();
    assert!(
        matches!(told.binds.get("/app"), Some(HostBind::Shared { root, .. }) if root == "binds/s2"),
        "{told:?}"
    );
    let Ok(Answer::Shares(listed)) = ask(&mut agent, Op::ShareList) else {
        panic!()
    };
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].used_by, ["a", "b"]);
}

#[test]
fn a_share_in_use_is_not_removed_and_the_list_says_who() {
    let mut agent = vm();
    ask(&mut agent, prepare("a")).unwrap();
    ask(&mut agent, share("/Users/me/app", "s1", false)).unwrap();
    ask(&mut agent, share("/Users/me/other", "s2", false)).unwrap();
    assert_eq!(
        code(ask(&mut agent, share("/Users/me/app", "s1", false))),
        ErrorCode::Unchanged
    );
    assert_eq!(
        code(ask(&mut agent, share("/Users/me/third", "s1", false))),
        ErrorCode::Conflict
    );
    let pid = started(ask(
        &mut agent,
        start_with("a", "t1", &[("/Users/me/app/x", "/x", false)]),
    ));
    let Ok(Answer::Shares(listed)) = ask(&mut agent, Op::ShareList) else {
        panic!()
    };
    let users: Vec<_> = listed
        .iter()
        .map(|s| (s.spec.host_path.as_str(), s.used_by.clone()))
        .collect();
    assert_eq!(
        users,
        [
            ("/Users/me/app", vec!["a".to_owned()]),
            ("/Users/me/other", vec![])
        ]
    );
    let remove = |agent: &mut Agent<Fake>, path: &str| {
        ask(
            agent,
            Op::ShareRemove {
                host_path: path.to_owned(),
            },
        )
    };
    let fault = remove(&mut agent, "/Users/me/app").unwrap_err();
    assert_eq!(fault.code, ErrorCode::Conflict);
    assert!(fault.message.contains("in use - [a]"));
    remove(&mut agent, "/Users/me/other").unwrap();
    assert_eq!(
        code(remove(&mut agent, "/Users/me/other")),
        ErrorCode::NotFound
    );
    // One that has ended has no mount of it left.
    agent.runtime().running.remove(&pid);
    gone(&mut agent, pid, crate::runtime::ExitStatus::Code(0));
    remove(&mut agent, "/Users/me/app").unwrap();
    ask(&mut agent, release("a")).unwrap();
    // A share the runtime could not mount is not held.
    agent.runtime().refuse.insert("share_add");
    assert_eq!(
        code(ask(&mut agent, share("/Users/me/app", "s1", false))),
        ErrorCode::Host
    );
    agent.runtime().refuse.clear();
    let fault = ask(
        &mut agent,
        start_with("a2", "t2", &[("/Users/me/app", "/x", false)]),
    );
    assert_eq!(code(fault), ErrorCode::NotFound);
}

#[test]
fn the_engines_socket_is_not_looked_for_in_a_share() {
    let mut agent = vm();
    ask(&mut agent, prepare("a")).unwrap();
    let paths = vec!["/var/run/docker.sock".to_owned()];
    ask(&mut agent, Op::EngineSockets { paths }).unwrap();
    ask(
        &mut agent,
        start_with(
            "a",
            "t1",
            &[("/var/run/docker.sock", "/run/docker.sock", false)],
        ),
    )
    .unwrap();
    let told = agent.runtime().host_binds.get("a").unwrap().clone();
    assert_eq!(
        told.binds.get("/run/docker.sock"),
        Some(&HostBind::Socket {
            path: "/var/run/docker.sock".into()
        })
    );
    let bad = Op::EngineSockets {
        paths: vec!["relative.sock".into()],
    };
    assert_eq!(code(ask(&mut agent, bad)), ErrorCode::Invalid);
}

#[test]
fn file_events_are_found_in_their_shares() {
    let mut agent = vm();
    ask(&mut agent, share("/Users/me/app", "s1", false)).unwrap();
    let paths = vec!["/Users/me/app/src/a.js".to_owned(), "/etc/hosts".to_owned()];
    let answer = ask(&mut agent, Op::FileEvents { paths }).unwrap();
    assert_eq!(
        answer,
        Answer::Raised(Raised {
            files: 1,
            directories: 0,
            skipped: 1
        })
    );
    let call = agent.runtime().calls.last().unwrap().clone();
    assert_eq!(call, r#"touch [Some(("binds/s1", "src/a.js")), None]"#);
}

fn release(c: &str) -> Op {
    Op::Release {
        container: c.to_owned(),
        volumes: Vec::new(),
    }
}

#[test]
fn engine_ports_are_for_a_running_container_and_name_each_port_once() {
    use doze_containers_proto::guest::EnginePort;
    let port = |port: u16, name: &str| EnginePort {
        port,
        name: name.to_owned(),
    };
    let ports = |container: &str, ports: Vec<EnginePort>| Op::EnginePorts {
        container: container.to_owned(),
        ports,
    };
    let mut agent = vm();
    let early = ask(&mut agent, ports("b", vec![port(5000, "registry")]));
    assert_eq!(code(early), ErrorCode::NotFound);
    ask(&mut agent, prepare("b")).unwrap();
    ask(&mut agent, start_with("b", "t1", &[])).unwrap();
    ask(&mut agent, ports("b", vec![port(5000, "registry")])).unwrap();
    let call = agent.runtime().calls.last().unwrap().clone();
    assert_eq!(call, "ports b:5000=registry");
    for bad in [
        vec![port(0, "registry")],
        vec![port(5000, "")],
        vec![port(5000, "a/b")],
        vec![port(5000, "a"), port(5000, "b")],
    ] {
        assert_eq!(code(ask(&mut agent, ports("b", bad))), ErrorCode::Invalid);
    }
    // An empty list is how the engine closes them.
    ask(&mut agent, ports("b", Vec::new())).unwrap();
    assert_eq!(agent.runtime().calls.last().unwrap(), "ports b:");
}
