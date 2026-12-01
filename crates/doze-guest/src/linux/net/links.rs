//! Bridges, veth pairs, and what is set inside a container's namespace: each a few route-netlink requests.

use std::collections::BTreeMap;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};

use doze_containers_proto::guest::NetworkSpec;
use doze_runspec::net::{Interface, Route};

use super::sysctl;
use crate::linux::nl::Rtnl;
use crate::netlink::rtnl::{self, Change};

/// Says what was being done when the kernel refused.
fn doing<T>(what: impl std::fmt::Display, result: io::Result<T>) -> io::Result<T> {
    result.map_err(|error| io::Error::new(error.kind(), format!("{what}: {error}")))
}

fn missing(name: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("the interface {name} is not there"),
    )
}

fn index_of(rtnl: &mut Rtnl, name: &str) -> io::Result<u32> {
    rtnl.link(name)?
        .map(|link| link.index)
        .ok_or_else(|| missing(name))
}

/// A random Ethernet address, locally administered and unicast. A bridge is given one so that its address
/// does not change as ports come and go (left alone, a bridge takes the lowest address among its ports, and
/// every container's memory of where its gateway is would go stale).
fn random_mac() -> [u8; 6] {
    let mut bytes = [0u8; 6];
    let _ = rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::INSECURE);
    doze_runspec::net::Mac::from_random(bytes).0
}

/// Makes the bridge of `spec`, gives it its addresses and brings it up. Returns its index.
pub(super) fn bridge(rtnl: &mut Rtnl, spec: &NetworkSpec) -> io::Result<u32> {
    let settings = Change {
        mtu: Some(spec.mtu),
        mac: Some(random_mac()),
        ..Change::default()
    };
    let made = rtnl.call(|seq| rtnl::new_bridge(seq, &spec.bridge, &settings));
    match made {
        // On a host, a bridge of this name that this agent does not hold is one a killed agent left (bridges are
        // the host's, and outlive the process that made them; the engine names them, `dzc0` and `dz-...`): it is
        // taken down and made afresh. In the VM nothing outlives the agent, and the error stands.
        Err(e) if e.raw_os_error() == Some(17) && crate::linux::on_host() => {
            let stale = index_of(rtnl, &spec.bridge)?;
            rtnl.call(|seq| rtnl::del_link(seq, stale))?;
            crate::linux::log(&format!(
                "the bridge {} was left by an agent before this one: made again",
                spec.bridge
            ));
            rtnl.call(|seq| rtnl::new_bridge(seq, &spec.bridge, &settings))?;
        }
        other => other?,
    }
    let index = index_of(rtnl, &spec.bridge)?;
    // On a host: the host's own 127.0.0.1 reaches a published port through the kernel's translation, which
    // routes a loopback source out of this bridge (masqueraded on the way: `nft::ports_host`). Only this
    // bridge's switch; the firewall's guard drops whatever a container addresses to 127/8.
    if crate::linux::on_host() {
        let _ = std::fs::write(
            format!("/proc/sys/net/ipv4/conf/{}/route_localnet", spec.bridge),
            "1",
        );
    }
    let finish = |rtnl: &mut Rtnl| {
        for address in &spec.addresses {
            rtnl.call(|seq| rtnl::new_address(seq, index, address.address(), address.prefix()))?;
        }
        rtnl.call(|seq| {
            rtnl::set_link(
                seq,
                index,
                &Change {
                    up: Some(true),
                    ..Change::default()
                },
            )
        })
    };
    finish(rtnl).inspect_err(|_| {
        let _ = rtnl.call(|seq| rtnl::del_link(seq, index));
    })?;
    Ok(index)
}

/// Makes a veth pair: `name` here as a port of bridge `master` (isolated from the other isolated ports when
/// the network forbids its containers to talk), and the other end inside `netns` as `interface` says.
/// Returns the index of the end here.
pub(super) fn veth(
    rtnl: &mut Rtnl,
    name: &str,
    master: u32,
    isolated: bool,
    netns: BorrowedFd<'_>,
    interface: &Interface,
) -> io::Result<u32> {
    let here = Change {
        master: Some(master),
        mtu: Some(interface.mtu),
        ..Change::default()
    };
    let there = Change {
        name: Some(&interface.name),
        mac: Some(interface.mac.0),
        mtu: Some(interface.mtu),
        netns_fd: u32::try_from(netns.as_raw_fd()).ok(),
        ..Change::default()
    };
    rtnl.call(|seq| rtnl::new_veth(seq, name, &here, &there))?;
    let index = index_of(rtnl, name)?;
    let finish = |rtnl: &mut Rtnl| {
        if isolated {
            rtnl.call(|seq| rtnl::isolate_port(seq, index, true))?;
        }
        rtnl.call(|seq| {
            rtnl::set_link(
                seq,
                index,
                &Change {
                    up: Some(true),
                    ..Change::default()
                },
            )
        })
    };
    finish(rtnl).inspect_err(|_| {
        let _ = rtnl.call(|seq| rtnl::del_link(seq, index));
    })?;
    Ok(index)
}

