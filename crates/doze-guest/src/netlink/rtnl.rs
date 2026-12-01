//! Route-netlink requests: links (bridges, veth pairs, their settings), addresses and routes.
//!
//! Each function returns one finished message. The caller sends it on a `NETLINK_ROUTE` socket opened in the
//! network namespace it is meant for, and reads the acknowledgement.

use std::net::IpAddr;

use super::{
    Message, NLA_F_NESTED, NLM_F_ACK, NLM_F_CREATE, NLM_F_DUMP, NLM_F_EXCL, NLM_F_REPLACE,
    NLM_F_REQUEST,
};

const RTM_NEWLINK: u16 = 16;
const RTM_DELLINK: u16 = 17;
const RTM_GETLINK: u16 = 18;
const RTM_SETLINK: u16 = 19;
const RTM_NEWADDR: u16 = 20;
const RTM_DELADDR: u16 = 21;
const RTM_NEWROUTE: u16 = 24;

const IFLA_ADDRESS: u16 = 1;
const IFLA_IFNAME: u16 = 3;
const IFLA_MTU: u16 = 4;
const IFLA_MASTER: u16 = 10;
const IFLA_PROTINFO: u16 = 12;
const IFLA_LINKINFO: u16 = 18;
const IFLA_NET_NS_FD: u16 = 28;
const IFLA_INFO_KIND: u16 = 1;
const IFLA_INFO_DATA: u16 = 2;
const VETH_INFO_PEER: u16 = 1;
const IFLA_BRPORT_ISOLATED: u16 = 33;

const IFF_UP: u32 = 0x1;
const AF_INET: u8 = 2;
const AF_BRIDGE: u8 = 7;
const AF_INET6: u8 = 10;

const NEW: u16 = NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE | NLM_F_EXCL;
const CHANGE: u16 = NLM_F_REQUEST | NLM_F_ACK;

/// An `ifinfomsg`: family, the interface's index (0 for "by name" or "new"), flags and which flags to change.
fn ifinfo(family: u8, index: u32, flags: u32, change: u32) -> [u8; 16] {
    let [i0, i1, i2, i3] = index.to_ne_bytes();
    let [f0, f1, f2, f3] = flags.to_ne_bytes();
    let [c0, c1, c2, c3] = change.to_ne_bytes();
    [
        family, 0, 0, 0, i0, i1, i2, i3, f0, f1, f2, f3, c0, c1, c2, c3,
    ]
}

/// `RTM_NEWLINK` for interface `index` with `IFF_UP` set: what `ip link set dev N up` sends. Sequence number 1.
#[must_use]
pub fn link_up(index: u32) -> Vec<u8> {
    Message::new(RTM_NEWLINK, CHANGE, 1)
        .fixed(&ifinfo(0, index, IFF_UP, IFF_UP))
        .finish()
}

/// What to change on an existing interface. Everything `None` or `false` is left as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change<'a> {
    /// A new name.
    pub name: Option<&'a str>,
    /// A new Ethernet address.
    pub mac: Option<[u8; 6]>,
    /// A new MTU.
    pub mtu: Option<u32>,
    /// The bridge (by index) to become a port of; `Some(0)` leaves the bridge.
    pub master: Option<u32>,
    /// An open descriptor of the network namespace to move it into.
    pub netns_fd: Option<u32>,
    /// `Some(true)` brings it up, `Some(false)` down.
    pub up: Option<bool>,
}

fn changes(mut message: Message, change: &Change<'_>) -> Message {
    if let Some(name) = change.name {
        message = message.text(IFLA_IFNAME, name);
    }
    if let Some(mac) = change.mac {
        message = message.attr(IFLA_ADDRESS, &mac);
    }
    if let Some(mtu) = change.mtu {
        message = message.u32(IFLA_MTU, mtu);
    }
    if let Some(master) = change.master {
        message = message.u32(IFLA_MASTER, master);
    }
    if let Some(fd) = change.netns_fd {
        message = message.u32(IFLA_NET_NS_FD, fd);
    }
    message
}

/// `RTM_SETLINK` on interface `index`.
#[must_use]
pub fn set_link(seq: u32, index: u32, change: &Change<'_>) -> Vec<u8> {
    let (flags, mask) = match change.up {
        Some(true) => (IFF_UP, IFF_UP),
        Some(false) => (0, IFF_UP),
        None => (0, 0),
    };
    changes(
        Message::new(RTM_SETLINK, CHANGE, seq).fixed(&ifinfo(0, index, flags, mask)),
        change,
    )
    .finish()
}

