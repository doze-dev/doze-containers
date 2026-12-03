//! Container networking, on `doze-runspec`'s network state: the engine keeps the state and decides; the agent is
//! told what to make (`network-create`), who may talk to whom (`firewall`, only when that changes) and what each
//! container's DNS server answers (`dns-replace`, whenever names change).
//!
//! What lives where: networks are stored and survive everything. Endpoints (a container's address on a network)
//! and published ports exist while the container runs; a VM that stops takes them all. What the agent holds is
//! rebuilt from the state after every wake, and compared with `network-list` when a daemon comes back to a VM
//! that kept running.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, NetworkSpec, Op, UplinkInfo};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::net::{
    Cidr, ConnectRequest, EPHEMERAL, NetInputs, NetPlan, Network, dns_view, net_plan, policy,
    publish,
};
use doze_runspec::{ContainerRequest, DnsOverrides, NetworkMode, PortMapping};

use super::{Engine, Inner, fault};
use crate::agent::Agent;
use crate::state::ContainerRecord;

/// The name containers know the Mac by, as Docker Desktop and Lima have it.
pub const HOST_NAME: &str = "host.docker.internal";

pub(crate) fn invalid(e: impl std::fmt::Display) -> Fault {
    let text = e.to_string();
    let code = if text.contains("not found") {
        ErrorCode::NotFound
    } else if text.contains("already exists")
        || text.contains("active endpoints")
        || text.contains("already allocated")
    {
        ErrorCode::Conflict
    } else {
        ErrorCode::Invalid
    };
    fault(code, text)
}

/// What the agent is told to make for a network.
fn spec_of(network: &Network) -> NetworkSpec {
    let addresses = network
        .subnets()
        .filter_map(|s| Cidr::new(s.gateway, s.subnet.prefix()))
        .collect();
    NetworkSpec {
        name: network.name.clone(),
        bridge: network.bridge_name(),
        addresses,
        mtu: network.mtu(),
        inter_container: network.inter_container(),
    }
}

fn resolv_conf(uplink: &UplinkInfo) -> Vec<u8> {
    uplink
        .resolvers
        .iter()
        .map(|r| format!("nameserver {r}\n"))
        .collect::<String>()
        .into_bytes()
}

/// The plan of one container's networking from the state as it is.
pub(crate) fn plan_of<F: Fs>(
    inner: &Inner<F>,
    id: &str,
    request: &ContainerRequest,
) -> Result<NetPlan, Fault> {
    let uplink = inner.uplink.clone().unwrap_or_default();
    let hostname = request
        .hostname
        .clone()
        .unwrap_or_else(|| id.chars().take(12).collect());
    // The Mac, as a container sees it: the VM's own router, reached through the VM's masquerade. On a Linux host,
    // the host itself at the default bridge's address.
    let mac: Vec<IpAddr> = if inner.hosted {
        super::hosted::host_gateway(&inner.store.net.state)
            .into_iter()
            .collect()
    } else {
        uplink.router.into_iter().collect()
    };
    let mut extra_hosts = request.extra_hosts.clone();
    let named = extra_hosts
        .iter()
        .any(|h| h.starts_with(&format!("{HOST_NAME}:")));
    if !mac.is_empty() && !named && !matches!(request.network_mode, NetworkMode::None) {
        extra_hosts.push(format!("{HOST_NAME}:host-gateway"));
    }
    net_plan(NetInputs {
        state: &inner.store.net.state,
        container: id,
        mode: &request.network_mode,
        hostname: &hostname,
        domainname: request.domainname.as_deref().unwrap_or_default(),
        extra_hosts: &extra_hosts,
        dns: DnsOverrides {
            servers: &request.dns,
            search: &request.dns_search,
            options: &request.dns_options,
        },
        host_resolv_conf: &resolv_conf(&uplink),
        host_gateway: &mac,
    })
    .map_err(invalid)
}

