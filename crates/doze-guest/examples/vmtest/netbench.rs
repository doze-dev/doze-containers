//! Networking measurements in the VM: `vmtest net-bench`.

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use doze_runspec::{ContainerRequest, NetworkMode};

use crate::bench::summary;
use crate::net::Net;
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

/// `start` sent to the first byte of output, for a container that prints at once.
fn first_output(
    vm: &mut Vm,
    net: &mut Net,
    alpine: &Image,
    name: &str,
    mode: Option<&str>,
    script: &str,
) -> Duration {
    let request = match mode {
        Some(network) => on(network, script),
        None => shell(script),
    };
    vm.prepare(name, alpine);
    let plan = match mode {
        Some(_) => {
            let plan = net
                .nets
                .join(&mut vm.client, name, name, &request, [2, 0xbe, 0, 0, 0, 1])
                .unwrap();
            vm.spec(name, alpine, &request).with_net(plan)
        }
        None => vm.spec(name, alpine, &request),
    };
    let began = Instant::now();
    let stdio = vm.start(name, plan).unwrap();
    vm.client.wait_exit(&stdio).unwrap();
    let first = vm.client.output[&stdio.0]
        .first_byte
        .unwrap()
        .duration_since(began);
    if mode.is_some() {
        net.nets.leave(&mut vm.client, name).unwrap();
    }
    vm.release(name);
    first
}

fn ping(vm: &mut Vm, net: &mut Net, alpine: &Image, from: &str, to: &str) -> String {
    let script = format!("ping -q -c 200 -i 0.01 {to} | tail -1");
    net.exec(vm, from, alpine, &script).1.trim().to_owned()
}

/// Seconds, from /proc/uptime before and after, that a sender in `from` needs to push `mib` MiB to `to`:5001.
fn push(vm: &mut Vm, net: &mut Net, alpine: &Image, from: &str, to: &str, mib: u32) -> f64 {
    let script = format!(
        "a=$(cut -d' ' -f1 /proc/uptime); dd if=/dev/zero bs=1M count={mib} 2>/dev/null | nc -w 5 {to} 5001 >/dev/null; b=$(cut -d' ' -f1 /proc/uptime); echo $a $b"
    );
    let out = net.exec(vm, from, alpine, &script).1;
    let times: Vec<f64> = out
        .split_whitespace()
        .filter_map(|w| w.parse().ok())
        .collect();
    f64::from(mib) / (times[1] - times[0]).max(0.01)
}

/// The simple-query protocol of postgres over a connection where `trust` lets anyone in: start up as
/// `postgres`, then `select 1` as often as asked. Returns (time to the first ReadyForQuery, time per query).
fn postgres_queries(
    conn: &mut std::os::unix::net::UnixStream,
    queries: u32,
) -> (Duration, Duration) {
    let began = Instant::now();
    let mut startup = vec![0, 0, 0, 0, 0, 3, 0, 0];
    startup.extend_from_slice(b"user\0postgres\0database\0postgres\0\0");
    let length = (startup.len() as u32).to_be_bytes();
    startup[..4].copy_from_slice(&length);
    conn.write_all(&startup).unwrap();
    let until_ready = |conn: &mut std::os::unix::net::UnixStream| loop {
        let mut head = [0u8; 5];
        conn.read_exact(&mut head).unwrap();
        let mut body =
            vec![0u8; u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize - 4];
        conn.read_exact(&mut body).unwrap();
        assert_ne!(
            head[0],
            b'E',
            "postgres refused: {}",
            String::from_utf8_lossy(&body)
        );
        if head[0] == b'Z' {
            return;
        }
    };
    until_ready(conn);
    let connected = began.elapsed();
    let mut query = vec![b'Q', 0, 0, 0, 13];
    query.extend_from_slice(b"select 1\0");
    let began = Instant::now();
    for _ in 0..queries {
        conn.write_all(&query).unwrap();
        until_ready(conn);
    }
    (connected, began.elapsed() / queries)
}

