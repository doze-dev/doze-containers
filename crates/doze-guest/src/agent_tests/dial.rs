//! `dial`'s rule for what the connection carries: TCP unless the request says UDP, and nothing else.

use doze_containers_proto::ErrorCode;
use doze_containers_proto::guest::Op;

use super::*;
use crate::runtime::Carries;

fn dial(port: u16, t: &str, protocol: Option<&str>) -> Op {
    Op::Dial {
        container: "web".into(),
        port,
        address: None,
        stdio: ticket(t),
        protocol: protocol.map(str::to_owned),
        wait_ms: 0,
    }
}

#[test]
fn the_protocol_is_tcp_when_absent_and_only_tcp_or_udp_when_named() {
    assert_eq!(Carries::named(None), Some(Carries::Tcp));
    assert_eq!(Carries::named(Some("tcp")), Some(Carries::Tcp));
    assert_eq!(Carries::named(Some("udp")), Some(Carries::Udp));
    for unknown in ["", "UDP", "Tcp", "sctp", "udp ", "udplite", "icmp"] {
        assert_eq!(Carries::named(Some(unknown)), None, "{unknown:?}");
    }
    assert_eq!(Carries::default(), Carries::Tcp);
}

#[test]
fn a_line_without_the_field_is_a_tcp_dial_and_one_with_udp_reaches_the_runtime_as_udp() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("web")).unwrap();
    started(ask(&mut agent, start("web", "t1")));
    // As an engine that has never heard of the field writes it.
    let old: doze_containers_proto::guest::Request = doze_containers_proto::wire::decode(
        br#"{"id":1,"op":"dial","container":"web","port":80,"stdio":"d1"}"#,
    )
    .unwrap();
    assert!(ask(&mut agent, old.op).is_ok());
    assert!(ask(&mut agent, dial(81, "d2", Some("tcp"))).is_ok());
    assert!(ask(&mut agent, dial(53, "d3", Some("udp"))).is_ok());
    let calls: Vec<&String> = agent
        .runtime()
        .calls
        .iter()
        .filter(|c| c.starts_with("net_dial"))
        .collect();
    assert_eq!(
        calls,
        ["net_dial web 80", "net_dial web 81", "net_dial web 53 udp"]
    );
}

#[test]
fn an_unknown_protocol_is_refused_by_name_before_anything_else_is_looked_at() {
    let mut agent = Agent::new(Fake::default());
    // Not even a container that does not exist is reported first: the request itself is wrong.
    for unknown in ["sctp", "UDP", ""] {
        let refused = ask(&mut agent, dial(53, "d1", Some(unknown))).unwrap_err();
        assert_eq!(refused.code, ErrorCode::Invalid);
        assert!(
            refused.message.contains(&format!("{unknown:?}"))
                && refused.message.contains("tcp or udp"),
            "{}",
            refused.message
        );
    }
    ask(&mut agent, prepare("web")).unwrap();
    started(ask(&mut agent, start("web", "t1")));
    assert_eq!(
        code(ask(&mut agent, dial(53, "d1", Some("sctp")))),
        ErrorCode::Invalid
    );
    assert!(
        !agent
            .runtime()
            .calls
            .iter()
            .any(|c| c.starts_with("net_dial")),
        "the runtime was not asked"
    );
}

#[test]
fn a_udp_dial_has_the_rules_of_any_dial() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("web")).unwrap();
    assert_eq!(
        code(ask(&mut agent, dial(53, "d1", Some("udp")))),
        ErrorCode::Conflict,
        "the container is not running"
    );
    started(ask(&mut agent, start("web", "t1")));
    assert_eq!(
        code(ask(&mut agent, dial(53, "t1", Some("udp")))),
        ErrorCode::Invalid,
        "a process has that ticket"
    );
}

#[test]
fn a_wait_turns_a_dial_into_one_that_waits_for_the_port() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("c")).unwrap();
    started(ask(&mut agent, start("c", "t1")));
    let dial = |t: &str, protocol: Option<&str>, wait_ms: u64| Op::Dial {
        container: "c".into(),
        port: 80,
        address: None,
        stdio: ticket(t),
        protocol: protocol.map(str::to_owned),
        wait_ms,
    };
    assert!(ask(&mut agent, dial("d1", None, 2000)).is_ok());
    assert!(ask(&mut agent, dial("d2", Some("udp"), 2000)).is_ok());
    assert!(ask(&mut agent, dial("d3", Some("tcp"), 0)).is_ok());
    let seen = agent.runtime().carried.clone();
    let pid = *agent.runtime().running.keys().next().unwrap();
    assert_eq!(
        seen,
        vec![
            Carries::TcpWithin(2000),
            Carries::UdpWithin(2000, pid),
            Carries::Tcp
        ]
    );
}
