//! `docker network create`, `rm`, `connect`, `disconnect` and the lists, on the engine's network state.

use std::sync::Arc;

use doze_containers_proto::guest::Op;
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::net::{ConnectRequest, Endpoint, IpamState, Network, NetworkRequest};
use doze_runspec::{NetworkMode, Protocol};

use super::net::{invalid, plan_of};
use super::{Engine, Inner, fault, host};
use crate::state::ContainerRecord;
use crate::util::now_ms;

/// Notes in a container's request that it is on `name` (`connect`) or is not, for its next start.
fn note_network(request: &mut doze_runspec::ContainerRequest, name: &str, connect: bool) {
    let first = matches!(&request.network_mode, NetworkMode::Named(n) if n == name)
        || (name == "bridge" && request.network_mode == NetworkMode::Bridge);
    match (connect, first) {
        (true, false) if !request.extra_networks.iter().any(|n| n == name) => {
            request.extra_networks.push(name.to_owned());
        }
        (false, false) => request.extra_networks.retain(|n| n != name),
        (false, true) => {
            // Its first network goes: the next one it has becomes its first, or it has none.
            request.network_mode = if request.extra_networks.is_empty() {
                NetworkMode::None
            } else {
                NetworkMode::Named(request.extra_networks.remove(0))
            };
        }
        _ => {}
    }
}

/// The containers asleep on `network`, by name. A sleeper has left its networks (it holds no endpoint) but is
/// running to its clients and joins them again when a connection wakes it: a network taken from under it left
/// it unable to wake ("network not found").
fn sleepers<F: Fs>(inner: &super::Inner<F>, network: &str) -> Vec<String> {
    let on = |c: &&crate::state::ContainerRecord| {
        let first = matches!(&c.request.network_mode, NetworkMode::Named(n) if n == network);
        c.asleep && (first || c.request.extra_networks.iter().any(|n| n == network))
    };
    let containers = inner.store.containers.values();
    containers.filter(on).map(|c| c.name.clone()).collect()
}

impl<F: Fs> Engine<F> {
    /// `docker network create`. The VM is not woken: the bridge is made when a container first needs it.
    ///
    /// # Errors
    /// What Docker refuses, in its words: a name that is taken, a subnet that overlaps, a bad address.
    pub fn network_create(&self, mut request: NetworkRequest) -> Result<Network, Fault> {
        if matches!(request.name.as_str(), "host" | "none") {
            return Err(fault(
                ErrorCode::Conflict,
                format!("network with name {} already exists", request.name),
            ));
        }
        request.id = crate::util::random_hex(32).map_err(host)?;
        // On a Linux host: the engine's own bridge names and ranges, and none the host routes already.
        let routes = if self.config.hosted {
            request
                .options
                .entry(doze_runspec::net::OPT_BRIDGE_NAME.to_owned())
                .or_insert_with(|| super::hosted::bridge_for(&request.id));
            crate::host::routes()
        } else {
            Vec::new()
        };
        // The kept range if a person set one, else the engine's own: this network's alone, those that exist keep theirs.
        let pools = self.pools();
        let mut inner = self.lock();
        let ipam = IpamState {
            networks: &[],
            host_routes: &routes,
            pools: &pools,
            ipv6_pool: "fd12:3456:789a::/48".parse().ok(),
        };
        let network = inner
            .store
            .net
            .state
            .create_network(&request, ipam)
            .map_err(invalid)?
            .clone();
        inner
            .store
            .net
            .created
            .insert(network.name.clone(), now_ms());
        inner.store.save_net(true).map_err(host)?;
        self.emit_network(&mut inner, &network, "create");
        Ok(network)
    }

