//! Networking in the VM, the part that needs the firewall: isolation, the outside, published ports, real
//! servers by name; and what must not leak or be forged.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, Op};
use doze_runspec::{ContainerRequest, HostPort, NetworkMode, PortMapping, Protocol};

use crate::net::{HTTP_SERVER, Net};
use crate::netnames::fetch;
use crate::scenarios::Tally;
use crate::servers::server_ready;
use crate::{Image, Vm, shell};

fn named(name: &str) -> NetworkMode {
    NetworkMode::Named(name.to_owned())
}

fn on(network: &str, script: &str) -> ContainerRequest {
    ContainerRequest {
        network_mode: named(network),
        ..shell(script)
    }
}

fn ip_of(net: &Net, container: &str) -> String {
    net.nets
        .state
        .endpoints_of(container)
        .first()
        .and_then(|e| e.ipv4)
        .map(|a| a.to_string())
        .unwrap_or_default()
}

/// `ping` and a TCP connection to port 80 from a running container: "ping=yes tcp=no".
fn probe(vm: &mut Vm, net: &mut Net, from: &str, image: &Image, to: &str) -> String {
    let script = format!(
        "ping -c 1 -W 1 {to} >/dev/null 2>&1 && echo -n ping=yes || echo -n ping=no; nc -z -w 1 {to} 80 >/dev/null 2>&1 && echo ' tcp=yes' || echo ' tcp=no'"
    );
    net.exec(vm, from, image, &script).1.trim().to_owned()
}

/// Two networks, an internal one, and who reaches whom.
pub(crate) fn isolation(vm: &mut Vm, net: &mut Net, alpine: &Image, t: &mut Tally) {
    net.network(vm, "red", |_| {});
    net.network(vm, "blue", |_| {});
    net.network(vm, "closed", |n| n.internal = true);
    let mut running = Vec::new();
    for (name, network) in [
        ("r1", "red"),
        ("r2", "red"),
        ("b1", "blue"),
        ("c1", "closed"),
        ("c2", "closed"),
    ] {
        running.push((name, net.start(vm, name, alpine, &on(network, HTTP_SERVER))));
    }
    let router = net.uplink.router.map(|r| r.to_string()).unwrap_or_default();
    let gateway = |net: &Net, network: &str| {
        net.nets
            .state
            .network(network)
            .and_then(|n| n.ipv4.as_ref())
            .map(|s| s.gateway.to_string())
            .unwrap_or_default()
    };
    let (r2, b1, c2) = (ip_of(net, "r2"), ip_of(net, "b1"), ip_of(net, "c2"));
    let cases = [
        ("r1", "r2 (same network)", r2.clone(), "ping=yes tcp=yes"),
        ("r1", "b1 (another network)", b1.clone(), "ping=no tcp=no"),
        (
            "b1",
            "r2 (another network, the other way)",
            r2.clone(),
            "ping=no tcp=no",
        ),
        ("r1", "its gateway", gateway(net, "red"), "ping=yes tcp=no"),
        (
            "r1",
            "the other network's gateway",
            gateway(net, "blue"),
            "ping=yes tcp=no",
        ),
        (
            "r1",
            "the Mac (the VM's router)",
            router.clone(),
            "ping=yes",
        ),
        (
            "c1",
            "c2 (same internal network)",
            c2.clone(),
            "ping=yes tcp=yes",
        ),
        (
            "c1",
            "r2 (from an internal network)",
            r2.clone(),
            "ping=no tcp=no",
        ),
        (
            "c1",
            "the Mac (from an internal network)",
            router.clone(),
            "ping=no tcp=no",
        ),
        (
            "r1",
            "c2 (into an internal network)",
            c2.clone(),
            "ping=no tcp=no",
        ),
    ];
    for (from, what, to, wanted) in cases {
        let got = probe(vm, net, from, alpine, &to);
        println!("    {from} -> {what} {to}: {got}");
        // Whether the Mac has something on port 80 is the Mac's business: there only the ping is checked.
        t.check(
            &format!("{from} -> {what}"),
            got.starts_with(wanted),
            (&got, wanted),
        );
    }
    let (_, out, _) = net.exec(
        vm,
        "c1",
        alpine,
        "ip route; nslookup example.com 2>&1 | tail -2 | head -1",
    );
    t.check("a container on an internal network has no default route and gets SERVFAIL for outside names", !out.contains("default") && out.contains("SERVFAIL"), &out);
    let (_, out, _) = net.exec(
        vm,
        "r1",
        alpine,
        "wget -q -T 8 -O - http://example.com/ 2>&1 | head -c 300 | tr -d '\\n' | cut -c1-80",
    );
    if out.to_lowercase().contains("<!doctype") || out.to_lowercase().contains("<html") {
        t.check(
            "a page is fetched from the internet by name, from a container on a bridge network",
            true,
            (),
        );
    } else {
        println!("    SKIPPED: no page from example.com ({})", out.trim());
    }
    for (name, stdio) in running {
        net.stop(vm, name, &stdio);
    }
    for network in ["red", "blue", "closed"] {
        net.nets.remove(&mut vm.client, network).unwrap();
    }
}

