//! The requests about networks: which exist, which container has an interface on which, and what is refused.
//! Everything that touches the kernel is the runtime's ([`NetCall`]); the rules here hold with any runtime.

use doze_containers_proto::guest::{Answer, NetworkListing, NetworkSpec, Op};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_runspec::RunPlan;
use doze_runspec::net::{Interface, Route};

use super::{Agent, DONE, fault};
use crate::ids::check_interface_name;
use crate::runtime::{Carries, NetCall, Runtime};

impl<R: Runtime> Agent<R> {
    /// The requests about networks.
    pub(super) fn net_op(&mut self, op: Op) -> Result<Answer, Fault> {
        match op {
            Op::Uplink => self.runtime.net(NetCall::Uplink),
            Op::NetworkCreate(spec) => self.network_create(spec),
            Op::NetworkRemove { name } => self.network_remove(&name),
            Op::NetworkList => Ok(Answer::Networks(
                self.networks
                    .values()
                    .map(|spec| self.listing(spec))
                    .collect(),
            )),
            Op::NetworkConnect {
                container,
                interface,
                routes,
                hosts,
                resolv_conf,
            } => self.connect(
                container,
                interface,
                &routes,
                (hosts.as_deref(), resolv_conf.as_deref()),
            ),
            Op::NetworkDisconnect {
                container,
                interface,
                routes,
                hosts,
                resolv_conf,
            } => self.disconnect(
                container,
                &interface,
                &routes,
                (hosts.as_deref(), resolv_conf.as_deref()),
            ),
            Op::DnsReplace { container, view } => {
                self.running(&container)?;
                self.runtime.net(NetCall::Dns {
                    container: &container,
                    view,
                })
            }
            Op::Firewall { policy } => self.runtime.net(NetCall::Firewall(&policy)),
            Op::Dial {
                container,
                port,
                address,
                stdio,
                protocol,
                wait_ms,
            } => self.dial(
                &container,
                (address, port),
                &stdio,
                (protocol.as_deref(), wait_ms),
            ),
            _ => Err(fault(ErrorCode::Internal, "not a network request")),
        }
    }

    /// `dial`: the protocol must be one the agent knows (TCP when none is named), the container running, and
    /// the ticket free.
    fn dial(
        &mut self,
        container: &str,
        (address, port): (Option<std::net::IpAddr>, u16),
        stdio: &StreamTicket,
        (protocol, wait_ms): (Option<&str>, u64),
    ) -> Result<Answer, Fault> {
        let Some(carries) = Carries::named(protocol) else {
            let said = protocol.unwrap_or_default();
            let message = format!("dial: unknown protocol {said:?} (tcp or udp)");
            return Err(fault(ErrorCode::Invalid, message));
        };
        let pid = self.running(container)?.0;
        // A wait: for TCP, until the port listens; for UDP, until the container's process has a socket bound to
        // it (its network namespace's table, through its pid).
        let carries = match carries {
            Carries::Tcp if wait_ms > 0 => Carries::TcpWithin(wait_ms),
            Carries::Udp if wait_ms > 0 => Carries::UdpWithin(wait_ms, pid),
            other => other,
        };
        self.free_ticket(stdio)?;
        self.runtime.net(NetCall::Dial {
            container,
            pid,
            port,
            address,
            stdio,
            carries,
        })
    }

    fn connect(
        &mut self,
        container: String,
        interface: Interface,
        routes: &[Route],
        files: (Option<&str>, Option<&str>),
    ) -> Result<Answer, Fault> {
        let pid = self.running(&container)?.0;
        self.check_interface(&container, &interface)?;
        self.runtime.net(NetCall::Connect {
            container: &container,
            pid,
            interface: &interface,
            routes,
            files,
        })?;
        self.endpoints
            .entry(container)
            .or_default()
            .push((interface.name, interface.network));
        Ok(DONE)
    }

    fn disconnect(
        &mut self,
        container: String,
        interface: &str,
        routes: &[Route],
        files: (Option<&str>, Option<&str>),
    ) -> Result<Answer, Fault> {
        let pid = self.running(&container)?.0;
        let held = self
            .endpoints
            .get(&container)
            .is_some_and(|all| all.iter().any(|(name, _)| name == interface));
        if !held {
            return Err(fault(
                ErrorCode::NotFound,
                format!("container {container} has no interface {interface}"),
            ));
        }
        self.runtime.net(NetCall::Disconnect {
            container: &container,
            pid,
            interface,
            routes,
            files,
        })?;
        if let Some(all) = self.endpoints.get_mut(&container) {
            all.retain(|(name, _)| name != interface);
        }
        Ok(DONE)
    }