    /// `docker network rm`.
    ///
    /// # Errors
    /// `not-found`; `conflict` while containers are on it, or for the networks that are always there.
    pub fn network_remove(self: &Arc<Self>, name: &str) -> Result<(), Fault> {
        let (network, agent) = {
            let mut inner = self.lock();
            let network = inner
                .store
                .net
                .state
                .network(name)
                .cloned()
                .ok_or_else(|| fault(ErrorCode::NotFound, format!("network {name} not found")))?;
            if network.is_default_bridge() {
                return Err(fault(
                    ErrorCode::Invalid,
                    "bridge is a pre-defined network and cannot be removed",
                ));
            }
            let on: Vec<String> = inner
                .store
                .net
                .state
                .endpoints
                .iter()
                .filter(|e| e.network == network.name)
                .map(|e| {
                    let id =
                        doze_oci::Digest::of(format!("{} {}", e.container, e.network).as_bytes());
                    format!(
                        "name:\"{}\" id:\"{}\"",
                        e.container_name,
                        id.hex().get(..12).unwrap_or_default()
                    )
                })
                .collect();
            if !on.is_empty() {
                let message = format!(
                    "error while removing network: network {} has active endpoints ({})",
                    network.name,
                    on.join(", ")
                );
                return Err(fault(ErrorCode::Conflict, message));
            }
            let asleep = sleepers(&inner, &network.name);
            if !asleep.is_empty() {
                let message = format!(
                    "error while removing network: network {} is in use by sleeping containers ({})",
                    network.name,
                    asleep.join(", ")
                );
                return Err(fault(ErrorCode::Conflict, message));
            }
            inner
                .store
                .net
                .state
                .remove_network(&network.name)
                .map_err(invalid)?;
            inner.store.net.created.remove(&network.name);
            inner.store.save_net(true).map_err(host)?;
            let had = inner.guest_nets.remove(&network.name);
            (network, inner.agent.clone().filter(|_| had))
        };
        if let Some(agent) = agent {
            let _ = agent.call(Op::NetworkRemove {
                name: network.name.clone(),
            });
            let _ = self.firewall(&agent);
        }
        let mut inner = self.lock();
        self.emit_network(&mut inner, &network, "destroy");
        Ok(())
    }

    fn emit_network(&self, inner: &mut Inner<F>, network: &Network, action: &str) {
        let attributes = [
            ("name".to_owned(), network.name.clone()),
            ("type".to_owned(), "bridge".to_owned()),
        ]
        .into();
        let docker = crate::state::DockerEvent {
            kind: "network".into(),
            action: action.into(),
            id: network.id.clone(),
            attributes,
        };
        self.emit(inner, crate::state::What::Other, Some(docker));
    }

    /// Every network, when it was made, and who is on it now.
    #[must_use]
    pub fn network_list(&self) -> Vec<(Network, u64, Vec<Endpoint>)> {
        let inner = self.lock();
        let book = &inner.store.net;
        book.state
            .networks
            .iter()
            .map(|n| {
                let on: Vec<Endpoint> = book
                    .state
                    .endpoints
                    .iter()
                    .filter(|e| e.network == n.name)
                    .cloned()
                    .collect();
                (
                    n.clone(),
                    book.created.get(&n.name).copied().unwrap_or(0),
                    on,
                )
            })
            .collect()
    }