fn http_get(to: SocketAddr) -> Result<String, String> {
    let mut stream =
        TcpStream::connect_timeout(&to, Duration::from_secs(2)).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .map_err(|e| e.to_string())?;
    stream
        .write_all(b"GET / HTTP/1.0\r\n\r\n")
        .map_err(|e| e.to_string())?;
    let mut answer = String::new();
    stream
        .read_to_string(&mut answer)
        .map_err(|e| e.to_string())?;
    Ok(answer)
}

/// A published port, both ways: at the VM's address from the Mac and from containers by gateway addresses
/// (address translation in the guest), and by `dial` (no guest address used).
pub(crate) fn published(vm: &mut Vm, net: &mut Net, alpine: &Image, t: &mut Tally) {
    net.network(vm, "web", |_| {});
    net.network(vm, "other", |_| {});
    let port = PortMapping {
        host_ip: None,
        host_port: HostPort::Fixed(18080),
        container_port: 80,
        protocol: Protocol::Tcp,
    };
    let server = net.start(
        vm,
        "site",
        alpine,
        &ContainerRequest {
            ports: vec![port],
            ..on("web", HTTP_SERVER)
        },
    );
    let peer = net.start(vm, "peer", alpine, &on("web", "sleep 300"));
    let stranger = net.start(vm, "stranger", alpine, &on("other", "sleep 300"));
    let vm_address = net.uplink.address.map(|a| a.address());
    if let Some(address) = vm_address {
        let mut answer = http_get(SocketAddr::new(address, 18080));
        for _ in 0..20 {
            if answer.is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
            answer = http_get(SocketAddr::new(address, 18080));
        }
        t.check(
            "from the Mac, at the VM's address and the published port",
            answer
                .as_ref()
                .is_ok_and(|a| a.ends_with("hello from web\n")),
            &answer,
        );
        let direct = http_get(SocketAddr::new(address, 80));
        t.check(
            "the container's own port is not open at the VM's address",
            direct.is_err(),
            &direct,
        );
    }
    let gateway = |net: &Net, network: &str| {
        net.nets
            .state
            .network(network)
            .and_then(|n| n.ipv4.as_ref())
            .map(|s| s.gateway.to_string())
            .unwrap_or_default()
    };
    let fetch_from = |vm: &mut Vm, net: &mut Net, from: &str, to: &str| {
        net.exec(
            vm,
            from,
            alpine,
            &format!("wget -q -T 3 -O - http://{to}:18080/ 2>&1"),
        )
        .1
    };
    let vm_text = vm_address.map(|a| a.to_string()).unwrap_or_default();
    let roads = [
        ("peer", "its own network's gateway", gateway(net, "web")),
        ("peer", "the VM's address", vm_text.clone()),
        (
            "stranger",
            "its own network's gateway (another network)",
            gateway(net, "other"),
        ),
        (
            "stranger",
            "the VM's address (another network)",
            vm_text.clone(),
        ),
        (
            "site",
            "its own published port, by its gateway (the hairpin)",
            gateway(net, "web"),
        ),
    ];
    for (from, what, to) in roads {
        let got = fetch_from(vm, net, from, &to);
        t.check(
            &format!("{from} reaches the published port by {what}"),
            got.contains("hello from web"),
            (&to, &got),
        );
    }
    let direct = probe(vm, net, "stranger", alpine, &ip_of(net, "site"));
    t.check(
        "and still not the container's address directly from another network",
        direct == "ping=no tcp=no",
        &direct,
    );
    let by_dial = fetch(vm, "site", 80);
    t.check(
        "the engine reaches the same server by dial, with no guest address",
        by_dial
            .as_ref()
            .is_ok_and(|a| a.ends_with("hello from web\n")),
        &by_dial,
    );
    for (name, stdio) in [("stranger", stranger), ("peer", peer), ("site", server)] {
        net.stop(vm, name, &stdio);
    }
    if let Some(address) = vm_address {
        let after = http_get(SocketAddr::new(address, 18080));
        t.check("the port closes with its container", after.is_err(), &after);
    }
    for network in ["web", "other"] {
        net.nets.remove(&mut vm.client, network).unwrap();
    }
}

