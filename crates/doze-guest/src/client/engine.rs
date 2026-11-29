//! What an engine does with `doze_runspec::net`, as small as it can be: it keeps the network state, turns
//! each change into the agent's requests, and makes each container's network plan. The tests and the VM
//! harness drive the agent with it; the real engine will have its own.

use std::collections::BTreeMap;
use std::net::IpAddr;

use doze_containers_proto::ErrorCode;
use doze_containers_proto::Fault;
use doze_containers_proto::guest::{NetworkSpec, Op};
use doze_runspec::net::{
    Cidr, ConnectRequest, EPHEMERAL, IpamState, NetInputs, NetPlan, NetState, Network,
    NetworkRequest, PortCursor, default_pools, dns_view, net_plan, policy, publish,
};
use doze_runspec::{ContainerRequest, DnsOverrides};

use super::Client;

/// What is remembered of a container that has a network plan: enough to make its DNS view again.
#[derive(Debug, Clone)]
struct Member {
    request: ContainerRequest,
    embedded: bool,
}

/// The engine's network state and the few facts of its host.
#[derive(Debug)]
pub struct Networks {
    /// Networks, endpoints and published ports.
    pub state: NetState,
    /// Where the automatic port numbers stand.
    pub cursor: PortCursor,
    /// The host's routes: subnets no network may take.
    pub host_routes: Vec<Cidr>,
    /// The host's own addresses (the VM's, from DHCP).
    pub host_addresses: Vec<IpAddr>,
    /// The host's `resolv.conf`.
    pub resolv_conf: Vec<u8>,
    members: BTreeMap<String, Member>,
    next_random: u8,
    sent: Option<doze_runspec::net::Policy>,
    /// For a test that needs to see what happens without the rules: `firewall` is then never sent.
    pub without_firewall: bool,
}

fn invalid(error: impl std::fmt::Display) -> Fault {
    Fault::new(ErrorCode::Invalid, error.to_string())
}