fn dialled_servers(vm: &mut Vm, net: &mut Net, images: &[Image]) {
    let [alpine, node, postgres] = images else {
        panic!()
    };
    let server = "require('http').createServer((q, s) => { if (q.url == '/big') { s.writeHead(200); const b = Buffer.alloc(1 << 20); let n = 1024; const more = () => { while (n-- > 0) { if (!s.write(b)) return s.once('drain', more); } s.end(); }; more(); } else s.end('hello\\n'); }).listen(80)";
    let web = net.start(
        vm,
        "web",
        node,
        &ContainerRequest {
            network_mode: named("bench"),
            entrypoint: Some(vec!["node".into(), "-e".into(), server.into()]),
            command: Some(vec![]),
            ..ContainerRequest::default()
        },
    );
    let mut ready = crate::netnames::fetch(vm, "web", 80);
    for _ in 0..200 {
        if ready.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        ready = crate::netnames::fetch(vm, "web", 80);
    }
    let mut times = Vec::new();
    for _ in 0..1000 {
        let began = Instant::now();
        assert!(
            crate::netnames::fetch(vm, "web", 80)
                .unwrap()
                .ends_with("hello\n")
        );
        times.push(began.elapsed());
    }
    let total: Duration = times.iter().sum();
    println!(
        "{}",
        summary(
            "dial + stream + GET to node's http server, one after another (n=1000)",
            &mut times
        )
    );
    println!(
        "    that is {:.0} connections a second on one thread of the engine",
        1000.0 / total.as_secs_f64()
    );
    for run in 0..3 {
        let ticket = vm.ticket();
        let mut conn = vm.client.dial("web", 80, &ticket).unwrap();
        conn.write_all(b"GET /big HTTP/1.0\r\n\r\n").unwrap();
        let (began, mut total, mut buffer) = (Instant::now(), 0usize, vec![0u8; 1 << 20]);
        loop {
            let read = conn.read(&mut buffer).unwrap();
            if read == 0 {
                break;
            }
            total += read;
        }
        println!(
            "    run {run}: {} MiB from the container over a dialled connection: {:.0} MB/s",
            total >> 20,
            total as f64 / 1e6 / began.elapsed().as_secs_f64()
        );
    }
    net.stop(vm, "web", &web);
    let request = ContainerRequest {
        env: vec!["POSTGRES_HOST_AUTH_METHOD=trust".into()],
        network_mode: named("bench"),
        ..ContainerRequest::default()
    };
    let db = net.start(vm, "db", postgres, &request);
    let patience = std::mem::replace(&mut vm.client.patience, Duration::from_secs(120));
    vm.client
        .wait_output(&db, crate::servers::server_ready)
        .unwrap();
    vm.client.patience = patience;
    let (mut connects, mut per_query) = (Vec::new(), Vec::new());
    for _ in 0..50 {
        let ticket = vm.ticket();
        let began = Instant::now();
        let mut conn = vm.client.dial("db", 5432, &ticket).unwrap();
        let dialled = began.elapsed();
        let (ready, each) = postgres_queries(&mut conn, 200);
        connects.push(dialled + ready);
        per_query.push(each);
    }
    println!(
        "{}",
        summary(
            "postgres over a dialled connection: dial, start-up, ready for a query (n=50)",
            &mut connects
        )
    );
    println!(
        "{}",
        summary(
            "postgres over a dialled connection: one `select 1`, mean of 200, per connection (n=50)",
            &mut per_query
        )
    );
    net.stop(vm, "db", &db);
    let _ = alpine;
}

