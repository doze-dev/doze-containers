//! Networking and published ports against the fake guest: what the agent is told and when, and a connection to a
//! published port carried to a container, awake or asleep.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;

use doze_containers_proto::ErrorCode;
use doze_containers_proto::control::Sleep;
use doze_fs::sim::SimFs;
use doze_runspec::net::NetworkRequest;
use doze_runspec::{ContainerRequest, NetworkMode, parse_port_spec};

use crate::engine::{CreateSpec, Engine};
use crate::testkit::{IMAGE, World, config, engine, eventually};

fn up() -> (SimFs, Arc<World>, Arc<Engine<SimFs>>) {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    (fs, world, engine)
}

fn calls(world: &World, name: &str) -> usize {
    world
        .state
        .lock()
        .unwrap()
        .calls
        .iter()
        .filter(|c| *c == name)
        .count()
}

fn on(
    engine: &Arc<Engine<SimFs>>,
    name: &str,
    network: NetworkMode,
    ports: &str,
    sleep: Sleep,
) -> String {
    let ports = if ports.is_empty() {
        Vec::new()
    } else {
        parse_port_spec(ports).unwrap()
    };
    let request = ContainerRequest {
        network_mode: network,
        ports,
        ..ContainerRequest::default()
    };
    let spec = CreateSpec {
        name: Some(name.into()),
        image: IMAGE.into(),
        request,
        sleep,
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    id
}

#[test]
fn a_container_gets_an_address_and_the_agent_is_told_only_what_changed() {
    let (_, world, engine) = up();
    let network = engine
        .network_create(NetworkRequest {
            name: "app".into(),
            ..NetworkRequest::default()
        })
        .unwrap();
    assert_eq!(network.id.len(), 64);
    assert_eq!(
        world.state.lock().unwrap().boots,
        0,
        "making a network does not wake the VM"
    );
    let a = on(
        &engine,
        "aa",
        NetworkMode::Named("app".into()),
        "",
        Sleep::Default,
    );
    assert_eq!(
        world.state.lock().unwrap().networks,
        vec!["app".to_owned()],
        "the bridge is made when a container needs it"
    );
    let firewalls = calls(&world, "firewall");
    assert_eq!(firewalls, 1, "the first policy is sent");
    let b = on(
        &engine,
        "bb",
        NetworkMode::Named("app".into()),
        "",
        Sleep::Default,
    );
    assert_eq!(calls(&world, "network-create"), 1, "and made once");
    assert_eq!(
        calls(&world, "firewall"),
        firewalls,
        "a second container without ports changes no rule"
    );
    assert!(
        calls(&world, "dns-replace") >= 1,
        "the first container is told the second's name"
    );
    assert_ne!(engine.net_of(&a).0[0].ipv4, engine.net_of(&b).0[0].ipv4);
    assert_eq!(
        engine.network_remove("app").unwrap_err().code,
        ErrorCode::Conflict,
        "a network in use stays"
    );
    world.exit(&a, 0);
    world.exit(&b, 0);
    eventually("the addresses are given back", || {
        engine.net_of(&a).0.is_empty() && engine.net_of(&b).0.is_empty()
    });
    engine.network_remove("app").unwrap();
    assert!(
        world.state.lock().unwrap().networks.is_empty(),
        "and its bridge goes with it"
    );
    assert_eq!(
        engine.network_remove("bridge").unwrap_err().code,
        ErrorCode::Invalid
    );
}

#[test]
fn networks_survive_a_power_cut_and_endpoints_do_not_outlive_the_vm() {
    let (fs, _world, engine) = up();
    engine
        .network_create(NetworkRequest {
            name: "kept".into(),
            ..NetworkRequest::default()
        })
        .unwrap();
    let id = on(
        &engine,
        "cc",
        NetworkMode::Named("kept".into()),
        "",
        Sleep::Default,
    );
    assert_eq!(engine.net_of(&id).0.len(), 1);
    let cut = doze_fs::sim::Cut {
        data: doze_fs::sim::DataCut::Zero,
        names: doze_fs::sim::NameCut::Random,
        seed: 7,
    };
    let again = crate::testkit::engine(&fs.power_cut(cut), &Arc::new(World::default()), config());
    again.resume();
    assert!(
        again.network_list().iter().any(|(n, ..)| n.name == "kept"),
        "a network that was acknowledged is there"
    );
    assert!(
        again.net_of(&id).0.is_empty(),
        "nothing has an address when no VM runs"
    );
}

/// "ping" to a published port, and its answer to the end. A refused connection is an `Err`; an answer that does not
/// end within 10 s fails the test (the read is bounded: it must not wait for ever).
fn ask(port: u16) -> std::io::Result<Vec<u8>> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    read_answer(&mut stream, port)
}

