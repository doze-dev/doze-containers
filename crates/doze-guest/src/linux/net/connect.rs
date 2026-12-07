//! Changing a running container's networks: an interface more or less, and what its DNS server answers.

use std::collections::BTreeMap;
use std::os::fd::AsFd;

use doze_containers_proto::{ErrorCode, Fault};
use doze_runspec::net::{Cidr, DnsView, Interface, Route};

use super::{Net, dns, inside, links, net_fault};
use crate::netlink::rtnl;

impl Net {
    /// One more interface for a running container.
    pub(crate) fn connect(
        &mut self,
        container: &str,
        interface: &Interface,
        routes: &[Route],
    ) -> Result<(), Fault> {
        let no_net = || {
            Fault::new(
                ErrorCode::Conflict,
                format!("container {container} has no network namespace of its own"),
            )
        };
        let netns = self
            .containers
            .get(container)
            .ok_or_else(no_net)?
            .netns
            .try_clone()
            .map_err(|e| net_fault("dup", &e))?;
        let port = self.plug(netns.as_fd(), interface)?;
        let one = std::slice::from_ref(interface);
        // What a plan sets at a container's start for every interface of a network without IPv6 (Docker
        // does the same when it connects one later): no IPv6 on it, not even a link-local address.
        let mut settings = BTreeMap::new();
        if !interface.addresses.iter().any(|address| !address.is_ipv4()) {
            settings.insert(
                format!("net.ipv6.conf.{}.disable_ipv6", interface.name),
                "1".to_owned(),
            );
        }
        let configured = inside(netns.as_fd(), || {
            links::configure(one, &[], &settings)?;
            links::default_routes(routes)
        });
        configured
            .map_err(|e| net_fault(format!("configuring {} in {container}", interface.name), &e))?;
        self.learn(interface);
        if let Some(attached) = self.containers.get_mut(container) {
            attached.ports.insert(
                interface.name.clone(),
                (
                    port,
                    interface.addresses.iter().map(Cidr::address).collect(),
                ),
            );
        }
        Ok(())
    }

    /// Takes an interface away from a running container: deleting the host end deletes both.
    pub(crate) fn disconnect(
        &mut self,
        container: &str,
        interface: &str,
        routes: &[Route],
    ) -> Result<(), Fault> {
        let missing = || {
            Fault::new(
                ErrorCode::NotFound,
                format!("container {container} has no interface {interface}"),
            )
        };
        let attached = self.containers.get_mut(container).ok_or_else(missing)?;
        let (port, _) = attached.ports.remove(interface).ok_or_else(missing)?;
        let netns = attached
            .netns
            .try_clone()
            .map_err(|e| net_fault("dup", &e))?;
        self.rtnl()?
            .call(|seq| rtnl::del_link(seq, port))
            .map_err(|e| net_fault(format!("removing {interface} of {container}"), &e))?;
        inside(netns.as_fd(), || links::default_routes(routes))
            .map_err(|e| net_fault(format!("the routes of {container}"), &e))
    }

    /// Replaces what a container's DNS server answers.
    pub(crate) fn dns_replace(&mut self, container: &str, view: DnsView) -> Result<(), Fault> {
        let uplink = self.uplink.clone();
        let Some(attached) = self.containers.get_mut(container) else {
            return Err(Fault::new(
                ErrorCode::NotFound,
                format!("container {container} has no network namespace of its own"),
            ));
        };
        match &attached.dns {
            Some(server) => server.replace(view),
            // A container that began on the default bridge alone has no server; connected to a user-defined
            // network later, it gets one (and the engine points its resolv.conf at it).
            None => {
                let server = dns::Server::start(attached.netns.as_fd(), view, uplink, &[]);
                attached.dns = Some(server.map_err(|e| {
                    net_fault(format!("starting the DNS server of {container}"), &e)
                })?);
            }
        }
        Ok(())
    }
}
