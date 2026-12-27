//! The agent's rules about networks, over the fake runtime.

use crate::runtime::ExitStatus;
use doze_containers_proto::ErrorCode;
use doze_containers_proto::guest::{Answer, NetworkSpec, Op};
use doze_runspec::net::{Interface, Mac, NetPlan};

use super::*;

fn spec(name: &str, bridge: &str) -> NetworkSpec {
    NetworkSpec {
        name: name.into(),
        bridge: bridge.into(),
        addresses: vec!["172.18.0.1/16".parse().unwrap()],
        mtu: 1500,
        inter_container: true,
    }
}

fn interface(name: &str, network: &str, bridge: &str) -> Interface {
    Interface {
        name: name.into(),
        network: network.into(),
        bridge: bridge.into(),
        mac: Mac([2, 0, 0, 0, 0, 1]),
        mtu: 1500,
        addresses: vec!["172.18.0.2/16".parse().unwrap()],
    }
}

fn start_on(c: &str, t: &str, interfaces: Vec<Interface>) -> Op {
    let net = NetPlan {
        interfaces,
        ..NetPlan::default()
    };
    Op::Start {
        container: c.to_owned(),
        plan: Some(Box::new(plan(&["sh"]).with_net(net))),
        stop_signal: 15,
        stop_secs: 0,
        stdio: ticket(t),
    }
}

fn connect(c: &str, interface: Interface) -> Op {
    Op::NetworkConnect {
        container: c.into(),
        interface,
        routes: vec![],
        hosts: None,
        resolv_conf: None,
    }
}

fn endpoints(agent: &mut Agent<Fake>, network: &str) -> Vec<(String, String)> {
    let Ok(Answer::Networks(all)) = ask(agent, Op::NetworkList) else {
        panic!()
    };
    all.into_iter()
        .find(|n| n.spec.name == network)
        .unwrap()
        .endpoints
}

#[test]
fn a_network_is_made_once_and_its_names_are_checked() {
    let mut agent = Agent::new(Fake::default());
    assert!(ask(&mut agent, Op::NetworkCreate(spec("front", "br-front"))).is_ok());
    assert_eq!(
        code(ask(
            &mut agent,
            Op::NetworkCreate(spec("front", "br-front"))
        )),
        ErrorCode::Unchanged
    );
    let mut other = spec("front", "br-front");
    other.mtu = 1400;
    assert_eq!(
        code(ask(&mut agent, Op::NetworkCreate(other))),
        ErrorCode::Conflict,
        "the same name, other settings"
    );
    assert_eq!(
        code(ask(&mut agent, Op::NetworkCreate(spec("back", "br-front")))),
        ErrorCode::Conflict,
        "the bridge is taken"
    );
    for bad in ["", "sixteen-letters-x", "../x", "a/b", ".", "-x", "a b"] {
        assert_eq!(
            code(ask(&mut agent, Op::NetworkCreate(spec("n", bad)))),
            ErrorCode::Invalid,
            "{bad:?}"
        );
    }
    assert_eq!(
        code(ask(&mut agent, Op::NetworkCreate(spec("", "br0")))),
        ErrorCode::Invalid
    );
    assert_eq!(
        agent
            .runtime()
            .calls
            .iter()
            .filter(|c| c.starts_with("net_create"))
            .count(),
        1,
        "the runtime made one bridge"
    );
    assert_eq!(
        code(ask(
            &mut agent,
            Op::NetworkRemove {
                name: "nope".into()
            }
        )),
        ErrorCode::NotFound
    );
    assert!(
        ask(
            &mut agent,
            Op::NetworkRemove {
                name: "front".into()
            }
        )
        .is_ok()
    );
    assert!(
        ask(&mut agent, Op::NetworkCreate(spec("back", "br-front"))).is_ok(),
        "the bridge's name is free again"
    );
}