fn read_answer(stream: &mut TcpStream, port: u16) -> std::io::Result<Vec<u8>> {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(std::time::Duration::from_secs(10)))?;
    stream.write_all(b"ping")?;
    let mut answer = Vec::new();
    match stream.read_to_end(&mut answer) {
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) =>
        {
            panic!("the answer on port {port} did not end within 10 s (got {answer:?})")
        }
        other => other.map(|_| answer),
    }
}

/// The tests that listen on ports of this Mac run one at a time: a port one test found free may be taken by
/// another before it is bound.
static PORTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A port free on every address, below the ephemeral ranges (macOS 49152-65535, Linux 32768-60999): a port the
/// kernel handed to `bind(0)` was taken now and then, before the engine bound it, by another test's listener or
/// outgoing connection, which the kernel takes from the same range ("address already in use", 1 run in 30 with
/// 32 test threads).
fn free_port() -> u16 {
    use std::hash::BuildHasher;
    let seed = std::collections::hash_map::RandomState::new();
    for n in 0u64..1000 {
        let port = 20_000 + u16::try_from(seed.hash_one(n) % 12_000).unwrap();
        let free = std::net::TcpListener::bind(("0.0.0.0", port)).is_ok()
            && std::net::TcpListener::bind(("::", port)).is_ok()
            && std::net::UdpSocket::bind(("0.0.0.0", port)).is_ok();
        if free {
            return port;
        }
    }
    panic!("no free port in 20000-32000");
}

#[test]
fn a_published_port_is_carried_to_the_container_and_given_back_when_it_exits() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    let port = free_port();
    let id = on(
        &engine,
        "web",
        NetworkMode::Bridge,
        &format!("127.0.0.1:{port}:80"),
        Sleep::Default,
    );
    assert_eq!(engine.net_of(&id).1[0].host_port, port);
    assert_eq!(ask(port).unwrap(), b"pong");
    assert_eq!(calls(&world, "dial"), 1);
    world.exit(&id, 0);
    eventually("the listener is closed", || ask(port).is_err());
    // The relay's thread counts as a use of the daemon (`busy`) until it has returned, a moment after the
    // client has seen the connection end.
    eventually(
        "the last relay has finished and the daemon may exit",
        || engine.may_exit(),
    );
}

#[test]
fn a_port_held_by_another_process_refuses_the_start_and_leaves_nothing() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    let holder = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = holder.local_addr().unwrap().port();
    let ports = parse_port_spec(&format!("127.0.0.1:{port}:80")).unwrap();
    let request = ContainerRequest {
        ports,
        ..ContainerRequest::default()
    };
    let spec = CreateSpec {
        name: Some("late".into()),
        image: IMAGE.into(),
        request,
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    let refused = engine.start(&id).unwrap_err();
    assert!(
        refused.message.contains("address already in use"),
        "{}",
        refused.message
    );
    assert!(
        world.running().is_empty()
            && engine.net_of(&id).0.is_empty()
            && engine.net_of(&id).1.is_empty()
    );
}

#[test]
fn a_connection_to_a_sleeping_container_wakes_it_on_the_same_port() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    let port = free_port();
    let id = on(
        &engine,
        "svc",
        NetworkMode::Bridge,
        &format!("127.0.0.1:{port}:80"),
        Sleep::After(0),
    );
    eventually("it is put to sleep", || {
        engine.inspect(&id).unwrap().asleep && world.running().is_empty()
    });
    assert!(
        !engine.may_exit(),
        "a listener for a sleeping container keeps the daemon"
    );
    assert_eq!(
        ask(port).unwrap(),
        b"pong",
        "the connection woke it and was carried"
    );
    engine.remove(&id, true, true).unwrap();
    eventually("the listener goes with the container", || {
        ask(port).is_err()
    });
}

#[test]
fn a_wake_is_an_event_with_its_cause_and_the_wire_line_is_held() {
    let (_, _world, engine) = up();
    let (_, live) = engine.subscribe(None);
    engine.because("a connection to published port 8080 of web");
    engine.agent().unwrap();
    let wake = std::iter::from_fn(|| live.recv_timeout(std::time::Duration::from_secs(5)).ok())
        .find(|h| matches!(h.what, crate::state::What::Wake { .. }))
        .expect("a wake event");
    let docker = wake.docker.clone().unwrap();
    assert_eq!(
        (docker.kind.as_str(), docker.action.as_str()),
        ("daemon", "wake")
    );
    assert_eq!(
        docker.attributes["cause"],
        "a connection to published port 8080 of web"
    );
    assert!(
        engine.engine_view().wakes_in_ms.is_some(),
        "the wake joined this machine's record"
    );
    // The control protocol's line for it, byte for byte.
    let event = doze_containers_proto::control::Event {
        seq: 7,
        at_ms: 1000,
        kind: doze_containers_proto::control::EventKind::Wake {
            cause: "docker: POST /containers/create".into(),
            took_ms: 612,
            stages: vec![("kernel booted, agent ready".into(), 258)],
        },
    };
    assert_eq!(
        serde_json::to_string(&event).unwrap(),
        r#"{"seq":7,"at_ms":1000,"event":"wake","cause":"docker: POST /containers/create","took_ms":612,"stages":[["kernel booted, agent ready",258]]}"#
    );
}

