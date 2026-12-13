//! Container networking in the VM: the uplink, networks, interfaces, names, isolation, published ports.

use std::process::Command;
use std::time::{Duration, Instant};

use doze_containers_proto::StreamTicket;
use doze_containers_proto::guest::{Answer, Op, UplinkInfo};
use doze_guest::client::engine::Networks;
use doze_runspec::net::NetworkRequest;
use doze_runspec::{ContainerRequest, NetworkMode};

use crate::scenarios::Tally;
use crate::{Image, Vm, shell};

/// Waits for the VM's lease and gives what it says.
pub(crate) fn uplink(vm: &mut Vm) -> UplinkInfo {
    let began = Instant::now();
    loop {
        let Ok(Answer::Uplink(info)) = vm.call(Op::Uplink) else {
            panic!("uplink")
        };
        if info.address.is_some()
            || info.failed.is_some()
            || began.elapsed() > Duration::from_secs(25)
        {
            return info;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A VM with its uplink known and an engine's network state over it.
pub(crate) struct Net {
    pub nets: Networks,
    pub uplink: UplinkInfo,
    serial: u8,
}

impl Net {
    pub(crate) fn new(vm: &mut Vm) -> Self {
        let uplink = uplink(vm);
        let resolv: String = uplink
            .resolvers
            .iter()
            .map(|r| format!("nameserver {r}\n"))
            .collect();
        let own = uplink.address.iter().map(|a| a.address()).collect();
        let mut nets = Networks::new(&mut vm.client, resolv.as_bytes(), own).unwrap();
        if let Some(address) = uplink.address {
            nets.host_routes.push(address.network());
        }
        Self {
            nets,
            uplink,
            serial: 0,
        }
    }

    pub(crate) fn network(
        &mut self,
        vm: &mut Vm,
        name: &str,
        edit: impl FnOnce(&mut NetworkRequest),
    ) -> String {
        let mut request = NetworkRequest {
            name: name.to_owned(),
            id: format!("{name:0<12}"),
            ..NetworkRequest::default()
        };
        edit(&mut request);
        let made = self
            .nets
            .create(&mut vm.client, &request)
            .unwrap_or_else(|f| panic!("network {name}: {}", f.message));
        made.subnets()
            .map(|s| s.subnet.to_string())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Prepares and starts `name` with its network plan; the id is the name.
    pub(crate) fn start(
        &mut self,
        vm: &mut Vm,
        name: &str,
        image: &Image,
        request: &ContainerRequest,
    ) -> StreamTicket {
        self.serial += 1;
        let plan = self
            .nets
            .join(
                &mut vm.client,
                name,
                name,
                request,
                [0x02, 0xd0, 0x2e, 0, 0, self.serial],
            )
            .unwrap_or_else(|f| panic!("join {name}: {}", f.message));
        vm.prepare(name, image);
        let spec = vm.spec(name, image, request).with_net(plan);
        vm.start(name, spec)
            .unwrap_or_else(|f| panic!("start {name}: {}", f.message))
    }

    /// Runs `script` in a new container on `network` to its end.
    pub(crate) fn run(
        &mut self,
        vm: &mut Vm,
        name: &str,
        image: &Image,
        network: &NetworkMode,
        script: &str,
    ) -> (i32, String, String) {
        let request = ContainerRequest {
            network_mode: network.clone(),
            ..shell(script)
        };
        let stdio = self.start(vm, name, image, &request);
        let exit = vm
            .client
            .wait_exit(&stdio)
            .unwrap_or_else(|f| panic!("{name}: {} {}", f.message, vm.client.stderr(&stdio)));
        let out = (
            exit.code,
            vm.client.stdout(&stdio),
            vm.client.stderr(&stdio),
        );
        self.nets.leave(&mut vm.client, name).unwrap();
        vm.release(name);
        out
    }

    /// Runs `script` in a running container.
    pub(crate) fn exec(
        &mut self,
        vm: &mut Vm,
        container: &str,
        image: &Image,
        script: &str,
    ) -> (i32, String, String) {
        let spec = vm.spec(container, image, &shell(script));
        let stdio = vm
            .exec(container, spec)
            .unwrap_or_else(|f| panic!("exec in {container}: {}", f.message));
        let exit = vm.client.wait_exit(&stdio).unwrap();
        (
            exit.code,
            vm.client.stdout(&stdio),
            vm.client.stderr(&stdio),
        )
    }

    /// `docker network connect` and `disconnect` for a running container.
    pub(crate) fn connect(&mut self, vm: &mut Vm, container: &str, network: &str) {
        self.nets
            .connect(&mut vm.client, container, network)
            .unwrap_or_else(|f| panic!("connect: {}", f.message));
    }

    pub(crate) fn disconnect(&mut self, vm: &mut Vm, container: &str, network: &str) {
        self.nets
            .disconnect(&mut vm.client, container, network)
            .unwrap_or_else(|f| panic!("disconnect: {}", f.message));
    }

    pub(crate) fn stop(&mut self, vm: &mut Vm, name: &str, stdio: &StreamTicket) {
        crate::scenarios::signal(vm, name, 9, true);
        let _ = vm.client.wait_exit(stdio);
        self.nets.leave(&mut vm.client, name).unwrap();
        vm.release(name);
    }
}

fn named(name: &str) -> NetworkMode {
    NetworkMode::Named(name.to_owned())
}

/// Step 1: the VM's own network.
fn the_vm_itself(vm: &mut Vm, net: &mut Net, alpine: &Image, t: &mut Tally) {
    let info = net.uplink.clone();
    println!("    uplink: {info:?}");
    t.check(
        "the VM has an address from DHCP",
        info.address.is_some() && info.router.is_some() && !info.resolvers.is_empty(),
        &info,
    );
    let (Some(address), Some(router)) = (info.address, info.router) else {
        return;
    };
    let script = format!(
        "ip -4 -o addr show {0}; ip route; ping -c 2 -W 2 {router} | tail -2; wget -q -T 5 -O - http://{router}:1 2>&1 | head -1",
        info.interface
    );
    let (code, out, err) = net.run(vm, "host-view", alpine, &NetworkMode::Host, &script);
    println!(
        "{}",
        out.lines()
            .map(|l| format!("      {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    t.check(
        "a container in the VM's own namespace sees the address and the default route",
        out.contains(&address.address().to_string())
            && out.contains(&format!("default via {router}")),
        (code, &err),
    );
    t.check(
        "the VM reaches the Mac (ping to the router address)",
        out.contains("2 packets received") || out.contains("1 packets received"),
        &out,
    );
    let ping = Command::new("ping")
        .args(["-c", "2", "-t", "3", &address.address().to_string()])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&ping.stdout).into_owned();
    println!(
        "      from the Mac: {}",
        text.lines().rev().take(2).collect::<Vec<_>>().join(" | ")
    );
    t.check(
        "the Mac reaches the VM (ping to its address)",
        ping.status.success(),
        &text,
    );
    let (_, out, _) = net.run(
        vm,
        "internet",
        alpine,
        &NetworkMode::Host,
        "ping -c 1 -W 3 1.1.1.1 >/dev/null 2>&1 && echo reached || echo no-internet",
    );
    println!("      the internet by address (1.1.1.1): {}", out.trim());
}

/// Step 2: a network, two containers, what each sees.
fn one_network(vm: &mut Vm, net: &mut Net, alpine: &Image, t: &mut Tally) {
    let subnet = net.network(vm, "n1", |_| {});
    let Ok(Answer::Networks(listed)) = vm.call(Op::NetworkList) else {
        panic!()
    };
    t.check(
        "the network is listed with its bridge",
        listed
            .iter()
            .any(|n| n.spec.name == "n1" && n.spec.bridge.starts_with("br-")),
        &listed,
    );
    let a = net.start(
        vm,
        "a",
        alpine,
        &ContainerRequest {
            network_mode: named("n1"),
            ..shell("sleep 300")
        },
    );
    let plan = net
        .nets
        .state
        .endpoints_of("a")
        .first()
        .map(|e| (e.ipv4, e.mac))
        .unwrap();
    let (code, out, err) = net.exec(vm, "a", alpine, "ip -o link show eth0; ip -4 -o addr show eth0; ip route; ip -o addr show lo | head -1; cat /proc/sys/net/ipv4/ip_unprivileged_port_start");
    println!(
        "{}",
        out.lines()
            .map(|l| format!("      {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let address = plan.0.unwrap().to_string();
    let mac = plan.1.to_string();
    t.check(
        "eth0 has the planned address, Ethernet address, MTU and default route",
        out.contains(&format!("inet {address}/16"))
            && out.to_lowercase().contains(&mac.to_lowercase())
            && out.contains("mtu 1500")
            && out.contains("default via"),
        (code, &subnet, &mac, &err),
    );
    t.check(
        "the namespace has Docker's settings",
        out.trim_end().ends_with('0'),
        &out,
    );
    let (_, out, _) = net.run(
        vm,
        "b",
        alpine,
        &named("n1"),
        &format!(
            "ping -c 2 -W 2 {address} | tail -2; ip -4 -o addr show eth0 | awk '{{print $4}}'"
        ),
    );
    println!(
        "{}",
        out.lines()
            .map(|l| format!("      {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    t.check(
        "a second container on the network reaches the first by address",
        out.contains("2 packets received"),
        &out,
    );
    let Ok(Answer::Networks(listed)) = vm.call(Op::NetworkList) else {
        panic!()
    };
    let on = listed
        .iter()
        .find(|n| n.spec.name == "n1")
        .map(|n| n.endpoints.clone());
    t.check(
        "the network lists its endpoint",
        on == Some(vec![("a".into(), "eth0".into())]),
        &on,
    );
    let refused = vm
        .call(Op::NetworkRemove { name: "n1".into() })
        .unwrap_err();
    t.check(
        "a network with an endpoint cannot be removed",
        refused.message.contains("active endpoints"),
        &refused.message,
    );
    net.stop(vm, "a", &a);
    t.check(
        "and can once the container is gone",
        net.nets.remove(&mut vm.client, "n1").is_ok(),
        (),
    );
}

/// A one-page HTTP server from what alpine has (its busybox has no httpd): nc, and one shell per connection.
pub(crate) const HTTP_SERVER: &str = r#"printf '#!/bin/sh\nwhile read line; do [ ${#line} -le 1 ] && break; done\nprintf "HTTP/1.0 200 OK\\r\\nContent-Length: 15\\r\\n\\r\\nhello from web\\n"\n' > /serve; chmod +x /serve; exec nc -lk -p 80 -e /serve"#;

pub(crate) fn run(images: &[Image]) {
    let [alpine, node, postgres] = images else {
        panic!()
    };
    let mut vm = Vm::boot(&[alpine, node, postgres], 1024);
    let mut t = Tally::new();
    let mut net = Net::new(&mut vm);
    println!("networking");
    the_vm_itself(&mut vm, &mut net, alpine, &mut t);
    one_network(&mut vm, &mut net, alpine, &mut t);
    crate::netnames::dialled(&mut vm, &mut net, (alpine, node), &mut t);
    crate::netudp::udp(&mut vm, &mut net, (alpine, node), &mut t);
    crate::netnames::names(&mut vm, &mut net, alpine, &mut t);
    crate::netfirewall::isolation(&mut vm, &mut net, alpine, &mut t);
    crate::netfirewall::published(&mut vm, &mut net, alpine, &mut t);
    crate::netfirewall::postgres_by_name(&mut vm, &mut net, postgres, &mut t);
    crate::netsec::dns_under_load(&mut vm, &mut net, alpine, node, &mut t);
    crate::netsec::forgery(&mut vm, &mut net, alpine, node, &mut t);
    crate::netfirewall::nothing_leaks(&mut vm, &mut net, alpine, &mut t);
    vm.shutdown();
    t.finish();
}
