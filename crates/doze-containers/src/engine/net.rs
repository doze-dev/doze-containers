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

use doze_containers_proto::guest::{NetworkSpec, Op, UplinkInfo};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::net::{
    Cidr, ConnectRequest, DnsView, EPHEMERAL, NetInputs, NetPlan, Network, dns_view, net_plan,
    policy, publish,
};
use doze_runspec::{ContainerRequest, DnsOverrides, NetworkMode, PortMapping};

use super::{Engine, Inner, fault};
use crate::agent::Agent;
use crate::state::ContainerRecord;

mod adopt;
mod uplink;

/// The names containers know the Mac by: Docker Desktop's two (`host.docker.internal`, also Lima's and
/// OrbStack's; `gateway.docker.internal`, "the gateway IP of the Docker VM", which here is the same address) and
/// Podman's. Each is the Mac's address in the VM (the router) unless the container names it itself (`--add-host`).
/// In the VM a TCP connection to that address reaches the Mac's loopback first (the agent's `hostloop`).
pub const HOST_NAMES: [&str; 3] = [
    "host.docker.internal",
    "gateway.docker.internal",
    "host.containers.internal",
];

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

/// In the VM, a DNS server's questions for the engine host's resolvers go to the VM's own (an empty `upstream`), which
/// the agent hands to the Mac's resolver (`doze-guest`'s `hostdns`): the VM's resolver, the Mac's NAT, answers
/// nothing for its first seconds after a boot. Resolvers a container names itself (`--dns`) are asked as named.
///
/// On the default bridge alone (no zone) a container asks the resolvers of its `resolv.conf` itself, as under Docker,
/// and what still comes to its server is what it sent to the router: a question for the Mac.
fn vm_upstream(view: &mut DnsView, request: &ContainerRequest) {
    if request.dns.is_empty() || view.zones.is_empty() {
        view.upstream.clear();
    }
}

/// [`vm_upstream`] for a plan. A container on the default bridge with `--dns` has a view of its own, with no names
/// in it: with none the agent takes every resolver of the `resolv.conf` for the VM's own and has the Mac answer in
/// its place, which is right only for the resolvers the engine wrote there.
fn vm_resolvers(mut plan: NetPlan, hosted: bool, request: &ContainerRequest) -> NetPlan {
    if hosted {
        return plan;
    }
    if plan.dns.is_none() && !plan.interfaces.is_empty() && !request.dns.is_empty() {
        plan.dns = Some(DnsView {
            forward: true,
            ..DnsView::default()
        });
    }
    if let Some(view) = plan.dns.as_mut() {
        vm_upstream(view, request);
    }
    plan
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
    if !mac.is_empty() && !matches!(request.network_mode, NetworkMode::None) {
        for name in HOST_NAMES {
            let named = extra_hosts
                .iter()
                .any(|h| h.starts_with(&format!("{name}:")));
            if !named {
                extra_hosts.push(format!("{name}:host-gateway"));
            }
        }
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
    .map(|plan| vm_resolvers(plan, inner.hosted, request))
    .map_err(invalid)
}

impl<F: Fs> Engine<F> {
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
                // frozen container would hold one it never answers). So does each port that
                // takes no connections yet: the kernel would have them refused, and the relay holds them
                // (`publish_in_kernel` sends this again once it does).
                state.published.retain(|p| {
                    let record = inner.store.containers.get(&p.container);
                    let stays = record.is_none_or(|c| {
                        matches!(c.sleep, doze_containers_proto::control::Sleep::Default)
                    });
                    let run = inner.runtime.get(&p.container);
                    stays && run.is_some_and(|r| r.accepts(p))
                });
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
            let mut wanted = policy(&state, &own);
            if self.names_lock().on() {
                wanted.named = named(&inner, &state);
            }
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
            // In the VM, none: the agent asks the Mac (`vm_resolvers`).
            let resolvers = if inner.hosted {
                inner
                    .uplink
                    .as_ref()
                    .map(|u| u.resolvers.clone())
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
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
                    let mut view = dns_view(&inner.store.net.state, &id, &servers, &resolvers);
                    if !inner.hosted {
                        vm_upstream(&mut view, request);
                    }
                    Some((id.clone(), view))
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
                self.port_allocated(&mut inner, record, ports);
                inner.store.net.state.remove_container(&record.id);
            }
            super::written(inner.store.save_net(false), "the networks");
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
            super::written(inner.store.save_net(false), "the networks");
            inner.agent.clone()
        };
        if let Some(agent) = agent {
            let _ = self.firewall(&agent);
            self.refresh_names(&agent, id);
        }
    }
}

/// The containers whose every TCP port the agent's dial port may reach: each one the engine may name (not a doze
/// stack's, nor one with `dev.doze.names=off`), at its first IPv4 address. Names are reached through the engine
/// alone, so no firewall rule comes of it.
fn named<F: Fs>(
    inner: &Inner<F>,
    state: &doze_runspec::net::NetState,
) -> Vec<doze_runspec::net::Named> {
    let mut out: Vec<doze_runspec::net::Named> = Vec::new();
    for e in &state.endpoints {
        let Some(ip) = e.ipv4 else { continue };
        let Some(record) = inner.store.containers.get(&e.container) else {
            continue;
        };
        let labels = &record.request.labels;
        let nameless =
            labels.contains_key(super::names::STACK_LABEL) || super::names::names_off(labels);
        if nameless || out.iter().any(|n| n.container == e.container) {
            continue;
        }
        out.push(doze_runspec::net::Named {
            container: e.container.clone(),
            container_ip: ip,
        });
    }
    out
}