#[test]
fn a_published_udp_port_carries_datagrams_both_ways_for_each_client() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    let port = free_port();
    let id = on(
        &engine,
        "dns",
        NetworkMode::Bridge,
        &format!("127.0.0.1:{port}:53/udp"),
        Sleep::Default,
    );
    let ask = |client: &std::net::UdpSocket, what: &[u8]| {
        client.send_to(what, ("127.0.0.1", port)).unwrap();
        let mut buf = [0u8; 2048];
        let (n, _) = client.recv_from(&mut buf).unwrap();
        buf[..n].to_vec()
    };
    let (a, b) = (
        std::net::UdpSocket::bind("127.0.0.1:0").unwrap(),
        std::net::UdpSocket::bind("127.0.0.1:0").unwrap(),
    );
    for client in [&a, &b] {
        client
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
    }
    assert_eq!(ask(&a, b"one"), b"echo:one");
    assert_eq!(ask(&a, &[7u8; 1200]).len(), 1205, "a datagram stays whole");
    assert_eq!(ask(&b, b"two"), b"echo:two");
    assert_eq!(
        calls(&world, "dial"),
        2,
        "one guest socket for each client address"
    );
    world.exit(&id, 0);
    eventually("the port is given back", || {
        std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok()
    });
}

#[test]
fn a_port_published_on_every_address_answers_on_ipv6_too() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, _world, engine) = up();
    let port = free_port();
    let id = on(
        &engine,
        "web6",
        NetworkMode::Bridge,
        &format!("{port}:80"),
        Sleep::Default,
    );
    let published: Vec<_> = engine.net_of(&id).1.iter().map(|p| p.host_ip).collect();
    assert!(
        published.iter().any(std::net::IpAddr::is_ipv6),
        "Docker publishes :: beside 0.0.0.0: {published:?}"
    );
    let mut stream = TcpStream::connect(("::1", port)).unwrap();
    assert_eq!(read_answer(&mut stream, port).unwrap(), b"pong");
    assert_eq!(ask(port).unwrap(), b"pong", "and on IPv4");
}

/// A restart of a container with a published port binds the port again at once: its listener must be gone first.
/// (`docker restart -t 2` failed 9 times in 20 with "failed to bind host port": the old listener's thread had not
/// let its socket go yet.)
/// Whether the firewall policy the agent holds publishes `port` of `id`: what the agent's dial port connects to,
/// and its DNAT.
fn policy_publishes(world: &World, id: &str, port: u16) -> bool {
    world
        .state
        .lock()
        .unwrap()
        .firewall
        .as_ref()
        .is_some_and(|p| {
            p.published
                .iter()
                .any(|b| b.container == id && b.container_port == port)
        })
}

#[test]
fn a_restarted_container_stays_published_in_the_agents_policy_fifty_times() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    // A policy takes the agent a moment to apply, as it does in the VM (nftables): a send in flight is seen.
    world.state.lock().unwrap().firewall_ms = 20;
    let port = free_port();
    let id = on(
        &engine,
        "policy",
        NetworkMode::Bridge,
        &format!("{port}:80"),
        Sleep::Default,
    );
    assert!(policy_publishes(&world, &id, 80));
    for n in 0..50 {
        engine
            .restart(&id, Some(0))
            .unwrap_or_else(|f| panic!("restart {n}: {}", f.message));
        // The old process's exit may still be being handled: it must not take the new run's ports away.
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(
            policy_publishes(&world, &id, 80),
            "restart {n}: the policy no longer publishes the port"
        );
        assert_eq!(ask(port).unwrap(), b"pong", "restart {n}: the port answers");
    }
    // A stop and a start, ten times: the same.
    for n in 0..10 {
        engine
            .stop(&id, Some(0))
            .unwrap_or_else(|f| panic!("stop {n}: {}", f.message));
        engine
            .start(&id)
            .unwrap_or_else(|f| panic!("start {n}: {}", f.message));
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(policy_publishes(&world, &id, 80), "stop and start {n}");
    }
}

