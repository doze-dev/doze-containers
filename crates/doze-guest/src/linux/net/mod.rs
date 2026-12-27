//! Container networking as the engine planned it: bridges, veth pairs, addresses, routes, the DNS server of
//! each container, the firewall, and connections dialled into containers.
//!
//! Nothing here decides anything. A network is a bridge with the name and addresses the engine gave. An
//! interface is one end of a veth pair, born inside the container's network namespace under its final name
//! (it never exists outside), with the other end a port of the network's bridge. Everything is done with
//! route-netlink messages built in `crate::netlink`; no program is run.
//!
//! What lives where:
//!
//! - in the agent's own namespace: the bridges, the host ends of the veth pairs (`vd<n>`), the firewall, the
//!   sockets that ask upstream resolvers;
//! - in a container's namespace: its interfaces, addresses and routes, and the two listening sockets of its
//!   DNS server (127.0.0.11:53, UDP and TCP), which the agent opens there and serves from its own threads.
//!
//! A container's namespace is reached by a thread that joins it for one piece of work and ends
//! ([`inside`]); the agent's other threads never leave their own.

mod connect;
mod dial;
#[cfg(test)]
mod dial_tests;
mod dialport;
mod dialudp;
mod dialwait;
mod dns;
mod forward;
mod hostdns;
mod hostloop;
#[cfg(test)]
mod hostloop_tests;
mod hostloop_udp;
mod links;
mod marked;

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::os::fd::{AsFd, BorrowedFd};
use std::sync::PoisonError;

use doze_containers_proto::guest::{Answer, NetworkSpec, UplinkInfo};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_runspec::net::{Cidr, DnsView, Interface, NetPlan, Policy};
use rustix::thread::{LinkNameSpaceType, move_into_link_name_space};

pub(crate) use dial::Dials;
pub(crate) use dialport::{Streams, serve as serve_dial_port};

use crate::linux::nl::Rtnl;
use crate::linux::{host, log, uplink};
use crate::netlink::rtnl;

/// Runs `work` on a thread that has joined the network namespace `netns`. The thread ends with the work, so
/// nothing of the agent stays behind in the container's namespace except what `work` opened and returned.
pub(crate) fn inside<T: Send>(
    netns: BorrowedFd<'_>,
    work: impl FnOnce() -> io::Result<T> + Send,
) -> io::Result<T> {
    std::thread::scope(|scope| {
        let joined = scope.spawn(move || {
            move_into_link_name_space(netns, Some(LinkNameSpaceType::Network))?;
            work()
        });
        joined
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("the thread in the network namespace died")))
    })
}

struct Bridge {
    index: u32,
    spec: NetworkSpec,
}

/// What the agent holds for one running container.
struct Attached {
    /// The container's network namespace. Held open, so it must be let go of when the container ends, or the
    /// namespace and every interface in it would stay.
    netns: File,
    /// Its first process, in whose `/proc` entry the namespace's counters are read.
    pid: u32,
    /// Each interface by its name inside: the index of its host end, and its addresses.
    ports: BTreeMap<String, (u32, Vec<IpAddr>)>,
    dns: Option<dns::Server>,
}

/// All of the agent's networking state.
pub(crate) struct Net {
    uplink: uplink::Shared,
    rtnl: Option<Rtnl>,
    bridges: BTreeMap<String, Bridge>,
    containers: BTreeMap<String, Attached>,
    next_port: u64,
    pub(crate) dials: Dials,
    /// In the VM, once a `--network host` container has started: the DNS server and the road to the Mac in the
    /// VM's own namespace (`dns::Server::start_vm`), kept for the VM's life.
    vm_dns: Option<dns::Server>,
}

fn net_fault(what: impl std::fmt::Display, error: &io::Error) -> Fault {
    host(what, error)
}

fn sysctl(key: &str, value: &str) -> io::Result<()> {
    let sound = key.starts_with("net.")
        && !key.contains('/')
        && !key.split('.').any(|part| part.is_empty() || part == "..");
    if !sound {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{key} is not a network setting"),
        ));
    }
    std::fs::write(format!("/proc/sys/{}", key.replace('.', "/")), value)
}

