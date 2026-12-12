//! `--network host` in the VM: the container is in the VM's own namespace, and its files say so.
//!
//! The VM's namespace has a DNS server and the road to the Mac once such a container starts (the agent's
//! `dns::Server::start_vm`): what is sent to the router's port 53 is answered by the Mac's resolver, and TCP to the
//! router or to the doze zone reaches the Mac (decisions 0017, 0022, 0024). Without a net plan of its own the
//! container got the run plan's default `resolv.conf` (public resolvers, which know no `.doze` name and bypass the
//! Mac's DNS) and no names for the Mac. Here it gets the router as its resolver and the Mac's names
//! (`net::HOST_NAMES`), as every other container has them. A Linux host is unchanged: its host network is the
//! host's.

use std::net::IpAddr;

use doze_fs::fs::Fs;
use doze_runspec::ContainerRequest;
use doze_runspec::RunPlan;
use doze_runspec::net::{Namespace, NetPlan};

use super::Engine;
use super::net::HOST_NAMES;

impl<F: Fs> Engine<F> {
    /// The Mac as the VM reaches it: the router of the VM's lease, waited for as a container's start waits for it
    /// (`net::uplink`; the VM is woken if it sleeps). None on a Linux host, or for a VM with no network.
    pub(crate) fn vm_router(self: &std::sync::Arc<Self>) -> Option<IpAddr> {
        if self.config.hosted {
            return None;
        }
        if let Some(known) = self.lock().uplink.as_ref() {
            return known.router;
        }
        let agent = self.agent().ok()?;
        self.uplink(&agent).router
    }
}

/// `plan` with `net`, and for a `--network host` container in the VM (`router` known) the router as its resolver
/// (unless it named its own with `--dns`; its search domains and options are kept) and the Mac's names in its
/// hosts file (unless it named them itself with `--add-host`).
#[must_use]
pub(crate) fn with_net(
    plan: RunPlan,
    net: NetPlan,
    router: Option<IpAddr>,
    request: &ContainerRequest,
) -> RunPlan {
    let host = net.namespace == Namespace::Host;
    let mut plan = plan.with_net(net);
    let Some(router) = router.filter(|_| host) else {
        return plan;
    };
    if request.dns.is_empty() {
        let kept: String = plan
            .files
            .resolv_conf
            .lines()
            .filter(|l| !l.trim_start().starts_with("nameserver"))
            .map(|l| format!("{l}\n"))
            .collect();
        plan.files.resolv_conf = format!("nameserver {router}\n{kept}");
    }
    for name in HOST_NAMES {
        let named = request
            .extra_hosts
            .iter()
            .any(|h| h.starts_with(&format!("{name}:")) || h.starts_with(&format!("{name}=")));
        if !named {
            if !plan.files.hosts.is_empty() && !plan.files.hosts.ends_with('\n') {
                plan.files.hosts.push('\n');
            }
            plan.files.hosts.push_str(&format!("{router}\t{name}\n"));
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> RunPlan {
        let request = ContainerRequest {
            entrypoint: Some(vec!["sh".into()]),
            ..ContainerRequest::default()
        };
        let facts = doze_runspec::Facts {
            cpus: 4,
            resolv_conf: b"",
            passwd_group: None,
        };
        let image = doze_oci::ImageConfig::default();
        let host = doze_runspec::Host::default();
        let mut plan = RunPlan::new(&image, &request, &host, facts).unwrap();
        plan.files.resolv_conf = "nameserver 8.8.8.8\nnameserver 8.8.4.4\noptions ndots:0\n".into();
        plan.files.hosts = "127.0.0.1\tlocalhost\n".into();
        plan
    }

    fn host() -> NetPlan {
        NetPlan {
            namespace: Namespace::Host,
            ..NetPlan::default()
        }
    }

    const ROUTER: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 64, 1));

    #[test]
    fn a_host_network_container_in_the_vm_asks_the_router_and_knows_the_mac() {
        let made = with_net(plan(), host(), Some(ROUTER), &ContainerRequest::default());
        assert_eq!(
            made.files.resolv_conf,
            "nameserver 192.168.64.1\noptions ndots:0\n"
        );
        assert_eq!(
            made.files.hosts,
            "127.0.0.1\tlocalhost\n192.168.64.1\thost.docker.internal\n192.168.64.1\tgateway.docker.internal\n192.168.64.1\thost.containers.internal\n"
        );
    }

    #[test]
    fn its_own_resolvers_and_names_win_and_other_containers_and_a_linux_host_are_unchanged() {
        let request = ContainerRequest {
            dns: vec!["1.1.1.1".into()],
            extra_hosts: vec!["host.docker.internal:10.0.0.9".into()],
            ..ContainerRequest::default()
        };
        let made = with_net(plan(), host(), Some(ROUTER), &request);
        assert_eq!(made.files.resolv_conf, plan().files.resolv_conf);
        assert!(
            !made
                .files
                .hosts
                .contains("192.168.64.1\thost.docker.internal")
        );
        assert!(
            made.files
                .hosts
                .contains("192.168.64.1\tgateway.docker.internal")
        );
        let request = ContainerRequest::default();
        let own = with_net(plan(), NetPlan::default(), Some(ROUTER), &request);
        assert_eq!(own.files, plan().with_net(NetPlan::default()).files);
        let linux = with_net(plan(), host(), None, &request);
        assert_eq!(linux.files, plan().files);
    }
}