/// Two postgres containers on one network: one queries the other by name.
pub(crate) fn postgres_by_name(vm: &mut Vm, net: &mut Net, postgres: &Image, t: &mut Tally) {
    net.network(vm, "data", |_| {});
    let request = ContainerRequest {
        env: vec!["POSTGRES_PASSWORD=doze".into()],
        network_mode: named("data"),
        ..ContainerRequest::default()
    };
    let began = Instant::now();
    let db = net.start(vm, "db", postgres, &request);
    let patience = std::mem::replace(&mut vm.client.patience, Duration::from_secs(120));
    vm.client.wait_output(&db, server_ready).unwrap();
    println!(
        "    postgres ready {:?} after start, on a network",
        began.elapsed()
    );
    let query = "PGPASSWORD=doze psql -h db -U postgres -At -c \"select 'answered by ' || inet_server_addr() || ' for ' || inet_client_addr()\"";
    let client = ContainerRequest {
        network_mode: named("data"),
        entrypoint: Some(vec!["sh".into(), "-c".into()]),
        command: Some(vec![query.into()]),
        ..ContainerRequest::default()
    };
    let stdio = net.start(vm, "asker", postgres, &client);
    let exit = vm.client.wait_exit(&stdio).unwrap();
    let (out, err) = (vm.client.stdout(&stdio), vm.client.stderr(&stdio));
    println!("    psql -h db: {}", out.trim());
    let (server, asker) = (ip_of(net, "db"), ip_of(net, "asker"));
    t.check(
        "psql in one container queries postgres in another by its name",
        exit.code == 0 && out.contains(&format!("answered by {server}/32 for {asker}/32")),
        (&out, &err),
    );
    // And through a dialled connection: the wire protocol's first exchange (SSLRequest, answered with one byte).
    let ticket = vm.ticket();
    let mut conn = vm.client.dial("db", 5432, &ticket).unwrap();
    conn.write_all(&[0, 0, 0, 8, 4, 210, 22, 47]).unwrap();
    let mut answer = [0u8; 1];
    conn.read_exact(&mut answer).unwrap();
    t.check(
        "postgres answers on a dialled connection (SSLRequest -> N)",
        answer == *b"N",
        answer,
    );
    drop(conn);
    vm.client.patience = patience;
    net.nets.leave(&mut vm.client, "asker").unwrap();
    vm.release("asker");
    net.stop(vm, "db", &db);
    net.nets.remove(&mut vm.client, "data").unwrap();
}

/// What the VM's own namespace holds: interfaces, sockets, firewall rules. Read from a container on the host
/// network (which shares the namespace and nothing else).
fn census(vm: &mut Vm, net: &mut Net, alpine: &Image, name: &str) -> String {
    let script = "echo links=$(ip -o link | wc -l) $(grep -E '^(TCP|UDP):' /proc/net/sockstat | awk '{print $1 $3}' | tr '\\n' ' ') routes=$(ip route | wc -l)";
    net.run(vm, name, alpine, &NetworkMode::Host, script)
        .1
        .trim()
        .to_owned()
}

/// 200 container start/stop cycles and 50 network create/remove cycles leave nothing behind.
pub(crate) fn nothing_leaks(vm: &mut Vm, net: &mut Net, alpine: &Image, t: &mut Tally) {
    let before = census(vm, net, alpine, "census0");
    net.network(vm, "cycle", |_| {});
    let began = Instant::now();
    for n in 0..200 {
        let (code, out, _) = net.run(
            vm,
            &format!("cy{n}"),
            alpine,
            &named("cycle"),
            "ip -4 -o addr show eth0 | wc -l",
        );
        assert_eq!((code, out.trim()), (0, "1"), "cycle {n}");
    }
    println!(
        "    200 containers on a network, one after another: {:?} each",
        began.elapsed() / 200
    );
    net.nets.remove(&mut vm.client, "cycle").unwrap();
    let began = Instant::now();
    for n in 0..50 {
        let name = format!("nc{n}");
        net.network(vm, &name, |_| {});
        net.nets.remove(&mut vm.client, &name).unwrap();
    }
    println!(
        "    50 networks made and removed (bridge and firewall each time): {:?} each",
        began.elapsed() / 50
    );
    let after = census(vm, net, alpine, "census1");
    println!("    the VM's namespace before: {before}; after: {after}");
    t.check(
        "no interface, socket or route is left after 200 containers and 50 networks",
        before == after,
        (&before, &after),
    );
    let Ok(Answer::Networks(left)) = vm.call(Op::NetworkList) else {
        panic!()
    };
    t.check(
        "only the default bridge is listed",
        left.len() == 1 && left.iter().all(|n| n.endpoints.is_empty()),
        &left,
    );
}