impl Net {
    /// The state of a machine with no networks yet. Forwarding between interfaces is switched on: without it
    /// no container reaches anything but its bridge.
    pub(crate) fn new(uplink: uplink::Shared) -> Self {
        // Frames switched by a bridge are not the firewall's: containers of one network talk at layer 2. A
        // host kernel with br_netfilter loaded would send them through the IP rules; the VM's kernel has no
        // such thing, and on a Linux host these (per namespace) are switched off where they exist.
        //
        // On a real host both are the host's: the bridge netfilter calls are other programs' switches (Docker and
        // Kubernetes turn them on), and IPv6 forwarding on stops the host taking router advertisements, so its
        // own IPv6 addresses would lapse. The firewall's host shape lets switched frames through when br_netfilter
        // sends them its way (`crate::nft`). IPv4 forwarding is turned on, as Docker does.
        let on_host = crate::linux::on_host();
        if !on_host {
            for table in ["iptables", "ip6tables", "arptables"] {
                let path = format!("/proc/sys/net/bridge/bridge-nf-call-{table}");
                if std::path::Path::new(&path).exists() {
                    let _ = std::fs::write(&path, "0");
                }
            }
        }
        let switches: &[(&str, &str)] = if on_host {
            &[("net.ipv4.ip_forward", "1")]
        } else {
            &[
                ("net.ipv4.ip_forward", "1"),
                ("net.ipv6.conf.all.forwarding", "1"),
            ]
        };
        for &(key, value) in switches {
            if let Err(why) = sysctl(key, value) {
                log(&format!("cannot set {key}: {why}"));
            }
        }
        Self {
            uplink,
            rtnl: Rtnl::open().ok(),
            bridges: BTreeMap::new(),
            containers: BTreeMap::new(),
            next_port: 0,
            dials: Dials::default(),
            vm_dns: None,
        }
    }

    /// At a `--network host` container's start, in the VM: its namespace is the VM's, which has no DNS server and
    /// no road to the Mac until now. Made once, then kept; nothing happens on a Linux host. A failure is logged
    /// and the container starts as before (the VM's resolvers, the bridge address only).
    pub(crate) fn host_network(&mut self) {
        if self.vm_dns.is_some() {
            return;
        }
        let own = match File::open("/proc/self/ns/net") {
            Ok(own) => own,
            Err(why) => return log(&format!("the VM's namespace for host networking: {why}")),
        };
        match dns::Server::start_vm(own.as_fd(), self.uplink.clone()) {
            Some(Ok(server)) => self.vm_dns = Some(server),
            Some(Err(why)) => log(&format!("the DNS server for host networking: {why}")),
            None => {}
        }
    }

    fn rtnl(&mut self) -> Result<&mut Rtnl, Fault> {
        self.rtnl.as_mut().ok_or_else(|| {
            Fault::new(
                ErrorCode::Unsupported,
                "this kernel has no route-netlink socket",
            )
        })
    }

    /// Deletes a link: a bridge, or the host end of a container's interface, with which the other end goes.
    fn unlink(&mut self, index: u32) -> io::Result<()> {
        // With no socket no link was ever made.
        self.rtnl.as_mut().map_or(Ok(()), |rtnl| {
            rtnl.call(|seq| rtnl::del_link(seq, index)).map(drop)
        })
    }

    /// What DHCP gave the VM's own interface.
    pub(crate) fn uplink(&self) -> UplinkInfo {
        let state = self
            .uplink
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let lease = state.lease.as_ref();
        UplinkInfo {
            interface: state.interface,
            address: lease.and_then(|l| Cidr::new(l.address.into(), l.prefix)),
            router: lease.and_then(|l| l.router).map(IpAddr::from),
            resolvers: lease
                .map(|l| l.dns.iter().copied().map(IpAddr::from).collect())
                .unwrap_or_default(),
            took_ms: state
                .took
                .map(|t| u64::try_from(t.as_millis()).unwrap_or(u64::MAX)),
            failed: state.failed,
        }
    }

