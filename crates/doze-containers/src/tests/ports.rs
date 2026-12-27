//! Published ports against the fake guest: a connection carried to a container, awake or asleep, over TCP and
//! UDP, and a port bound again across restarts.

use std::io::{Read, Write};
use std::net::TcpStream;

use doze_containers_proto::control::Sleep;
use doze_runspec::{ContainerRequest, NetworkMode, parse_port_spec};

use super::net::{calls, on, up};
use crate::engine::CreateSpec;
use crate::testkit::{IMAGE, World, eventually};

/// "ping" to a published port, and its answer to the end. A refused connection is an `Err`; an answer that does not
/// end within 10 s fails the test (the read is bounded: it must not wait for ever).
pub(super) fn ask(port: u16) -> std::io::Result<Vec<u8>> {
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
pub(super) static PORTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A port free on every address, below the ephemeral ranges (macOS 49152-65535, Linux 32768-60999): a port the
/// kernel handed to `bind(0)` was taken now and then, before the engine bound it, by another test's listener or
/// outgoing connection, which the kernel takes from the same range ("address already in use", 1 run in 30 with
/// 32 test threads).
///
/// The loopback addresses are tried as well as the wildcards: Rust sets `SO_REUSEADDR`, and with it macOS lets
/// `0.0.0.0:p` be bound while `127.0.0.1:p` is held, so a wildcard check alone missed a listener an earlier test's
/// engine had not yet closed ("address already in use" in macOS CI only). No port is handed out twice in one run,
/// for the same reason.
pub(super) fn free_port() -> u16 {
    use std::hash::BuildHasher;
    static GIVEN: std::sync::Mutex<Vec<u16>> = std::sync::Mutex::new(Vec::new());
    let mut given = GIVEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let seed = std::collections::hash_map::RandomState::new();
    for n in 0u64..1000 {
        let port = 20_000 + u16::try_from(seed.hash_one(n) % 12_000).unwrap();
        if given.contains(&port) {
            continue;
        }
        let tcp = ["0.0.0.0", "::", "127.0.0.1", "::1"]
            .iter()
            .all(|a| std::net::TcpListener::bind((*a, port)).is_ok());
        let udp = ["0.0.0.0", "127.0.0.1"]
            .iter()
            .all(|a| std::net::UdpSocket::bind((*a, port)).is_ok());
        if tcp && udp {
            given.push(port);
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
            container: None,
            client: None,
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

/// A container started (not woken from sleep) whose program listens a moment later: its first connection waits for
/// the port, as a woken container's does, instead of being dialled once and closed. A stack's container is started
/// by doze's daemon when the stack wakes it; the front door's first request after a sleep was answered 502.
/// For a while after the start, every connection waits so (nothing says when the program first listened).
#[test]
fn a_freshly_started_containers_first_connection_waits_for_its_program_to_listen() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    world.state.lock().unwrap().listens_after = Some(std::time::Duration::from_millis(400));
    let port = free_port();
    let id = on(
        &engine,
        "late",
        NetworkMode::Bridge,
        &format!("127.0.0.1:{port}:80"),
        Sleep::Never,
    );
    assert!(!engine.inspect(&id).unwrap().asleep, "started, not woken");
    assert_eq!(ask(port).unwrap(), b"pong", "the first connection waited");
    assert_eq!(ask(port).unwrap(), b"pong");
    assert_eq!(calls(&world, "dial"), 2);
}

/// A published UDP port's thread waits for a datagram and nothing else while no client has a session: it used
/// to come back from its wait every second for as long as the port existed (2 or 3 times in the 2.5 s here).
#[test]
fn a_published_udp_port_with_no_client_wakes_for_nothing() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    let port = free_port();
    let id = on(
        &engine,
        "quiet",
        NetworkMode::Bridge,
        &format!("127.0.0.1:{port}:53/udp"),
        Sleep::Default,
    );
    std::thread::sleep(std::time::Duration::from_millis(2500));
    assert_eq!(crate::testkit::wakes::of(&engine, "udp"), 0);
    // And it still ends when its container does.
    world.exit(&id, 0);
    eventually("the port is given back", || {
        std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok()
    });
}

/// macOS gives the wildcard of a port to one program while another holds the port on 127.0.0.1, and connections to
/// 127.0.0.1 then reach the other. Linux refuses the second bind, so there the case does not arise.
#[cfg(target_os = "macos")]
#[test]
fn a_port_beside_another_programs_on_loopback_is_let_go_and_bound_again() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, _world, engine) = up();
    let port = free_port();
    let theirs = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    theirs.set_nonblocking(true).unwrap();
    let id = on(
        &engine,
        "web",
        NetworkMode::Bridge,
        &format!("0.0.0.0:{port}:80"),
        Sleep::Default,
    );
    for round in 0..3 {
        let from = std::time::Instant::now();
        engine.close_ports(&id);
        let took = from.elapsed();
        assert!(took.as_millis() < 1000, "round {round}: {took:?}");
        let published = engine.net_of(&id).1;
        engine.open_ports(&id, "web", &published).unwrap();
    }
    let reached = theirs.accept();
    assert!(reached.is_err(), "a close connected to the other program");
}