/// Inside a container's namespace: loopback up, each interface given its addresses and brought up, the
/// routes added, the settings written.
pub(super) fn configure(
    interfaces: &[Interface],
    routes: &[Route],
    sysctls: &BTreeMap<String, String>,
) -> io::Result<()> {
    let mut rtnl = Rtnl::open()?;
    doing("bringing loopback up", rtnl.call(|_| rtnl::link_up(1)))?;
    for interface in interfaces {
        let index = index_of(&mut rtnl, &interface.name)?;
        // An interface that is to have no IPv6 must have it off before it comes up, or the kernel gives it a
        // link-local address in the meantime.
        let key = format!("net.ipv6.conf.{}.disable_ipv6", interface.name);
        if let Some(value) = sysctls.get(&key) {
            let _ = sysctl(&key, value);
        }
        // An address is used again as soon as it is free, by a container with another Ethernet address.
        // The kernel announces an interface's addresses when it comes up (a gratuitous ARP, an unsolicited
        // neighbour advertisement) if asked to, and everyone on the bridge who remembered the old owner,
        // the VM itself included, learns the new one at once. Docker sends the same announcements itself.
        for (family, setting) in [("ipv4", "arp_notify"), ("ipv6", "ndisc_notify")] {
            let _ = sysctl(
                &format!("net.{family}.conf.{}.{setting}", interface.name),
                "1",
            );
        }
        for address in &interface.addresses {
            doing(
                format!("adding {address}"),
                rtnl.call(|seq| rtnl::new_address(seq, index, address.address(), address.prefix())),
            )?;
        }
        doing(
            format!("bringing {} up", interface.name),
            rtnl.call(|seq| {
                rtnl::set_link(
                    seq,
                    index,
                    &Change {
                        up: Some(true),
                        ..Change::default()
                    },
                )
            }),
        )?;
    }
    add_routes(&mut rtnl, routes)?;
    announce(&mut rtnl, interfaces);
    for (key, value) in sysctls {
        // A kernel without IPv6 has no such files; nothing else in a plan is optional.
        match sysctl(key, value) {
            Err(error)
                if !(key.starts_with("net.ipv6.") && error.kind() == io::ErrorKind::NotFound) =>
            {
                return Err(error);
            }
            _ => {}
        }
    }
    Ok(())
}

/// Has each interface tell its neighbours where its addresses now are. The kernel does that when an
/// interface comes up, but a veth pair's link is reported live a moment AFTER that (by a kernel worker), and
/// until then the bridge does not pass the announcement on. So: wait until the link is live (it takes well
/// under a millisecond; 50 ms at most), then set the Ethernet address to what it is, which makes the kernel
/// announce again.
fn announce(rtnl: &mut Rtnl, interfaces: &[Interface]) {
    const RUNNING: u32 = 0x40;
    for interface in interfaces {
        let mut index = None;
        for _ in 0..500 {
            match rtnl.link(&interface.name) {
                Ok(Some(link)) if link.flags & RUNNING != 0 => {
                    index = Some(link.index);
                    break;
                }
                Ok(Some(_)) => std::thread::sleep(std::time::Duration::from_micros(100)),
                _ => break,
            }
        }
        if let Some(index) = index {
            let again = Change {
                mac: Some(interface.mac.0),
                ..Change::default()
            };
            let _ = rtnl.call(|seq| rtnl::set_link(seq, index, &again));
        }
    }
}

fn add_routes(rtnl: &mut Rtnl, routes: &[Route]) -> io::Result<()> {
    for route in routes {
        let index = index_of(rtnl, &route.interface)?;
        let to = route
            .destination
            .map(|cidr| (cidr.address(), cidr.prefix()));
        doing(
            format!("the route through {}", route.gateway),
            rtnl.call(|seq| rtnl::new_route(seq, to, route.gateway, index)),
        )?;
    }
    Ok(())
}

/// Inside a container's namespace: replaces its default routes with `routes`.
pub(super) fn default_routes(routes: &[Route]) -> io::Result<()> {
    let mut rtnl = Rtnl::open()?;
    for ipv6 in [false, true] {
        match rtnl.call(|seq| rtnl::del_default_route(seq, ipv6)) {
            Ok(()) => {}
            // ESRCH, or ENOENT from IPv6: there was none. EAFNOSUPPORT, EOPNOTSUPP: a kernel without IPv6.
            Err(error) if matches!(error.raw_os_error(), Some(2 | 3 | 97 | 95)) => {}
            Err(error) => return doing("removing the default route", Err(error)),
        }
    }
    add_routes(&mut rtnl, routes)
}