    /// Makes a network's bridge.
    pub(crate) fn create(&mut self, spec: &NetworkSpec) -> Result<(), Fault> {
        let index = links::bridge(self.rtnl()?, spec)
            .map_err(|e| net_fault(format!("making the bridge {}", spec.bridge), &e))?;
        self.bridges.insert(
            spec.name.clone(),
            Bridge {
                index,
                spec: spec.clone(),
            },
        );
        Ok(())
    }

    /// Removes a network's bridge.
    pub(crate) fn remove(&mut self, spec: &NetworkSpec) -> Result<(), Fault> {
        if let Some(bridge) = self.bridges.remove(&spec.name) {
            self.unlink(bridge.index)
                .map_err(|e| net_fault(format!("removing the bridge {}", spec.bridge), &e))?;
        }
        Ok(())
    }

    fn plug(&mut self, netns: BorrowedFd<'_>, interface: &Interface) -> Result<u32, Fault> {
        let Some(bridge) = self.bridges.get(&interface.network) else {
            return Err(Fault::new(
                ErrorCode::NotFound,
                format!("network {} not found", interface.network),
            ));
        };
        let (master, isolated) = (bridge.index, !bridge.spec.inter_container);
        self.next_port += 1;
        let name = format!("vd{:x}", self.next_port);
        let what = format!(
            "making the interface {} on {}",
            interface.name, interface.network
        );
        links::veth(self.rtnl()?, &name, master, isolated, netns, interface)
            .map_err(|e| net_fault(what, &e))
    }

    /// At a container's start, between the clone and the program: makes everything `plan` says in the
    /// namespace of process `pid`, and starts its DNS server.
    pub(crate) fn attach(
        &mut self,
        container: &str,
        pid: u32,
        plan: &NetPlan,
    ) -> Result<(), Fault> {
        let path = format!("/proc/{pid}/ns/net");
        let netns = File::open(&path).map_err(|e| net_fault(format!("opening {path}"), &e))?;
        let mut attached = Attached {
            netns,
            pid,
            ports: BTreeMap::new(),
            dns: None,
        };
        for interface in &plan.interfaces {
            let port = self.plug(attached.netns.as_fd(), interface)?;
            attached.ports.insert(
                interface.name.clone(),
                (
                    port,
                    interface.addresses.iter().map(Cidr::address).collect(),
                ),
            );
        }
        let configured = inside(attached.netns.as_fd(), || {
            links::configure(&plan.interfaces, &plan.routes, &plan.sysctls)
        });
        configured.map_err(|e| net_fault(format!("configuring the network of {container}"), &e))?;
        for interface in &plan.interfaces {
            self.learn(interface);
        }
        // A container on the default bridge asks the resolvers its `resolv.conf` names, as under Docker. In the VM
        // those are the Mac's NAT, which answers nothing for its first seconds: there it gets the DNS server too,
        // with no names of its own, and its questions to those resolvers come to it and go to the Mac (`hostdns`).
        // One that names its own with `--dns` has a view in its plan and asks them itself.
        let bridge_only = plan.dns.is_none()
            && !plan.interfaces.is_empty()
            && hostdns::host().is_some_and(hostdns::HostDns::available);
        let resolvers = if bridge_only {
            nameservers(plan.resolv_conf.as_deref())
        } else {
            Vec::new()
        };
        let view = plan.dns.clone().or_else(|| {
            (!resolvers.is_empty()).then(|| DnsView {
                forward: true,
                ..DnsView::default()
            })
        });
        if let Some(view) = view {
            let server = dns::Server::start(
                attached.netns.as_fd(),
                view,
                self.uplink.clone(),
                &resolvers,
            );
            attached.dns =
                Some(server.map_err(|e| {
                    net_fault(format!("starting the DNS server of {container}"), &e)
                })?);
        }
        self.containers.insert(container.to_owned(), attached);
        Ok(())
    }