#[test]
fn a_container_with_a_published_port_restarts_fifty_times() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, _world, engine) = up();
    let port = free_port();
    let id = on(
        &engine,
        "again",
        NetworkMode::Bridge,
        &format!("127.0.0.1:{port}:80"),
        Sleep::Default,
    );
    for n in 0..50 {
        engine
            .restart(&id, Some(0))
            .unwrap_or_else(|f| panic!("restart {n}: {}", f.message));
        assert_eq!(ask(port).unwrap(), b"pong", "restart {n}: the port answers");
    }
}

/// The kernel lets go of a listener's address a moment after its last descriptor is closed (36 us to 40 ms on
/// this Mac under load): a start soon after its own stop waits that out, as `docker restart` must; a port held
/// by another process is still refused at once. Here a socket of the test's own stands in for the kernel's
/// moment, for 100 ms.
#[test]
fn a_port_this_engine_let_go_of_a_moment_ago_is_bound_again_when_it_comes_free() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, _world, engine) = up();
    let port = free_port();
    let id = on(
        &engine,
        "soon",
        NetworkMode::Bridge,
        &format!("127.0.0.1:{port}:80"),
        Sleep::Default,
    );
    engine.stop(&id, Some(0)).unwrap();
    // The test's own bind meets the same moment (seen: "in use" just after the stop): it tries for up to 1 s.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
    let held = loop {
        match std::net::TcpListener::bind(("127.0.0.1", port)) {
            Err(e) if std::time::Instant::now() < until => {
                assert_eq!(e.kind(), std::io::ErrorKind::AddrInUse, "{e}");
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            held => break held.unwrap(),
        }
    };
    let freeing = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        drop(held);
    });
    engine
        .start(&id)
        .unwrap_or_else(|f| panic!("the start after the port came free: {}", f.message));
    crate::testkit::joined(freeing, "the holder lets go");
    assert_eq!(ask(port).unwrap(), b"pong");
}

/// Moby's refusal, in its words: a container that joins the network namespace of one that is not running.
#[test]
fn joining_the_network_of_a_container_that_is_not_running_is_refused_in_mobys_words() {
    let (_, world, engine) = up();
    let id = on(&engine, "ns", NetworkMode::Bridge, "", Sleep::Default);
    world.exit(&id, 127);
    eventually("the first container has exited", || {
        engine
            .lock()
            .store
            .containers
            .get(&id)
            .is_some_and(|c| c.phase == crate::state::Phase::Exited)
    });
    let spec = CreateSpec {
        name: Some("joiner".into()),
        image: IMAGE.into(),
        request: ContainerRequest {
            network_mode: NetworkMode::Container("ns".into()),
            ..ContainerRequest::default()
        },
        ..CreateSpec::default()
    };
    let joiner = engine.create(spec).unwrap().id;
    let refused = engine.start(&joiner).unwrap_err();
    assert_eq!(
        refused.message,
        "cannot join network namespace of a non running container: container ns is exited"
    );
    assert_eq!(refused.code, ErrorCode::Conflict);
}

/// A Linux host (`Config::hosted`): the default bridge is the engine's own (`dzc0`, 10.208.0.0/16) and so is a
/// new network's bridge (`dz-...`, 10.x), the agent gets the layers' host paths, and `host.docker.internal` is
/// the host at the default bridge's gateway, not a VM's router.
#[test]
fn on_a_linux_host_networks_layers_and_the_host_gateway_are_the_hosts_own() {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let mut config = crate::config::Config::hosted(
        std::path::Path::new("/data"),
        std::path::Path::new("/run"),
        std::path::Path::new("/assets"),
    );
    config.idle_exit_ms = Some(0);
    let engine = crate::testkit::engine(&fs, &world, config);
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let network = engine
        .network_create(NetworkRequest {
            name: "mine".into(),
            ..NetworkRequest::default()
        })
        .unwrap();
    assert!(
        network.bridge_name().starts_with("dz-"),
        "{}",
        network.bridge_name()
    );
    let subnet = network.ipv4.as_ref().unwrap().subnet.to_string();
    assert!(subnet.starts_with("10.2"), "{subnet}");
    let id = on(&engine, "web", NetworkMode::Bridge, "", Sleep::Default);
    let (endpoints, _) = engine.net_of(&id);
    assert!(
        endpoints[0]
            .ipv4
            .unwrap()
            .to_string()
            .starts_with("10.208."),
        "{endpoints:?}"
    );
    let state = world.state.lock().unwrap();
    assert!(
        state.layers.iter().all(|l| l.starts_with("/data/layers/")),
        "{:?}",
        state.layers
    );
    assert!(state.networks.iter().any(|n| n == "bridge"));
    let start = state.last_start.as_ref().unwrap().to_string();
    assert!(
        start.contains("host.docker.internal") && start.contains("10.208.0.1"),
        "{start}"
    );
    assert!(!start.contains("docker0"));
}
