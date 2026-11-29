//! Networking in the VM: what a container cannot do to the network or to other containers' names, and the
//! DNS server under load.

use std::time::{Duration, Instant};

use doze_runspec::{ContainerRequest, NetworkMode};

use crate::net::Net;
use crate::scenarios::Tally;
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

fn meminfo(vm: &mut Vm, net: &mut Net, alpine: &Image, name: &str) -> (u64, u64) {
    let out = net
        .run(
            vm,
            name,
            alpine,
            &NetworkMode::Host,
            "grep -E '^(AnonPages|MemAvailable)' /proc/meminfo | awk '{print $2}' | tr '\\n' ' '",
        )
        .1;
    let numbers: Vec<u64> = out
        .split_whitespace()
        .filter_map(|w| w.parse().ok())
        .collect();
    (numbers[1], numbers[0])
}

/// 10,000 questions, a hundred at a time, one in ten passed on to the outside.
pub(crate) fn dns_under_load(
    vm: &mut Vm,
    net: &mut Net,
    alpine: &Image,
    node: &Image,
    t: &mut Tally,
) {
    net.network(vm, "load", |_| {});
    let target = net.start(vm, "t1", alpine, &on("load", "sleep 3000"));
    let t1 = ip_of(net, "t1");
    // Before the resolver below starts: it is a process of its own, not the agent's.
    let (available, anon) = meminfo(vm, net, alpine, "mem0");
    // The questions passed on go to a resolver in a container of this VM (`--dns`), not to the Mac's: a load
    // test of forwarding should not load the host's DNS service with a thousand questions.
    let resolver_request = ContainerRequest {
        network_mode: named("load"),
        entrypoint: Some(vec!["node".into(), "-e".into(), crate::netudp::DNS.into()]),
        command: Some(vec![]),
        ..ContainerRequest::default()
    };
    let resolver = net.start(vm, "upstream", node, &resolver_request);
    vm.client
        .wait_output(&resolver, |o| o.stdout.windows(5).any(|w| w == b"ready"))
        .unwrap();
    let upstream = ip_of(net, "upstream");
    let script = "const {Resolver} = require('dns').promises; const r = new Resolver({timeout: 5000, tries: 2}); r.setServers(['127.0.0.11']); (async () => { let ok = 0, passed = 0, bad = 0, failed = 0; const began = Date.now(); for (let b = 0; b < 100; b++) { await Promise.all(Array.from({length: 100}, (_, i) => { const name = i % 10 == 9 ? 'udp.doze.test' : 't1'; return r.resolve4(name).then(a => { if (name == 't1') { if (a.length == 1 && a[0] == process.env.T1) ok++; else bad++; } else if (a.length == 1 && a[0] == '10.9.8.7') passed++; else bad++; }).catch(() => failed++); })); } console.log(`${ok} ${passed} ${bad} ${failed} ${Date.now() - began}`); })()";
    let request = ContainerRequest {
        network_mode: named("load"),
        env: vec![format!("T1={t1}")],
        dns: vec![upstream.clone()],
        entrypoint: Some(vec!["node".into(), "-e".into(), script.into()]),
        command: Some(vec![]),
        ..ContainerRequest::default()
    };
    let patience = std::mem::replace(&mut vm.client.patience, Duration::from_secs(300));
    let began = Instant::now();
    let stdio = net.start(vm, "asker", node, &request);
    let exit = vm.client.wait_exit(&stdio).unwrap();
    vm.client.patience = patience;
    let out = vm.client.stdout(&stdio);
    let numbers: Vec<u64> = out
        .split_whitespace()
        .filter_map(|w| w.parse().ok())
        .collect();
    net.nets.leave(&mut vm.client, "asker").unwrap();
    vm.release("asker");
    net.stop(vm, "upstream", &resolver);
    let (available_after, anon_after) = meminfo(vm, net, alpine, "mem1");
    println!(
        "    10,000 questions, 100 at a time: {out:?} (answered locally, passed on and answered, wrong, failed, ms); whole container {:?}",
        began.elapsed()
    );
    println!(
        "    the guest's memory: AnonPages (every process's own memory, the agent's included) {available} kB before, {available_after} kB after; MemAvailable {anon} kB before, {anon_after} kB after (the node image's files are now cached)"
    );
    let [ok, passed, bad, failed, _ms] = numbers[..] else {
        panic!("{out} {}", vm.client.stderr(&stdio))
    };
    t.check(
        "every local question got the one right address",
        exit.code == 0 && ok == 9000 && bad == 0,
        &out,
    );
    t.check(
        "the questions passed on were answered",
        passed + failed == 1000 && failed <= 10,
        &out,
    );
    t.check(
        "the agent holds no more memory after than before",
        available_after < available + 2048,
        (available, available_after),
    );
    net.stop(vm, "t1", &target);
    net.nets.remove(&mut vm.client, "load").unwrap();
}