    /// The ports of `protocol` a container exposes: its image's (`EXPOSE`) and its own (`--expose`).
    pub(crate) fn exposed(&self, id: &str, protocol: Protocol) -> Vec<u16> {
        let (expose, image) = {
            let inner = self.lock();
            let Some(record) = inner.store.containers.get(id) else {
                return Vec::new();
            };
            let image = inner
                .store
                .images
                .iter()
                .find(|i| i.digest == record.image_digest)
                .cloned();
            (record.request.expose.clone(), image)
        };
        let from_image = image
            .and_then(|i| self.image_config(&i).ok())
            .map(|c| c.config.exposed_ports.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        let mut ports: Vec<u16> = from_image
            .iter()
            .chain(&expose)
            .filter_map(|key| doze_runspec::parse_port_spec(key).ok())
            .flatten()
            .filter(|m| m.protocol == protocol)
            .map(|m| m.container_port)
            .collect();
        ports.sort_unstable();
        ports.dedup();
        ports
    }

    /// A container's endpoints and published ports, for `inspect` and `docker port`.
    #[must_use]
    pub fn net_of(&self, id: &str) -> (Vec<Endpoint>, Vec<doze_runspec::net::Published>) {
        let inner = self.lock();
        let state = &inner.store.net.state;
        let mut published: Vec<_> = state
            .published
            .iter()
            .filter(|p| p.container == id)
            .cloned()
            .collect();
        if published.is_empty() {
            // A sleeping container shows exactly what a running one shows (`UX.md`, row D11): the ports its listeners hold.
            published = inner
                .store
                .containers
                .get(id)
                .filter(|c| c.asleep)
                .map(|c| c.bound.clone())
                .unwrap_or_default();
        }
        (
            state.endpoints_of(id).into_iter().cloned().collect(),
            published,
        )
    }

    /// `docker network connect` (`connect` true) and `disconnect`. A running container gets or loses the
    /// interface now; one that is not running has it noted for its next start.
    ///
    /// # Errors
    /// `not-found` for either; what Docker refuses of the pair.
    pub fn network_attach(
        self: &Arc<Self>,
        network: &str,
        container: &str,
        connect: bool,
        aliases: &[String],
    ) -> Result<(), Fault> {
        let id = self.resolve(container)?;
        let lock = self.container_lock(&id);
        let _one = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let record = self.inspect(&id)?;
        let name = self
            .lock()
            .store
            .net
            .state
            .network(network)
            .map(|n| n.name.clone())
            .ok_or_else(|| fault(ErrorCode::NotFound, format!("network {network} not found")))?;
        let running = self
            .lock()
            .runtime
            .get(&id)
            .is_some_and(|r| r.ticket.is_some());
        if running {
            self.attach_running(&record, &name, connect, aliases)?;
        }
        // On the record as it is now: its process may have ended while the agent was asked, and the record
        // read before that would undo the exit.
        self.change(&id, true, |record, _| {
            note_network(&mut record.request, &name, connect);
            true
        })?;
        let mut inner = self.lock();
        let attributes = [
            ("container".to_owned(), id.clone()),
            ("name".to_owned(), name.clone()),
            ("type".to_owned(), "bridge".to_owned()),
        ]
        .into();
        let network_id = inner
            .store
            .net
            .state
            .network(&name)
            .map(|n| n.id.clone())
            .unwrap_or_default();
        let docker = crate::state::DockerEvent {
            kind: "network".into(),
            action: if connect { "connect" } else { "disconnect" }.into(),
            id: network_id,
            attributes,
        };
        self.emit(&mut inner, crate::state::What::Other, Some(docker));
        drop(inner);
        drop(_one);
        // It has new neighbours it may want at once, and one asleep has no name to be asked for by.
        if connect && running {
            drop(self.rouse_group(&id, super::Trigger::Start, self.came()));
        }
        Ok(())
    }

    fn attach_running(
        self: &Arc<Self>,
        record: &ContainerRecord,
        network: &str,
        connect: bool,
        aliases: &[String],
    ) -> Result<(), Fault> {
        let agent = self.agent()?;
        let id = &record.id;
        if connect {
            self.guest_networks(&agent, &[network.to_owned()])?;
        }
        let (op, plan) = self.attach_op(record, network, connect, aliases)?;
        agent.call(op)?;
        self.firewall(&agent)?;
        if let Some(view) = plan.dns {
            let _ = agent.call(Op::DnsReplace {
                container: id.clone(),
                view,
            });
            if let Some(runtime) = self.lock().runtime.get_mut(id) {
                runtime.embedded_dns = true;
            }
        }
        self.refresh_names(&agent, id);
        Ok(())
    }

    /// The state changed for one more or one less interface, and the request that makes the agent follow.
    fn attach_op(
        &self,
        record: &ContainerRecord,
        network: &str,
        connect: bool,
        aliases: &[String],
    ) -> Result<(Op, doze_runspec::net::NetPlan), Fault> {
        let id = &record.id;
        let mut inner = self.lock();
        let before = plan_of(&inner, id, &record.request)?;
        if connect {
            let random = [
                0x02,
                0xc0,
                0x2e,
                0,
                0,
                u8::try_from(now_ms() % 251).unwrap_or(0),
            ];
            let request = ConnectRequest {
                container: id.clone(),
                container_name: record.name.clone(),
                network: network.to_owned(),
                random,
                aliases: aliases.to_vec(),
                ..ConnectRequest::default()
            };
            inner.store.net.state.connect(&request).map_err(invalid)?;
        } else {
            inner.store.net.state.disconnect(id, network);
        }
        let plan = plan_of(&inner, id, &record.request)?;
        super::written(inner.store.save_net(false), "the networks");
        let (routes, hosts, resolv_conf) = (
            plan.routes.clone(),
            plan.hosts.clone(),
            plan.resolv_conf.clone(),
        );
        let container = id.clone();
        let op = if connect {
            let planned = plan
                .interfaces
                .iter()
                .find(|i| i.network == network)
                .cloned();
            let interface =
                planned.ok_or_else(|| fault(ErrorCode::Internal, "no interface was planned"))?;
            Op::NetworkConnect {
                container,
                interface,
                routes,
                hosts,
                resolv_conf,
            }
        } else {
            let had = before
                .interfaces
                .iter()
                .find(|i| i.network == network)
                .map(|i| i.name.clone());
            let interface = had.ok_or_else(|| {
                fault(
                    ErrorCode::Invalid,
                    format!("container {id} is not connected to network {network}"),
                )
            })?;
            Op::NetworkDisconnect {
                container,
                interface,
                routes,
                hosts,
                resolv_conf,
            }
        };
        Ok((op, plan))
    }
}