    /// The VM's own neighbour table is told where the interface's addresses are now (its bridge, its Ethernet
    /// address), replacing what it remembered of the last container that had them: without it, the first
    /// connections to a container that `docker restart` gave the same address went to the old Ethernet
    /// address for up to a second and were lost (every other restart's first request timed out). Best effort.
    fn learn(&mut self, interface: &Interface) {
        let bridge = self
            .bridges
            .values()
            .find(|b| b.spec.bridge == interface.bridge)
            .map(|b| b.index);
        let (Some(bridge), Some(rtnl)) = (bridge, self.rtnl.as_mut()) else {
            return;
        };
        for address in &interface.addresses {
            let _ = rtnl
                .call(|seq| rtnl::set_neighbour(seq, bridge, address.address(), interface.mac.0));
        }
    }

    /// Bytes the container has received and sent on its own network (`netdev`), while it has one.
    pub(crate) fn counters(&self, container: &str) -> Option<(u64, u64)> {
        let pid = self.containers.get(container)?.pid;
        let text = std::fs::read_to_string(format!("/proc/{pid}/net/dev")).ok()?;
        crate::netdev::totals(&text)
    }

    /// The container's first process has ended: its DNS server stops, its namespace is let go of, and no
    /// connection to it is waited for any longer.
    ///
    /// Its interfaces are taken off their bridges here, not left to go with the namespace: a socket in it keeps the
    /// namespace (one carried to the Mac, whose end there is still open), and the interface would answer for an
    /// address that is the next container's by then.
    pub(crate) fn ended(&mut self, container: &str) {
        self.dials.ended(container);
        if let Some(ended) = self.containers.remove(container) {
            for (port, _) in ended.ports.values() {
                // One that went with its namespace already is as it should be.
                let _ = self.unlink(*port);
            }
        }
    }

    /// Replaces the firewall with the rules of `policy`, in one transaction.
    pub(crate) fn firewall(&mut self, policy: &Policy) -> Result<(), Fault> {
        let state = self
            .uplink
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        // The dial port follows the policy even if the kernel refused its rules: it does not go through them.
        self.dials.publish(policy);
        forward::apply(policy, &state)
    }

    /// Connects to `port` of a container and keeps the connection for whoever brings `ticket`.
    pub(crate) fn dial(
        &mut self,
        container: &str,
        (address, port): (Option<IpAddr>, u16),
        ticket: &StreamTicket,
        carries: crate::runtime::Carries,
    ) -> Result<(), Fault> {
        let all = self
            .containers
            .get(container)
            .map(|a| {
                a.ports
                    .values()
                    .flat_map(|(_, addresses)| addresses.iter().copied())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let first = all.iter().find(|a| a.is_ipv4()).or(all.first()).copied();
        let Some(address) = address.or(first) else {
            return Err(Fault::new(
                ErrorCode::Conflict,
                format!("container {container} has no address to connect to"),
            ));
        };
        let to = std::net::SocketAddr::new(address, port);
        self.dials.dial((container, to), &ticket.0, carries)
    }

    /// The agent is stopping: every DNS server stops, every namespace is let go of, and the bridges are
    /// removed (in the VM they would go with the power; on a Linux host they would stay).
    pub(crate) fn shutdown(&mut self) {
        self.containers.clear();
        self.dials.close_all();
        for bridge in std::mem::take(&mut self.bridges).values() {
            let _ = self.unlink(bridge.index);
        }
        forward::clear();
    }

    /// The answer to `uplink`.
    pub(crate) fn uplink_answer(&self) -> Answer {
        Answer::Uplink(self.uplink())
    }
}

/// The IPv4 resolvers a `resolv.conf` names.
fn nameservers(resolv_conf: Option<&str>) -> Vec<Ipv4Addr> {
    resolv_conf
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().strip_prefix("nameserver"))
        .filter_map(|a| a.trim().parse().ok())
        .collect()
}