impl<F: Fs> Engine<F> {
    /// What the VM's own interface got from the Mac: its address, the router (which is the Mac) and the
    /// resolvers. The lease arrives some 100 to 500 ms after the VM starts, on the Mac's schedule; a start that
    /// comes before it waits for it here, once, for at most two seconds, and goes on without if there is none.
    fn uplink(self: &Arc<Self>, agent: &Arc<dyn Agent>) -> UplinkInfo {
        if let Some(known) = self.lock().uplink.clone() {
            return known;
        }
        // A Linux host has no lease: its resolvers are read from it, as Docker reads them.
        if self.config.hosted {
            let info = UplinkInfo {
                resolvers: crate::host::resolvers(),
                ..UplinkInfo::default()
            };
            self.lock().uplink = Some(info.clone());
            return info;
        }
        // The lease of the last boot, if there was one: the Mac gives the same router and resolvers every time,
        // so a container is started with those at once and the real lease is looked at when it comes. Only the
        // very first boot of a data directory waits (D20: nothing waits on DHCP that need not).
        let path = self.config.state().join("uplink.json");
        let cached: Option<UplinkInfo> = doze_fs::fs::read_file(&self.fs, &path)
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice(&b).ok());
        if let Some(cached) = cached.filter(|c| c.address.is_some() && self.config.net) {
            self.lock().uplink = Some(cached.clone());
            let (engine, agent) = (Arc::clone(self), Arc::clone(agent));
            let _ = std::thread::Builder::new()
                .name("lease".into())
                .stack_size(128 * 1024)
                .spawn(move || {
                    let real = engine.await_lease(&agent);
                    if real.address.is_some() {
                        engine.lock().uplink = Some(real);
                        // The VM's own address is in the rules: sent again only if it is not what was assumed.
                        let _ = engine.firewall(&agent);
                    }
                });
            return cached;
        }
        self.await_lease(agent)
    }

    /// Asks the agent for the lease until it has one (or has given up, or the VM has no network device), for at
    /// most two seconds, and keeps it for the next boot.
    fn await_lease(&self, agent: &Arc<dyn Agent>) -> UplinkInfo {
        let until = Instant::now() + Duration::from_secs(2);
        let mut last = UplinkInfo::default();
        while Instant::now() < until {
            match agent.call(Op::Uplink) {
                Ok(Answer::Uplink(info)) => last = info,
                _ => break,
            }
            if last.address.is_some()
                || last.failed.is_some()
                || last.interface.is_empty()
                || !self.config.net
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if last.address.is_some() {
            self.lock().uplink = Some(last.clone());
            if let Ok(bytes) = serde_json::to_vec(&last) {
                // A cache of the last lease: not flushed (a power cut only makes the next boot wait for DHCP).
                let _ = crate::state::write_soft(
                    &self.fs,
                    &self.config.state().join("uplink.json"),
                    &bytes,
                );
            }
        }
        last
    }

    /// Sends the firewall if what it should be is not what was sent last.
    ///
    /// One send at a time, from the look at the state to the record of what was sent: two at once could have the
    /// later look compare itself with a record the earlier send had not updated yet, skip, and leave the agent
    /// with the earlier (older) policy. A `docker restart` did that: the old run's exit sent a policy without
    /// the container's ports while the new run's start found the policy unchanged, and the published port
    /// stayed unreachable (the dial port and the DNAT both follow the policy).
    pub(crate) fn firewall(&self, agent: &Arc<dyn Agent>) -> Result<(), Fault> {
        // A VM with no network device (`--no-net`) has nothing that leads out, and the agent refuses rules for it:
        // its bridges still join containers to each other, with no NAT and no published port in the guest.
        if !self.config.net {
            return Ok(());
        }
        static SENDING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = SENDING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let wanted = {
            let inner = self.lock();
            let own: Vec<IpAddr> = inner
                .uplink
                .iter()
                .filter_map(|u| u.address.map(|a| a.address()))
                .collect();
            // A port the Mac publishes on its loopback only is reached by the engine's relay over the VM's address:
            // in the guest it is published on every address. The VM's address is reachable from this Mac alone
            // (Virtualization.framework's NAT), and the Mac's listener keeps the binding the client asked for.
            let mut state = inner.store.net.state.clone();
            if self.config.hosted {
                // On a Linux host the agent's table translates published ports in the kernel. A container that
                // may sleep keeps the engine's relay: a connection must reach the engine to wake it (and a
                // frozen container would hold one it never answers).
                let sleepers: Vec<&String> = inner
                    .store
                    .containers
                    .values()
                    .filter(|c| !matches!(c.sleep, doze_containers_proto::control::Sleep::Default))
                    .map(|c| &c.id)
                    .collect();
                state
                    .published
                    .retain(|p| !sleepers.contains(&&p.container));
            }
            for published in state.published.iter_mut().filter(|_| !self.config.hosted) {
                if published.host_ip.is_loopback() {
                    published.host_ip = if published.host_ip.is_ipv4() {
                        std::net::Ipv4Addr::UNSPECIFIED.into()
                    } else {
                        std::net::Ipv6Addr::UNSPECIFIED.into()
                    };
                }
            }
            let wanted = policy(&state, &own);
            if inner.policy_sent.as_ref() == Some(&wanted) {
                return Ok(());
            }
            wanted
        };
        agent.call(Op::Firewall {
            policy: wanted.clone(),
        })?;
        self.lock().policy_sent = Some(wanted);
        Ok(())
    }

    /// Every running container with a DNS server of its own gets its view again (names have changed).
    pub(crate) fn refresh_names(&self, agent: &Arc<dyn Agent>, but: &str) {
        let views: Vec<_> = {
            let inner = self.lock();
            let resolvers = inner
                .uplink
                .as_ref()
                .map(|u| u.resolvers.clone())
                .unwrap_or_default();
            let served = |(id, r): (&String, &super::Runtime)| {
                (r.ticket.is_some() && r.embedded_dns && id != but).then(|| id.clone())
            };
            inner
                .runtime
                .iter()
                .filter_map(served)
                .filter_map(|id| {
                    let request = &inner.store.containers.get(&id)?.request;
                    let servers: Vec<IpAddr> =
                        request.dns.iter().filter_map(|s| s.parse().ok()).collect();
                    Some((
                        id.clone(),
                        dns_view(&inner.store.net.state, &id, &servers, &resolvers),
                    ))
                })
                .collect()
        };
        for (container, view) in views {
            let _ = agent.call(Op::DnsReplace { container, view });
        }
    }

    /// Makes sure the agent has the bridge of every network named.
    pub(crate) fn guest_networks(
        &self,
        agent: &Arc<dyn Agent>,
        names: &[String],
    ) -> Result<(), Fault> {
        for name in names {
            let spec = {
                let inner = self.lock();
                if inner.guest_nets.contains(name) {
                    continue;
                }
                inner.store.net.state.network(name).map(spec_of)
            };
            let Some(spec) = spec else {
                return Err(fault(
                    ErrorCode::NotFound,
                    format!("network {name} not found"),
                ));
            };
            // A firewall another program started since the agent did (Docker's first start) is let through too.
            if self.config.hosted {
                crate::hostagent::let_through();
            }
            match agent.call(Op::NetworkCreate(spec)) {
                Ok(_) => {}
                Err(f) if f.code == ErrorCode::Unchanged => {}
                Err(f) => return Err(f),
            }
            self.lock().guest_nets.insert(name.clone());
        }
        Ok(())
    }

    /// A container is about to start: it gets its addresses on its networks (one at a time, so its interfaces
    /// are in the order asked for), its published ports are bound in the state, and its plan is made. The agent
    /// has the bridges, the firewall and everyone else's names before the container exists.
    pub(crate) fn net_join(
        self: &Arc<Self>,
        agent: &Arc<dyn Agent>,
        record: &ContainerRecord,
        ports: &[PortMapping],
    ) -> Result<NetPlan, Fault> {
        self.uplink(agent);
        self.stage("uplink lease known (DHCP)");
        let mut request = record.request.clone();
        if let NetworkMode::Container(other) = &request.network_mode {
            request.network_mode = NetworkMode::Container(self.joinable(other)?);
        }
        let random = crate::util::random_hex(6)
            .ok()
            .and_then(|h| u64::from_str_radix(&h, 16).ok())
            .unwrap_or(0)
            .to_be_bytes();
        let random = [
            random[2], random[3], random[4], random[5], random[6], random[7],
        ];
        let mut connects =
            ConnectRequest::for_container(&request, &record.id, &record.name, random);
        // The aliases a Docker client gave for the networks after the first (the request holds the first's only).
        for connect in connects.iter_mut().skip(1) {
            let path = format!(
                "/NetworkingConfig/EndpointsConfig/{}/Aliases",
                connect.network.replace('~', "~0").replace('/', "~1")
            );
            let aliases = record
                .docker
                .as_ref()
                .and_then(|d| d.pointer(&path))
                .and_then(serde_json::Value::as_array);
            connect.aliases = aliases
                .into_iter()
                .flatten()
                .filter_map(|a| a.as_str().map(str::to_owned))
                .collect();
        }
        let names: Vec<String> = connects.iter().map(|c| c.network.clone()).collect();
        self.guest_networks(agent, &names)?;
        let plan = {
            let mut inner = self.lock();
            inner.store.net.state.remove_container(&record.id);
            let joined = (|| {
                for connect in &connects {
                    inner.store.net.state.connect(connect).map_err(invalid)?;
                }
                let book = &mut inner.store.net;
                publish(
                    &mut book.state,
                    &mut book.cursor,
                    &record.id,
                    ports,
                    EPHEMERAL,
                )
                .map_err(|e| fault(ErrorCode::Internal, e.to_string()))?;
                plan_of(&inner, &record.id, &request)
            })();
            if joined.is_err() {
                inner.store.net.state.remove_container(&record.id);
            }
            let _ = inner.store.save_net(false);
            joined?
        };
        self.firewall(agent)?;
        self.refresh_names(agent, &record.id);
        self.stage("bridge made, firewall sent");
        Ok(plan)
    }

    /// The id of the container whose network namespace `other` names, refused in Moby's words unless it runs.
    fn joinable(&self, other: &str) -> Result<String, Fault> {
        let id = self.resolve(other)?;
        let state = self.lock().store.containers.get(&id).map(|c| {
            (
                c.name.trim_start_matches('/').to_owned(),
                crate::docker::inspect::state_word(c),
            )
        });
        if let Some((name, word)) = state.filter(|(_, w)| !matches!(*w, "running" | "paused")) {
            return Err(fault(
                ErrorCode::Conflict,
                format!(
                    "cannot join network namespace of a non running container: container {name} is {word}"
                ),
            ));
        }
        Ok(id)
    }

    /// A container's process ended: its addresses and ports are free again, and nobody finds it by name.
    pub(crate) fn net_leave(&self, id: &str) {
        let agent = {
            let mut inner = self.lock();
            let had = !inner.store.net.state.endpoints_of(id).is_empty()
                || inner
                    .store
                    .net
                    .state
                    .published
                    .iter()
                    .any(|p| p.container == id);
            if !had {
                return;
            }
            inner.store.net.state.remove_container(id);
            let _ = inner.store.save_net(false);
            inner.agent.clone()
        };
        if let Some(agent) = agent {
            let _ = self.firewall(&agent);
            self.refresh_names(&agent, id);
        }
    }

    /// The VM is gone (or new): nothing has an address, the agent holds no bridge and no rules.
    pub(crate) fn net_reset(&self, inner: &mut Inner<F>) {
        inner.store.net.state.endpoints.clear();
        inner.store.net.state.published.clear();
        inner.guest_nets.clear();
        inner.policy_sent = None;
        inner.uplink = None;
        let _ = inner.store.save_net(false);
    }

    /// Which bridges the agent has, asked of it.
    pub(crate) fn net_adopt_networks(&self, agent: &Arc<dyn Agent>) {
        if let Ok(Answer::Networks(held)) = agent.call(Op::NetworkList) {
            self.lock().guest_nets = held.iter().map(|n| n.spec.name.clone()).collect();
        }
    }

    /// A daemon came back to a VM that kept running: which bridges the agent has is asked, not assumed, and the
    /// firewall is sent again once (what the last daemon sent is not known).
    pub(crate) fn net_adopt(self: &Arc<Self>, agent: &Arc<dyn Agent>) {
        {
            let mut inner = self.lock();
            let running: Vec<String> = inner
                .runtime
                .iter()
                .filter(|(_, r)| r.ticket.is_some())
                .map(|(id, _)| id.clone())
                .collect();
            let known: Vec<String> = inner
                .store
                .net
                .state
                .endpoints
                .iter()
                .map(|e| e.container.clone())
                .collect();
            for id in known.into_iter().filter(|c| !running.contains(c)) {
                inner.store.net.state.remove_container(&id);
            }
        }
        self.uplink(agent);
        let _ = self.firewall(agent);
        // The listeners of published ports lived in the daemon that is gone: they are opened again.
        let published: Vec<(String, String, Vec<doze_runspec::net::Published>)> = {
            let inner = self.lock();
            let of = |id: &String| {
                inner
                    .store
                    .net
                    .state
                    .published
                    .iter()
                    .filter(|p| p.container == *id)
                    .cloned()
                    .collect::<Vec<_>>()
            };
            inner
                .store
                .containers
                .values()
                .map(|c| (c.id.clone(), c.name.clone(), of(&c.id)))
                .filter(|(.., p)| !p.is_empty())
                .collect()
        };
        for (id, name, ports) in published {
            let _ = self.open_ports(&id, &name, &ports);
        }
    }
}