/// `RTM_NEWLINK` creating a bridge called `name`, with `settings` (its `name` is ignored).
#[must_use]
pub fn new_bridge(seq: u32, name: &str, settings: &Change<'_>) -> Vec<u8> {
    let settings = Change {
        name: Some(name),
        ..settings.clone()
    };
    changes(
        Message::new(RTM_NEWLINK, NEW, seq).fixed(&ifinfo(0, 0, 0, 0)),
        &settings,
    )
    .nest(IFLA_LINKINFO, |m| m.text(IFLA_INFO_KIND, "bridge"))
    .finish()
}

/// `RTM_NEWLINK` creating a veth pair: `name` here, and its peer as `peer` says (its name, address, MTU and
/// the namespace it is born in, so the container's end never exists outside the container).
#[must_use]
pub fn new_veth(seq: u32, name: &str, settings: &Change<'_>, peer: &Change<'_>) -> Vec<u8> {
    let settings = Change {
        name: Some(name),
        ..settings.clone()
    };
    changes(
        Message::new(RTM_NEWLINK, NEW, seq).fixed(&ifinfo(0, 0, 0, 0)),
        &settings,
    )
    .nest(IFLA_LINKINFO, |m| {
        m.text(IFLA_INFO_KIND, "veth").nest(IFLA_INFO_DATA, |m| {
            m.nest(VETH_INFO_PEER, |m| {
                changes(m.fixed(&ifinfo(0, 0, 0, 0)), peer)
            })
        })
    })
    .finish()
}

/// `RTM_DELLINK` of interface `index`. Deleting one end of a veth pair deletes both.
#[must_use]
pub fn del_link(seq: u32, index: u32) -> Vec<u8> {
    Message::new(RTM_DELLINK, CHANGE, seq)
        .fixed(&ifinfo(0, index, 0, 0))
        .finish()
}

/// `RTM_GETLINK` for the interface called `name`: the kernel answers with one `RTM_NEWLINK` or an error.
#[must_use]
pub fn get_link(seq: u32, name: &str) -> Vec<u8> {
    Message::new(RTM_GETLINK, NLM_F_REQUEST, seq)
        .fixed(&ifinfo(0, 0, 0, 0))
        .text(IFLA_IFNAME, name)
        .finish()
}

/// `RTM_GETLINK` for every interface of the namespace: `RTM_NEWLINK` messages, then `NLMSG_DONE`.
#[must_use]
pub fn dump_links(seq: u32) -> Vec<u8> {
    Message::new(RTM_GETLINK, NLM_F_REQUEST | NLM_F_DUMP, seq)
        .fixed(&ifinfo(0, 0, 0, 0))
        .finish()
}

/// `RTM_SETLINK` in the bridge family marking port `index` isolated or not: isolated ports of one bridge
/// cannot send to each other, only to the bridge itself and to ports that are not isolated. This is how a
/// network with inter-container traffic off is made: every container's port is isolated.
#[must_use]
pub fn isolate_port(seq: u32, index: u32, isolated: bool) -> Vec<u8> {
    Message::new(RTM_SETLINK, CHANGE, seq)
        .fixed(&ifinfo(AF_BRIDGE, index, 0, 0))
        .nest(IFLA_PROTINFO | NLA_F_NESTED, |m| {
            m.attr(IFLA_BRPORT_ISOLATED, &[u8::from(isolated)])
        })
        .finish()
}

fn family_and_bytes(address: IpAddr) -> (u8, Vec<u8>) {
    match address {
        IpAddr::V4(v4) => (AF_INET, v4.octets().to_vec()),
        IpAddr::V6(v6) => (AF_INET6, v6.octets().to_vec()),
    }
}

/// `RTM_NEWADDR`: `address` with `prefix` bits of network on interface `index`. An IPv4 address gets its
/// subnet's broadcast address; an IPv6 one is usable at once (no duplicate-address detection, as Docker asks).
#[must_use]
pub fn new_address(seq: u32, index: u32, address: IpAddr, prefix: u8) -> Vec<u8> {
    const IFA_ADDRESS: u16 = 1;
    const IFA_LOCAL: u16 = 2;
    const IFA_BROADCAST: u16 = 4;
    const IFA_F_NODAD: u8 = 0x02;
    let (family, bytes) = family_and_bytes(address);
    let [i0, i1, i2, i3] = index.to_ne_bytes();
    let flags = if address.is_ipv6() { IFA_F_NODAD } else { 0 };
    let fixed = [family, prefix, flags, 0, i0, i1, i2, i3];
    let mut message = Message::new(RTM_NEWADDR, NEW, seq)
        .fixed(&fixed)
        .attr(IFA_LOCAL, &bytes)
        .attr(IFA_ADDRESS, &bytes);
    if let IpAddr::V4(v4) = address
        && prefix < 31
    {
        {
            let host_bits = u32::MAX.checked_shr(u32::from(prefix)).unwrap_or(0);
            message = message.attr(IFA_BROADCAST, &(u32::from(v4) | host_bits).to_be_bytes());
        }
    }
    message.finish()
}