pub(crate) fn run(images: &[Image]) {
    let [alpine, ..] = images else { panic!() };
    let load = std::process::Command::new("uptime")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default();
    println!(
        "the Mac: {}",
        load.rsplit("load").next().unwrap_or_default()
    );
    if std::env::var_os("DOZE_BENCH_DIAL").is_some() {
        let mut vm = Vm::boot(&images.iter().collect::<Vec<_>>(), 2048);
        let mut net = Net::new(&mut vm);
        net.network(&mut vm, "bench", |_| {});
        dialled_servers(&mut vm, &mut net, images);
        return vm.shutdown();
    }
    let mut leases = Vec::new();
    for _ in 0..10 {
        let mut vm = Vm::boot(&[alpine], 1024);
        let ready = vm.ready_after();
        let info = crate::net::uplink(&mut vm);
        leases.push((
            ready,
            vm.vm_start.elapsed(),
            Duration::from_millis(info.took_ms.unwrap_or(0)),
        ));
        vm.shutdown();
    }
    let column = |pick: fn(&(Duration, Duration, Duration)) -> Duration| {
        leases.iter().map(pick).collect::<Vec<_>>()
    };
    println!(
        "{}",
        summary(
            "VM start to ready, with the network device (n=10)",
            &mut column(|l| l.0)
        )
    );
    println!(
        "{}",
        summary(
            "VM start to the DHCP lease being known to the engine (n=10)",
            &mut column(|l| l.1)
        )
    );
    println!(
        "{}",
        summary(
            "the agent's first DISCOVER to the address being set (n=10)",
            &mut column(|l| l.2)
        )
    );

    let mut vm = Vm::boot(&images.iter().collect::<Vec<_>>(), 2048);
    let mut net = Net::new(&mut vm);
    net.network(&mut vm, "bench", |_| {});
    let peer = net.start(
        &mut vm,
        "peer",
        alpine,
        &on(
            "bench",
            "printf '#!/bin/sh\\ncat >/dev/null\\n' > /sink; chmod +x /sink; nc -lk -p 5001 -e /sink & sleep 3000",
        ),
    );
    for round in 0..2 {
        let mut none: Vec<Duration> = (0..10)
            .map(|n| {
                first_output(
                    &mut vm,
                    &mut net,
                    alpine,
                    &format!("n{round}{n}"),
                    None,
                    "echo hi",
                )
            })
            .collect();
        let mut one: Vec<Duration> = (0..10)
            .map(|n| {
                first_output(
                    &mut vm,
                    &mut net,
                    alpine,
                    &format!("o{round}{n}"),
                    Some("bench"),
                    "echo hi",
                )
            })
            .collect();
        let mut dns: Vec<Duration> = (0..10)
            .map(|n| {
                first_output(
                    &mut vm,
                    &mut net,
                    alpine,
                    &format!("d{round}{n}"),
                    Some("bench"),
                    "nslookup peer | grep -A1 Name: | tail -1",
                )
            })
            .collect();
        println!(
            "{}",
            summary(
                "alpine `echo hi`, start to first output, no network plan (n=10)",
                &mut none
            )
        );
        println!(
            "{}",
            summary(
                "the same on one network: veth, addresses, DNS server, firewall and views replaced (n=10)",
                &mut one
            )
        );
        println!(
            "{}",
            summary(
                "start to the first DNS answer printed (`nslookup peer`) (n=10)",
                &mut dns
            )
        );
    }
    let a = net.start(&mut vm, "a", alpine, &on("bench", "sleep 3000"));
    let peer_ip = net
        .nets
        .state
        .endpoints_of("peer")
        .first()
        .and_then(|e| e.ipv4)
        .unwrap()
        .to_string();
    let gateway = net
        .nets
        .state
        .network("bench")
        .and_then(|n| n.ipv4.as_ref())
        .map(|s| s.gateway.to_string())
        .unwrap();
    println!(
        "ping, 200 at 10 ms: container to container: {}",
        ping(&mut vm, &mut net, alpine, "a", &peer_ip)
    );
    println!(
        "ping, 200 at 10 ms: container to its gateway: {}",
        ping(&mut vm, &mut net, alpine, "a", &gateway)
    );
    if let Some(router) = net.uplink.router {
        println!(
            "ping, 200 at 10 ms: container to the Mac: {}",
            ping(&mut vm, &mut net, alpine, "a", &router.to_string())
        );
    }
    let sink = net.start(
        &mut vm,
        "sink",
        alpine,
        &ContainerRequest {
            network_mode: NetworkMode::Host,
            ..shell("printf '#!/bin/sh\\ncat >/dev/null\\n' > /sink; chmod +x /sink; nc -lk -p 5001 -e /sink & sleep 3000")
        },
    );
    std::thread::sleep(Duration::from_millis(300));
    for run in 0..3 {
        let between = push(&mut vm, &mut net, alpine, "a", &peer_ip, 4096);
        let to_host = push(&mut vm, &mut net, alpine, "a", &gateway, 4096);
        println!(
            "    run {run}: 4 GiB of zeros by TCP (dd | nc): container to container {between:.0} MiB/s, container to the VM's own namespace {to_host:.0} MiB/s"
        );
    }
    for (name, stdio) in [("sink", sink), ("a", a), ("peer", peer)] {
        net.stop(&mut vm, name, &stdio);
    }
    dialled_servers(&mut vm, &mut net, images);
    vm.shutdown();
}
