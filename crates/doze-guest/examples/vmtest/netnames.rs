//! Networking in the VM: names (the DNS server, views replaced, connect and disconnect) and dialled
//! connections.

use std::time::{Duration, Instant};

use doze_containers_proto::guest::Op;
use doze_runspec::{ContainerRequest, NetworkMode};

use crate::net::{HTTP_SERVER, Net};
use crate::scenarios::Tally;
use crate::{Image, Vm, shell};

fn named(name: &str) -> NetworkMode {
    NetworkMode::Named(name.to_owned())
}

pub(crate) fn lines(text: &str) {
    println!(
        "{}",
        text.lines()
            .map(|l| format!("      {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// Step 3: names. The DNS server at 127.0.0.11, the view replaced as containers come and go, a container
/// connected to a second network while it runs.
pub(crate) fn names(vm: &mut Vm, net: &mut Net, alpine: &Image, t: &mut Tally) {
    net.network(vm, "front", |_| {});
    net.network(vm, "back", |_| {});
    let web_request = ContainerRequest {
        network_mode: named("front"),
        network_aliases: vec!["www".into()],
        ..shell(HTTP_SERVER)
    };
    let web = net.start(vm, "web", alpine, &web_request);
    let client = net.start(
        vm,
        "client",
        alpine,
        &ContainerRequest {
            network_mode: named("front"),
            ..shell("sleep 300")
        },
    );
    let web_ip = net
        .nets
        .state
        .endpoints_of("web")
        .first()
        .and_then(|e| e.ipv4)
        .unwrap()
        .to_string();
    let (_, out, err) = net.exec(vm, "client", alpine, &"cat /etc/resolv.conf; for n in web www web.front; do nslookup $n 2>&1 | grep -A1 'Name:' | tr '\n' ' '; echo; done; nslookup WEBIP 2>&1 | grep name; wget -q -T 3 -O - http://web/".replace("WEBIP", &web_ip));
    lines(&out);
    t.check(
        "resolv.conf names the embedded server",
        out.contains("nameserver 127.0.0.11") && out.contains("ndots:0"),
        &err,
    );
    t.check(
        "a container's name, its alias and name.network resolve to its address",
        out.matches(&format!("Address: {web_ip}")).count() == 3,
        &web_ip,
    );
    t.check(
        "the reverse lookup gives name.network",
        out.contains("name = web.front"),
        &out,
    );
    t.check(
        "and the page is fetched by name",
        out.contains("hello from web"),
        &out,
    );
    let (_, out, _) = net.exec(
        vm,
        "client",
        alpine,
        "nslookup nosuchcontainer 2>&1 | tail -3; nslookup -type=aaaa web 2>&1 | tail -2",
    );
    lines(&out);
    // Port 53 is the container's own: a DNS server it runs itself can take it on every address, and the
    // embedded server still answers at 127.0.0.11.
    let (_, out, _) = net.exec(
        vm,
        "client",
        alpine,
        "(nc -u -l -p 53 >/dev/null 2>/tmp/u &) ; (nc -l -p 53 >/dev/null 2>/tmp/t &) ; sleep 0.3; cat /tmp/u /tmp/t; nslookup web 2>&1 | grep -c 'Address: 172'; pkill nc; echo checked",
    );
    t.check(
        "a container can bind port 53 itself, UDP and TCP, and names still resolve",
        out.trim() == "1\nchecked",
        &out,
    );
    // A container that starts later is known to the ones already running, and forgotten when it stops.
    let late = net.start(
        vm,
        "late",
        alpine,
        &ContainerRequest {
            network_mode: named("front"),
            ..shell("sleep 300")
        },
    );
    let (_, out, _) = net.exec(
        vm,
        "client",
        alpine,
        "nslookup late 2>&1 | grep -A1 Name: | tail -1",
    );
    t.check(
        "a container started later resolves in one that was already running",
        out.contains("Address: 172."),
        &out,
    );
    net.stop(vm, "late", &late);
    let (code, out, _) = net.exec(vm, "client", alpine, "nslookup late 2>&1 | tail -2");
    t.check(
        "and no longer once it has stopped",
        code != 0 || !out.contains("Address: 172."),
        &out,
    );
    // Names outside go to the VM's resolvers, asked from the agent's side.
    let (_, out, _) = net.exec(
        vm,
        "client",
        alpine,
        "nslookup example.com 2>&1 | grep -A2 'Name:' | head -3",
    );
    lines(&out);
    if out.contains("Address") {
        t.check("a name outside is passed on and answered", true, ());
    } else {
        println!("    SKIPPED: no answer for example.com (no internet?)");
    }
    // `docker network connect` on a running container.
    let other = net.start(
        vm,
        "db",
        alpine,
        &ContainerRequest {
            network_mode: named("back"),
            ..shell("sleep 300")
        },
    );
    let db_ip = net
        .nets
        .state
        .endpoints_of("db")
        .first()
        .and_then(|e| e.ipv4)
        .unwrap()
        .to_string();
    let (_, out, _) = net.exec(vm, "client", alpine, &format!("ping -c 1 -W 1 {db_ip} >/dev/null 2>&1 && echo reached || echo unreachable; nslookup db 2>&1 | grep -c 'Address: 172' "));
    t.check(
        "before connecting: the other network's container has no name here",
        out.contains("\n0"),
        &out,
    );
    net.connect(vm, "client", "back");
    let (_, out, err) = net.exec(vm, "client", alpine, &format!("ip -4 -o addr | awk '{{print $2, $4}}'; ip route | head -1; ping -c 1 -W 2 {db_ip} | tail -2 | head -1; nslookup db 2>&1 | grep -A1 Name: | tail -1; cat /etc/hosts | tail -2"));
    lines(&out);
    t.check(
        "after connecting: eth1 is there, the container is reached and its name resolves",
        out.contains("eth1 172.")
            && out.contains("1 packets received")
            && out.contains(&format!("Address: {db_ip}")),
        &err,
    );
    net.disconnect(vm, "client", "back");
    let (_, out, _) = net.exec(vm, "client", alpine, &format!("ip -4 -o addr | awk '{{print $2}}' | tr '\n' ' '; ping -c 1 -W 1 {db_ip} >/dev/null 2>&1 && echo reached || echo unreachable; nslookup db 2>&1 | grep -c 'Address: 172'"));
    t.check(
        "after disconnecting: eth1 is gone, and so are the road and the name",
        out.contains("lo eth0 unreachable") && out.contains("\n0"),
        &out,
    );
    for (name, stdio) in [("db", other), ("client", client), ("web", web)] {
        net.stop(vm, name, &stdio);
    }
    for network in ["front", "back"] {
        net.nets.remove(&mut vm.client, network).unwrap();
    }
}

/// One HTTP request over a dialled connection: the request, a half-close, and everything that comes back.
pub(crate) fn fetch(vm: &mut Vm, container: &str, port: u16) -> Result<String, String> {
    use std::io::{Read, Write};
    let ticket = vm.ticket();
    let mut conn = vm
        .client
        .dial(container, port, &ticket)
        .map_err(|f| f.message)?;
    conn.write_all(b"GET / HTTP/1.0\r\n\r\n")
        .map_err(|e| e.to_string())?;
    conn.shutdown(std::net::Shutdown::Write)
        .map_err(|e| e.to_string())?;
    let mut answer = String::new();
    conn.read_to_string(&mut answer)
        .map_err(|e| e.to_string())?;
    Ok(answer)
}

/// Step 5b: a container's port reached from the engine through the agent, with no address of the guest used.
pub(crate) fn dialled(vm: &mut Vm, net: &mut Net, (alpine, node): (&Image, &Image), t: &mut Tally) {
    net.network(vm, "pub", |_| {});
    let web = net.start(
        vm,
        "web",
        alpine,
        &ContainerRequest {
            network_mode: named("pub"),
            ..shell(HTTP_SERVER)
        },
    );
    let mut answer = fetch(vm, "web", 80);
    for _ in 0..50 {
        if answer.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        answer = fetch(vm, "web", 80);
    }
    t.check(
        "an HTTP request over a dialled connection is answered, after a half-close",
        answer
            .as_ref()
            .is_ok_and(|a| a.starts_with("HTTP/1.0 200") && a.ends_with("hello from web\n")),
        &answer,
    );
    let refused = fetch(vm, "web", 81);
    t.check(
        "a port nothing listens on is refused by name",
        refused
            .as_ref()
            .is_err_and(|m| m.contains("172.") && m.contains(":81")),
        &refused,
    );
    let ticket = vm.ticket();
    let first = vm.client.dial("web", 80, &ticket);
    let again = vm.call(Op::Dial {
        container: "web".into(),
        port: 80,
        address: None,
        stdio: ticket.clone(),
        protocol: None,
        wait_ms: 0,
    });
    t.check(
        "a ticket in use is refused",
        first.is_ok() && again.is_err(),
        again.err().map(|f| f.message),
    );
    // Many short connections, against a server that takes them as fast as they come (node's).
    let server = "require('http').createServer((q, s) => s.end('hello from web\\n')).listen(80)";
    let request = ContainerRequest {
        network_mode: named("pub"),
        entrypoint: Some(vec!["node".into(), "-e".into(), server.into()]),
        command: Some(vec![]),
        ..ContainerRequest::default()
    };
    let quick = net.start(vm, "quick", node, &request);
    let mut ready = fetch(vm, "quick", 80);
    for _ in 0..200 {
        if ready.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        ready = fetch(vm, "quick", 80);
    }
    let began = Instant::now();
    let count = 200;
    let ok = (0..count)
        .filter(|_| fetch(vm, "quick", 80).is_ok_and(|a| a.ends_with("hello from web\n")))
        .count();
    let each = began.elapsed() / count;
    println!(
        "    {count} requests one after another over dialled connections: {ok} answered, {each:?} each"
    );
    t.check("200 short connections all answered", ok == 200, ok);
    net.stop(vm, "quick", &quick);
    net.stop(vm, "web", &web);
    let gone = fetch(vm, "web", 80);
    t.check(
        "a container that is not running cannot be dialled",
        gone.is_err(),
        &gone,
    );
    net.nets.remove(&mut vm.client, "pub").unwrap();
}