/// `RTM_DELADDR`: takes `address` with `prefix` off interface `index`.
#[must_use]
pub fn del_address(seq: u32, index: u32, address: IpAddr, prefix: u8) -> Vec<u8> {
    let (family, bytes) = family_and_bytes(address);
    let [i0, i1, i2, i3] = index.to_ne_bytes();
    let fixed = [family, prefix, 0, 0, i0, i1, i2, i3];
    Message::new(RTM_DELADDR, CHANGE, seq)
        .fixed(&fixed)
        .attr(2, &bytes)
        .finish()
}

/// `RTM_NEWROUTE` in the main table: to `destination` (`None` is the default route of the gateway's family)
/// through `gateway`, leaving by interface `index`.
#[must_use]
pub fn new_route(
    seq: u32,
    destination: Option<(IpAddr, u8)>,
    gateway: IpAddr,
    index: u32,
) -> Vec<u8> {
    const RTA_DST: u16 = 1;
    const RTA_OIF: u16 = 4;
    const RTA_GATEWAY: u16 = 5;
    const RT_TABLE_MAIN: u8 = 254;
    const RTPROT_STATIC: u8 = 4;
    const RTN_UNICAST: u8 = 1;
    let (family, via) = family_and_bytes(gateway);
    let prefix = destination.map_or(0, |(_, prefix)| prefix);
    let fixed = [
        family,
        prefix,
        0,
        0,
        RT_TABLE_MAIN,
        RTPROT_STATIC,
        0,
        RTN_UNICAST,
        0,
        0,
        0,
        0,
    ];
    let mut message = Message::new(RTM_NEWROUTE, NEW, seq).fixed(&fixed);
    if let Some((to, _)) = destination {
        message = message.attr(RTA_DST, &family_and_bytes(to).1);
    }
    message.attr(RTA_GATEWAY, &via).u32(RTA_OIF, index).finish()
}

/// `RTM_DELROUTE` of the default route of one family in the main table, whatever its gateway.
#[must_use]
pub fn del_default_route(seq: u32, ipv6: bool) -> Vec<u8> {
    const RTM_DELROUTE: u16 = 25;
    const RT_SCOPE_NOWHERE: u8 = 255;
    let family = if ipv6 { AF_INET6 } else { AF_INET };
    // Protocol 0, type 0 and scope "nowhere" are the kernel's wildcards when it looks for the route to delete.
    let fixed = [family, 0, 0, 0, 254, 0, RT_SCOPE_NOWHERE, 0, 0, 0, 0, 0];
    Message::new(RTM_DELROUTE, CHANGE, seq)
        .fixed(&fixed)
        .finish()
}

/// `RTM_NEWNEIGH`, replacing whatever is there: on interface `index` (a bridge), `address` is at `mac`, in state
/// `STALE` (used at once, confirmed by the kernel when it next sends). How the VM learns at once that an address
/// a container had moments ago now belongs to another container with another Ethernet address: the announcement
/// the container's kernel sends is ignored by the VM's for a second after its entry was last confirmed
/// (`locktime`), and a `docker restart` comes back well within that.
#[must_use]
pub fn set_neighbour(seq: u32, index: u32, address: IpAddr, mac: [u8; 6]) -> Vec<u8> {
    const RTM_NEWNEIGH: u16 = 28;
    const NDA_DST: u16 = 1;
    const NDA_LLADDR: u16 = 2;
    const NUD_STALE: u16 = 0x04;
    let (family, bytes) = family_and_bytes(address);
    let [i0, i1, i2, i3] = index.to_ne_bytes();
    let [s0, s1] = NUD_STALE.to_ne_bytes();
    // struct ndmsg: family, padding (3), ifindex, state, flags, type.
    let fixed = [family, 0, 0, 0, i0, i1, i2, i3, s0, s1, 0, 0];
    Message::new(
        RTM_NEWNEIGH,
        NLM_F_REQUEST | NLM_F_ACK | NLM_F_CREATE | NLM_F_REPLACE,
        seq,
    )
    .fixed(&fixed)
    .attr(NDA_DST, &bytes)
    .attr(NDA_LLADDR, &mac)
    .finish()
}

#[cfg(test)]
#[path = "rtnl_tests.rs"]
mod tests;