#[test]
fn a_start_needs_its_networks_and_holds_them_until_the_container_ends() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("web")).unwrap();
    let on_front = || vec![interface("eth0", "front", "br-front")];
    assert_eq!(
        code(ask(&mut agent, start_on("web", "t1", on_front()))),
        ErrorCode::NotFound,
        "no such network"
    );
    ask(&mut agent, Op::NetworkCreate(spec("front", "br-front"))).unwrap();
    let wrong_bridge = vec![interface("eth0", "front", "br-other")];
    assert_eq!(
        code(ask(&mut agent, start_on("web", "t1", wrong_bridge))),
        ErrorCode::Invalid
    );
    let twice = vec![
        interface("eth0", "front", "br-front"),
        interface("eth0", "front", "br-front"),
    ];
    assert_eq!(
        code(ask(&mut agent, start_on("web", "t1", twice))),
        ErrorCode::Invalid
    );
    let bad_name = vec![interface("../eth0", "front", "br-front")];
    assert_eq!(
        code(ask(&mut agent, start_on("web", "t1", bad_name))),
        ErrorCode::Invalid
    );
    assert!(
        !agent.runtime().calls.iter().any(|c| c.starts_with("start")),
        "nothing was started for a plan that cannot be"
    );
    let pid = started(ask(&mut agent, start_on("web", "t1", on_front())));
    assert_eq!(
        endpoints(&mut agent, "front"),
        vec![("web".to_owned(), "eth0".to_owned())]
    );
    let refused = ask(
        &mut agent,
        Op::NetworkRemove {
            name: "front".into(),
        },
    )
    .unwrap_err();
    assert_eq!(
        (refused.code, refused.message.as_str()),
        (
            ErrorCode::Conflict,
            "network front has active endpoints - [web]"
        )
    );
    // The container's end is the end of its interfaces: the namespace went with the process.
    gone(&mut agent, pid, ExitStatus::Code(0));
    assert!(endpoints(&mut agent, "front").is_empty());
    assert!(
        ask(
            &mut agent,
            Op::NetworkRemove {
                name: "front".into()
            }
        )
        .is_ok()
    );
}

#[test]
fn a_running_container_is_connected_and_disconnected() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, Op::NetworkCreate(spec("front", "br-front"))).unwrap();
    ask(&mut agent, Op::NetworkCreate(spec("back", "br-back"))).unwrap();
    ask(&mut agent, prepare("web")).unwrap();
    let eth1 = || interface("eth1", "back", "br-back");
    assert_eq!(
        code(ask(&mut agent, connect("web", eth1()))),
        ErrorCode::Conflict,
        "not running"
    );
    assert_eq!(
        code(ask(&mut agent, connect("nope", eth1()))),
        ErrorCode::NotFound
    );
    started(ask(
        &mut agent,
        start_on("web", "t1", vec![interface("eth0", "front", "br-front")]),
    ));
    assert!(ask(&mut agent, connect("web", eth1())).is_ok());
    assert_eq!(
        code(ask(&mut agent, connect("web", eth1()))),
        ErrorCode::Conflict,
        "eth1 is there already"
    );
    assert_eq!(
        code(ask(
            &mut agent,
            connect("web", interface("eth2", "nope", "br-x"))
        )),
        ErrorCode::NotFound
    );
    assert_eq!(
        endpoints(&mut agent, "back"),
        vec![("web".to_owned(), "eth1".to_owned())]
    );
    let disconnect = |interface: &str| Op::NetworkDisconnect {
        container: "web".into(),
        interface: interface.into(),
        routes: vec![],
        hosts: None,
        resolv_conf: None,
    };
    assert_eq!(
        code(ask(&mut agent, disconnect("eth7"))),
        ErrorCode::NotFound
    );
    assert!(ask(&mut agent, disconnect("eth1")).is_ok());
    assert!(endpoints(&mut agent, "back").is_empty());
    assert!(
        ask(
            &mut agent,
            Op::NetworkRemove {
                name: "back".into()
            }
        )
        .is_ok()
    );
    let calls = &agent.runtime().calls;
    assert!(
        calls.contains(&"net_connect web eth1".to_owned())
            && calls.contains(&"net_disconnect web eth1".to_owned())
    );
}

#[test]
fn views_dials_and_the_firewall_go_to_the_runtime_for_running_containers_only() {
    let mut agent = Agent::new(Fake::default());
    ask(&mut agent, prepare("web")).unwrap();
    let view = || Op::DnsReplace {
        container: "web".into(),
        view: doze_runspec::net::DnsView::default(),
    };
    let dial = |t: &str| Op::Dial {
        container: "web".into(),
        port: 80,
        address: None,
        stdio: ticket(t),
        protocol: None,
        wait_ms: 0,
    };
    assert_eq!(code(ask(&mut agent, view())), ErrorCode::Conflict);
    assert_eq!(code(ask(&mut agent, dial("d1"))), ErrorCode::Conflict);
    started(ask(&mut agent, start("web", "t1")));
    assert!(ask(&mut agent, view()).is_ok() && ask(&mut agent, dial("d1")).is_ok());
    assert_eq!(
        code(ask(&mut agent, dial("t1"))),
        ErrorCode::Invalid,
        "a process has that ticket"
    );
    assert!(
        ask(
            &mut agent,
            Op::Firewall {
                policy: doze_runspec::net::Policy::default()
            }
        )
        .is_ok()
    );
    assert!(matches!(ask(&mut agent, Op::Uplink), Ok(Answer::Uplink(_))));
    let calls = &agent.runtime().calls;
    for wanted in [
        "net_dns web",
        "net_dial web 80",
        "net_firewall 0",
        "net_uplink ",
    ] {
        assert!(
            calls.contains(&wanted.to_owned()),
            "{wanted:?} in {calls:?}"
        );
    }
}