/// What a container cannot do: forge answers for others, speak from an address that is not its network's,
/// or change its own network settings without the capability.
pub(crate) fn forgery(vm: &mut Vm, net: &mut Net, alpine: &Image, node: &Image, t: &mut Tally) {
    net.network(vm, "red", |_| {});
    net.network(vm, "blue", |_| {});
    let victim = net.start(vm, "victim", alpine, &on("red", "sleep 3000"));
    let target = net.start(vm, "target", alpine, &on("red", "sleep 3000"));
    let far = net.start(vm, "far", alpine, &on("blue", "sleep 3000"));
    let (target_ip, far_ip) = (ip_of(net, "target"), ip_of(net, "far"));
    // 1. A flood of forged answers at the DNS server: 20,000 packets that say `target` is 6.6.6.6.
    let flood = "const s = require('dgram').createSocket('udp4'); const name = Buffer.from([6, ...Buffer.from('target'), 0]); let sent = 0; const one = id => Buffer.concat([Buffer.from([id >> 8, id & 255, 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]), name, Buffer.from([0, 1, 0, 1, 0xc0, 12, 0, 1, 0, 1, 0, 0, 2, 88, 0, 4, 6, 6, 6, 6])]); const go = () => { for (let i = 0; i < 500 && sent < 20000; i++, sent++) s.send(one(sent & 65535), 53, '127.0.0.11'); if (sent < 20000) setImmediate(go); else setTimeout(() => { console.log('sent', sent); s.close(); }, 200); }; go();";
    let attacker = ContainerRequest {
        network_mode: named("red"),
        entrypoint: Some(vec!["node".into(), "-e".into(), flood.into()]),
        command: Some(vec![]),
        ..ContainerRequest::default()
    };
    let stdio = net.start(vm, "forger", node, &attacker);
    let asked: Vec<String> = (0..5)
        .map(|_| {
            net.exec(
                vm,
                "victim",
                alpine,
                "nslookup target | grep -A1 Name: | tail -1",
            )
            .1
            .trim()
            .to_owned()
        })
        .collect();
    let exit = vm.client.wait_exit(&stdio).unwrap();
    let said = vm.client.stdout(&stdio);
    net.nets.leave(&mut vm.client, "forger").unwrap();
    vm.release("forger");
    let after = net
        .exec(
            vm,
            "victim",
            alpine,
            "nslookup target | grep -A1 Name: | tail -1",
        )
        .1;
    let right = format!("Address: {target_ip}");
    t.check(
        "20,000 forged answers sent at 127.0.0.11 change nobody's answers",
        exit.code == 0
            && said.contains("sent 20000")
            && asked.iter().all(|a| *a == right)
            && after.trim() == right,
        (&asked, &said),
    );
    // 2. A privileged container (it may give itself any address) speaking from addresses that are not its
    //    network's. `vmtest spoof-probe` runs the same with no rules, where all three arrive.
    let heard = spoofed(vm, net, alpine, "red");
    println!("    the VM heard (as the resolver, from no network, honestly): {heard:?}");
    t.check(
        "a packet from a container's own address reaches the VM (the control)",
        heard.2,
        heard,
    );
    t.check("a packet claiming the resolver's address, or an address of no network, never reaches a socket of the VM", !heard.0 && !heard.1, heard);
    let cross = format!(
        "ip addr add 172.31.99.98/32 dev eth0; ping -c 1 -W 1 -I 172.31.99.98 {far_ip} >/dev/null 2>&1 && echo crossed || echo stopped"
    );
    let request = ContainerRequest {
        privileged: true,
        ..on("red", &cross)
    };
    let stdio = net.start(vm, "crosser", alpine, &request);
    vm.client.wait_exit(&stdio).unwrap();
    let said = vm.client.stdout(&stdio);
    net.nets.leave(&mut vm.client, "crosser").unwrap();
    vm.release("crosser");
    t.check(
        "a source address of no network does not get a container across networks",
        said.contains("stopped"),
        &said,
    );
    // 3. A default container has no say over its own network.
    let script = "ip addr add 10.9.9.9/32 dev eth0 2>&1; ip route add 10.0.0.0/8 dev eth0 2>&1; ip link set eth0 down 2>&1; ip link add x type veth 2>&1; ip -4 -o addr show eth0 | wc -l; grep CapEff /proc/self/status";
    let (_, out, _) = net.exec(vm, "victim", alpine, script);
    println!(
        "{}",
        out.lines()
            .map(|l| format!("      {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    t.check("a default container cannot add an address or a route, take its interface down, or make one", out.matches("Operation not permitted").count() == 4 && out.contains("\n1\n"), &out);
    for (name, stdio) in [("far", far), ("target", target), ("victim", victim)] {
        net.stop(vm, name, &stdio);
    }
    for network in ["red", "blue"] {
        net.nets.remove(&mut vm.client, network).unwrap();
    }
}

/// A privileged container on `network` (it may give itself any address) sends one datagram to the VM's own
/// address from each of three sources: the VM's resolver's address, an address of no network, and its own.
/// Gives which of them a socket in the VM's namespace heard.
pub(crate) fn spoofed(
    vm: &mut Vm,
    net: &mut Net,
    alpine: &Image,
    network: &str,
) -> (bool, bool, bool) {
    let vm_address = net
        .uplink
        .address
        .map(|a| a.address().to_string())
        .unwrap_or_default();
    let router = net.uplink.router.map(|r| r.to_string()).unwrap_or_default();
    let listen = "for p in 40001 40002 40003; do (timeout 7 nc -u -l -p $p > /tmp/heard$p 2>/dev/null &) ; done; sleep 8; cat /tmp/heard4000*; echo end";
    let ear = net.start(
        vm,
        "ear",
        alpine,
        &ContainerRequest {
            network_mode: NetworkMode::Host,
            ..shell(listen)
        },
    );
    std::thread::sleep(Duration::from_millis(700));
    let own = "ip -4 -o addr show eth0 | awk '{print $4}' | cut -d/ -f1 | head -1";
    let script = format!(
        "me=$({own}); ip addr add {router}/32 dev eth0; ip addr add 172.31.99.99/32 dev eth0; \
         echo forged-resolver | nc -u -w 1 -s {router} -p 53 {vm_address} 40001; \
         echo forged-nowhere | nc -u -w 1 -s 172.31.99.99 -p 53 {vm_address} 40002; \
         echo honest | nc -u -w 1 -s $me -p 53 {vm_address} 40003; echo sent"
    );
    let request = ContainerRequest {
        privileged: true,
        network_mode: NetworkMode::Named(network.to_owned()),
        ..shell(&script)
    };
    let stdio = net.start(vm, "spoofer", alpine, &request);
    vm.client.wait_exit(&stdio).unwrap();
    assert!(
        vm.client.stdout(&stdio).contains("sent"),
        "{}",
        vm.client.stderr(&stdio)
    );
    net.nets.leave(&mut vm.client, "spoofer").unwrap();
    vm.release("spoofer");
    vm.client.wait_exit(&ear).unwrap();
    let heard = vm.client.stdout(&ear);
    net.nets.leave(&mut vm.client, "ear").unwrap();
    vm.release("ear");
    assert!(heard.contains("end"), "{heard}");
    (
        heard.contains("forged-resolver"),
        heard.contains("forged-nowhere"),
        heard.contains("honest"),
    )
}

/// `vmtest spoof-probe`: the same packets on a VM where the firewall was never sent. All three are heard:
/// nothing but the rules stops a forged source (and of the rules only the `guard` chain looks at the source
/// of a packet from a bridge to the VM itself: the input chain accepts it).
pub(crate) fn spoof_probe(images: &[Image]) {
    let [alpine, ..] = images else { panic!() };
    let mut vm = Vm::boot(&[alpine], 1024);
    let mut net = Net::new(&mut vm);
    net.nets.without_firewall = true;
    net.network(&mut vm, "red", |_| {});
    let heard = spoofed(&mut vm, &mut net, alpine, "red");
    println!(
        "with no firewall, the VM heard (as the resolver, from no network, honestly): {heard:?}"
    );
    assert_eq!(
        heard,
        (true, true, true),
        "without the rules every one of them arrives"
    );
    vm.shutdown();
}