    fn listing(&self, spec: &NetworkSpec) -> NetworkListing {
        let on_it = |(container, all): (&String, &Vec<(String, String)>)| {
            let here = all.iter().filter(|(_, network)| *network == spec.name);
            here.map(|(interface, _)| (container.clone(), interface.clone()))
                .collect::<Vec<_>>()
        };
        NetworkListing {
            spec: spec.clone(),
            endpoints: self.endpoints.iter().flat_map(on_it).collect(),
        }
    }

    fn network_create(&mut self, spec: NetworkSpec) -> Result<Answer, Fault> {
        check_interface_name(&spec.bridge)?;
        if spec.name.is_empty() || spec.name.len() > 255 {
            return Err(fault(
                ErrorCode::Invalid,
                "a network's name is 1 to 255 bytes",
            ));
        }
        if let Some(held) = self.networks.get(&spec.name) {
            let code = if *held == spec {
                ErrorCode::Unchanged
            } else {
                ErrorCode::Conflict
            };
            return Err(fault(code, format!("network {} exists", spec.name)));
        }
        if self
            .networks
            .values()
            .any(|other| other.bridge == spec.bridge)
        {
            return Err(fault(
                ErrorCode::Conflict,
                format!("another network has the bridge {}", spec.bridge),
            ));
        }
        self.runtime.net(NetCall::Create(&spec))?;
        self.networks.insert(spec.name.clone(), spec);
        Ok(DONE)
    }

    fn network_remove(&mut self, name: &str) -> Result<Answer, Fault> {
        let Some(spec) = self.networks.get(name) else {
            return Err(fault(
                ErrorCode::NotFound,
                format!("network {name} not found"),
            ));
        };
        let users = self.listing(spec).endpoints;
        if !users.is_empty() {
            let names: Vec<&str> = users
                .iter()
                .map(|(container, _)| container.as_str())
                .collect();
            return Err(fault(
                ErrorCode::Conflict,
                format!(
                    "network {name} has active endpoints - [{}]",
                    names.join(", ")
                ),
            ));
        }
        self.runtime.net(NetCall::Remove(spec))?;
        self.networks.remove(name);
        Ok(DONE)
    }

    /// An interface may be made if its names are sound, its network exists on the bridge it names, and the
    /// container has no interface of that name.
    fn check_interface(&self, container: &str, interface: &Interface) -> Result<(), Fault> {
        check_interface_name(&interface.name)?;
        match self.networks.get(&interface.network) {
            Some(spec) if spec.bridge == interface.bridge => {}
            Some(spec) => {
                let text = format!(
                    "network {} is on the bridge {}, not {}",
                    spec.name, spec.bridge, interface.bridge
                );
                return Err(fault(ErrorCode::Invalid, text));
            }
            None => {
                return Err(fault(
                    ErrorCode::NotFound,
                    format!("network {} not found", interface.network),
                ));
            }
        }
        let taken = self
            .endpoints
            .get(container)
            .is_some_and(|all| all.iter().any(|(name, _)| *name == interface.name));
        if taken {
            return Err(fault(
                ErrorCode::Conflict,
                format!(
                    "container {container} already has an interface {}",
                    interface.name
                ),
            ));
        }
        Ok(())
    }

    /// Before a start: every interface of the plan can be made. Gives what to remember once it has started.
    pub(super) fn check_net(
        &self,
        container: &str,
        plan: &RunPlan,
    ) -> Result<Vec<(String, String)>, Fault> {
        let Some(net) = &plan.net else {
            return Ok(Vec::new());
        };
        let mut made: Vec<(String, String)> = Vec::new();
        for interface in &net.interfaces {
            self.check_interface(container, interface)?;
            if made.iter().any(|(name, _)| *name == interface.name) {
                return Err(fault(
                    ErrorCode::Invalid,
                    format!("the plan names the interface {} twice", interface.name),
                ));
            }
            made.push((interface.name.clone(), interface.network.clone()));
        }
        Ok(made)
    }
}