/// The bridge the agent is to make for `network`.
#[must_use]
pub fn spec_of(network: &Network) -> NetworkSpec {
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

impl Networks {
    /// A fresh engine: the default bridge, which is made in the agent too.
    ///
    /// # Errors
    /// The agent's refusal.
    pub fn new(
        client: &mut Client,
        resolv_conf: &[u8],
        host_addresses: Vec<IpAddr>,
    ) -> Result<Self, Fault> {
        let state = NetState::new();
        for network in &state.networks {
            client.call(Op::NetworkCreate(spec_of(network)))?;
        }
        Ok(Self {
            state,
            cursor: PortCursor::default(),
            host_routes: Vec::new(),
            host_addresses,
            resolv_conf: resolv_conf.to_vec(),
            members: BTreeMap::new(),
            next_random: 0,
            sent: None,
            without_firewall: false,
        })
    }

    /// `docker network create`: decided in the state, then made in the agent, then the firewall replaced.
    ///
    /// # Errors
    /// The model's refusal (as `invalid`, in Docker's words) or the agent's.
    pub fn create(
        &mut self,
        client: &mut Client,
        request: &NetworkRequest,
    ) -> Result<Network, Fault> {
        let pools = default_pools();
        let ipam = IpamState {
            networks: &[],
            host_routes: &self.host_routes,
            pools: &pools,
            ipv6_pool: "fd12:3456:789a::/48".parse().ok(),
        };
        let network = self
            .state
            .create_network(request, ipam)
            .map_err(invalid)?
            .clone();
        client.call(Op::NetworkCreate(spec_of(&network)))?;
        self.firewall(client)?;
        Ok(network)
    }

    /// `docker network rm`.
    ///
    /// # Errors
    /// The model's refusal or the agent's.
    pub fn remove(&mut self, client: &mut Client, name: &str) -> Result<(), Fault> {
        self.state.remove_network(name).map_err(invalid)?;
        client.call(Op::NetworkRemove {
            name: name.to_owned(),
        })?;
        self.firewall(client)
    }

    /// Sends the firewall for the state as it is.
    ///
    /// # Errors
    /// The agent's refusal.
    pub fn firewall(&mut self, client: &mut Client) -> Result<(), Fault> {
        // The rules follow from the policy alone, and most changes (a container without published ports
        // coming or going) leave the policy as it was: then there is nothing to send.
        let policy = policy(&self.state, &self.host_addresses);
        if self.without_firewall || self.sent.as_ref() == Some(&policy) {
            return Ok(());
        }
        client.call(Op::Firewall {
            policy: policy.clone(),
        })?;
        self.sent = Some(policy);
        Ok(())
    }

    fn plan_of(&self, id: &str, request: &ContainerRequest) -> Result<NetPlan, Fault> {
        let hostname = request
            .hostname
            .clone()
            .unwrap_or_else(|| id.chars().take(12).collect());
        net_plan(NetInputs {
            state: &self.state,
            container: id,
            mode: &request.network_mode,
            hostname: &hostname,
            domainname: request.domainname.as_deref().unwrap_or_default(),
            extra_hosts: &request.extra_hosts,
            dns: DnsOverrides {
                servers: &request.dns,
                search: &request.dns_search,
                options: &request.dns_options,
            },
            host_resolv_conf: &self.resolv_conf,
            host_gateway: &self.host_addresses,
        })
        .map_err(invalid)
    }

    /// Before a container starts: connects it to its networks, binds its ports, replaces the firewall and the
    /// DNS views of the containers already running, and gives its plan (`RunPlan::with_net` takes it).
    ///
    /// # Errors
    /// The model's refusal or the agent's.
    pub fn join(
        &mut self,
        client: &mut Client,
        id: &str,
        name: &str,
        request: &ContainerRequest,
        random: [u8; 6],
    ) -> Result<NetPlan, Fault> {
        let joined = (|| {
            for connect in ConnectRequest::for_container(request, id, name, random) {
                self.state.connect(&connect).map_err(invalid)?;
            }
            publish(
                &mut self.state,
                &mut self.cursor,
                id,
                &request.ports,
                EPHEMERAL,
            )
            .map_err(invalid)?;
            self.plan_of(id, request)
        })();
        let plan = joined.inspect_err(|_| self.state.remove_container(id))?;
        self.firewall(client)?;
        self.refresh(client, id)?;
        self.members.insert(
            id.to_owned(),
            Member {
                request: request.clone(),
                embedded: plan.dns.is_some(),
            },
        );
        Ok(plan)
    }

    /// `docker network connect` for a running container: one more interface, its routes and `/etc/hosts`
    /// again, and everyone's names.
    ///
    /// # Errors
    /// The model's refusal or the agent's.
    pub fn connect(&mut self, client: &mut Client, id: &str, network: &str) -> Result<(), Fault> {
        let Some(member) = self.members.get(id).cloned() else {
            return Err(invalid(format!("container {id} is not running")));
        };
        self.next_random = self.next_random.wrapping_add(1);
        let connect = ConnectRequest {
            container: id.to_owned(),
            container_name: id.to_owned(),
            network: network.to_owned(),
            random: [0x02, 0xc0, 0x2e, 0, 0, self.next_random],
            ..ConnectRequest::default()
        };
        self.state.connect(&connect).map_err(invalid)?;
        let plan = self.plan_of(id, &member.request)?;
        let interface = plan
            .interfaces
            .iter()
            .find(|i| i.network == network)
            .cloned()
            .ok_or_else(|| invalid("no interface was planned"))?;
        client.call(Op::NetworkConnect {
            container: id.to_owned(),
            interface,
            routes: plan.routes.clone(),
            hosts: plan.hosts.clone(),
            resolv_conf: plan.resolv_conf.clone(),
        })?;
        self.after_change(client, id, &plan)
    }

    /// `docker network disconnect` for a running container.
    ///
    /// # Errors
    /// The model's refusal or the agent's.
    pub fn disconnect(
        &mut self,
        client: &mut Client,
        id: &str,
        network: &str,
    ) -> Result<(), Fault> {
        let Some(member) = self.members.get(id).cloned() else {
            return Err(invalid(format!("container {id} is not running")));
        };
        let before = self.plan_of(id, &member.request)?;
        let Some(interface) = before
            .interfaces
            .iter()
            .find(|i| i.network == network)
            .map(|i| i.name.clone())
        else {
            return Err(invalid(format!(
                "container {id} is not connected to network {network}"
            )));
        };
        self.state.disconnect(id, network);
        let plan = self.plan_of(id, &member.request)?;
        client.call(Op::NetworkDisconnect {
            container: id.to_owned(),
            interface,
            routes: plan.routes.clone(),
            hosts: plan.hosts.clone(),
            resolv_conf: plan.resolv_conf.clone(),
        })?;
        self.after_change(client, id, &plan)
    }

    fn after_change(&mut self, client: &mut Client, id: &str, plan: &NetPlan) -> Result<(), Fault> {
        self.firewall(client)?;
        if let Some(view) = &plan.dns {
            client.call(Op::DnsReplace {
                container: id.to_owned(),
                view: view.clone(),
            })?;
        }
        self.refresh(client, id)
    }

    /// After a container has stopped: its addresses and ports are free and the others forget its names.
    ///
    /// # Errors
    /// The agent's refusal.
    pub fn leave(&mut self, client: &mut Client, id: &str) -> Result<(), Fault> {
        self.state.remove_container(id);
        self.members.remove(id);
        self.firewall(client)?;
        self.refresh(client, id)
    }

    /// The names changed: every container with a DNS server, except `but`, gets its view again.
    ///
    /// # Errors
    /// The agent's refusal.
    pub fn refresh(&self, client: &mut Client, but: &str) -> Result<(), Fault> {
        let host: Vec<IpAddr> = doze_runspec::parse_resolv_conf(&self.resolv_conf)
            .nameservers
            .iter()
            .filter_map(|s| s.parse().ok())
            .collect();
        for (id, member) in self
            .members
            .iter()
            .filter(|(id, member)| id.as_str() != but && member.embedded)
        {
            let servers: Vec<IpAddr> = member
                .request
                .dns
                .iter()
                .filter_map(|s| s.parse().ok())
                .collect();
            let view = dns_view(&self.state, id, &servers, &host);
            client.call(Op::DnsReplace {
                container: id.clone(),
                view,
            })?;
        }
        Ok(())
    }
}