/// The container runs and its program does not listen yet: a browser is told so instead of being left with a blank tab
/// for as long as that takes (two minutes at most). Whoever else connects is held, as before.
#[test]
fn a_browser_is_told_that_the_program_is_starting_and_others_wait() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    world.state.lock().unwrap().listens_after = Some(std::time::Duration::from_secs(4));
    let port = free_port();
    let id = on(
        &engine,
        "slow",
        NetworkMode::Bridge,
        &format!("127.0.0.1:{port}:80"),
        Sleep::Never,
    );
    assert!(!engine.inspect(&id).unwrap().asleep, "started, not woken");
    let other = std::thread::spawn(move || ask(port));
    let began = std::time::Instant::now();
    let mut browser = TcpStream::connect(("127.0.0.1", port)).unwrap();
    browser
        .set_read_timeout(Some(std::time::Duration::from_secs(3)))
        .unwrap();
    browser
        .write_all(b"GET / HTTP/1.1\r\nHost: x\r\nAccept: text/html,*/*\r\n\r\n")
        .unwrap();
    let mut page = String::new();
    let _ = browser.read_to_string(&mut page);
    assert!(page.starts_with("HTTP/1.1 503 "), "{page:?}");
    assert!(page.contains("This service is starting"), "{page}");
    assert!(page.contains("Refresh: 1\r\n"), "{page}");
    assert!(
        began.elapsed() < std::time::Duration::from_secs(3),
        "after the threshold, not when the program listens"
    );
    let held = crate::testkit::joined(other, "the client that is no browser");
    assert_eq!(held.unwrap(), b"pong", "held until the program listened");
}

/// Of two published ports the first listens at once and the second a while later. Nobody had asked the agent since, so a
/// browser was told for up to two minutes that the second starts, while every other client was served.
#[test]
fn a_browser_reaches_a_port_that_opened_since_the_last_look() {
    let _one = PORTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, world, engine) = up();
    world.state.lock().unwrap().listening = Some(vec![80]);
    let (early, late) = (free_port(), free_port());
    let mut ports = parse_port_spec(&format!("127.0.0.1:{early}:80")).unwrap();
    ports.extend(parse_port_spec(&format!("127.0.0.1:{late}:81")).unwrap());
    let spec = CreateSpec {
        name: Some("two".into()),
        image: IMAGE.into(),
        request: ContainerRequest {
            ports,
            ..ContainerRequest::default()
        },
        sleep: Sleep::Never,
        ..CreateSpec::default()
    };
    let id = engine.create(spec).unwrap().id;
    engine.start(&id).unwrap();
    eventually("the first port is seen", || !engine.keeps_waiting(&id, 80));
    assert!(engine.keeps_waiting(&id, 81), "it does not listen yet");
    world.state.lock().unwrap().listening = Some(vec![80, 81]);
    let mut browser = TcpStream::connect(("127.0.0.1", late)).unwrap();
    let most = std::time::Duration::from_secs(5);
    browser.set_read_timeout(Some(most)).unwrap();
    browser
        .write_all(b"GET / HTTP/1.1\r\nHost: x\r\nAccept: text/html\r\n\r\n")
        .unwrap();
    let mut first = [0u8; 4];
    browser.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"pong", "the program's answer, not the page");
}
