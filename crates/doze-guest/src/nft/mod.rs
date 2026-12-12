//! The firewall: `doze_runspec::net::Policy` as a small fixed shape of nftables rules, and those as netlink bytes.
//!
//! Three steps, all pure: [`ruleset`] turns the policy into rule descriptions ([`Ruleset`]); [`evaluate`] walks
//! those descriptions the way netfilter would, and is tested against `doze_runspec::net::allowed` on a generated
//! table of packets (they must agree on every one); [`batch()`] writes the descriptions as one nfnetlink batch. On
//! Linux the agent sends the batch and reads the kernel's answer; nothing here runs `nft` or `iptables`.
//!
//! The shape, as `nft list ruleset` would print it for two networks (`br-a` 172.18.0.0/16, `br-b` 172.19.0.0/16,
//! uplink `eth0` 192.168.64.2, one port 8080/tcp published to 172.18.0.2:80):
//!
//! ```text
//! table inet doze {
//!   set gw4      { type ipv4_addr; elements = { 172.18.0.1, 172.19.0.1 } }
//!   set host4    { type ipv4_addr; elements = { 192.168.64.2, 172.18.0.1, 172.19.0.1 } }
//!   set gw6, host6 (ipv6_addr), bridges { type ifname; br-a, br-b }, internal { type ifname }
//!   chain guard { type filter hook prerouting priority raw; policy accept;
//!     iifname "lo" accept
//!     iifname "br-a" ip saddr != 172.18.0.0/16 drop        # a container sends from its own network only
//!     iifname != "br-a" ip saddr 172.18.0.0/16 drop        # and nobody else claims its addresses
//!     iifname "br-a" meta nfproto ipv6 ip6 saddr != fe80::/10 drop   # (a network without IPv6)
//!     ... the same three for br-b }
//!   chain dnat_in { type nat hook prerouting priority dstnat; policy accept;
//!     iifname "eth0" ip daddr @gw4 accept                  # from outside a gateway address is nobody
//!     meta l4proto tcp ip daddr @host4 tcp dport 8080 dnat ip to 172.18.0.2:80 }
//!   chain dnat_out { type nat hook output priority dstnat; policy accept;   # the same dnat rules
//!   chain input { type filter hook input priority filter; policy accept;
//!     ct state established,related accept
//!     iifname @internal drop
//!     iifname "eth0" ip daddr @gw4 drop
//!     iifname "eth0" meta l4proto icmp accept
//!     iifname "eth0" meta l4proto ipv6-icmp accept
//!     iifname "eth0" drop }
//!   chain forward { type filter hook forward priority filter; policy drop;
//!     ct state established,related accept
//!     iifname @internal drop
//!     oifname @internal drop
//!     ct status dnat accept
//!     iifname @bridges oifname "eth0" accept }
//!   chain masq_out { type nat hook postrouting priority srcnat; policy accept;
//!     oifname "eth0" ip saddr 172.18.0.0/16 masquerade     # per network with masquerade on
//!     oifname "br-a" ip saddr 172.18.0.0/16 ct status dnat masquerade   # a published port reached from its own network
//!     ... }
//! }
//! ```
//!
//! What is NOT in these chains, and why. Traffic between two containers of one network is switched by the bridge
//! at layer 2 and never reaches the IP hooks (the guest kernel has no `br_netfilter`). So "same network: yes" is
//! true without a rule, and `inter_container == false` cannot be a rule: it is bridge port isolation
//! (`IFLA_BRPORT_ISOLATED` on every container-side port of that bridge), which the agent sets when it attaches
//! an interface. [`Ruleset::isolated_bridges`] says which bridges need it.
//!
//! The guard chain stops a container sending from an address outside its network's subnets, and anyone claiming
//! a network's address from elsewhere. It does NOT stop a container using a neighbour's address of the same
//! subnet, answering ARP for it, or sending any source it likes to a neighbour on its own bridge (layer 2 again);
//! those need a filter on each bridge port, which is not built.
//!
//! **On a Linux host** ([`ruleset_host`], table `doze_containers`) the machine is not the agent's, so the rules are
//! about its own bridges and nothing else: no input rule about the host's interfaces, a forward chain whose
//! policy is accept (other programs' forwarding goes on as it was) with drops only for what enters or crosses
//! the agent's bridges, masquerade by "not leaving by its own bridge" (any uplink, a VPN, a second card), and no
//! address translation of published ports (the engine listens on the host and connects to the container). With
//! `br_netfilter` loaded the host's IP hooks also see frames switched within one bridge; a rule per bridge lets
//! those through first.
//!
//! The table is never deleted and made again: a change is one batch that keeps the table and its six chains,
//! flushes each chain and each set, and adds the new elements and rules. The kernel commits a batch as one
//! generation change, so every packet sees the old rules or the new ones, never none and never half; and since
//! the chains themselves stay hooked with their policy, there is not even the moment between unhooking an old
//! chain and hooking a new one that "delete table, add table" has.

mod batch;
mod eval;
mod rules;
mod rules_host;
mod wire;

#[cfg(test)]
mod tests_batch;
#[cfg(test)]
mod tests_eval;
#[cfg(test)]
mod tests_host;
#[cfg(test)]
mod tests_support;

use std::net::IpAddr;

use doze_runspec::net::Cidr;
use serde::{Deserialize, Serialize};

pub use batch::{batch, messages, remove_batch, remove_family_batch, remove_table_batch};
pub use eval::{Entry, Wire, evaluate};
pub use rules::ruleset;
pub use rules_host::{ports_host, ruleset_host};

/// The table's name in the VM. Its family is `inet`.
pub const TABLE: &str = "doze";

/// The table's name on a Linux host ([`ruleset_host`]): a name no other program's table has.
pub const HOST_TABLE: &str = "doze_containers";

/// The table of published ports on a Linux host ([`ports_host`]), family `ip`: address translation by the kernel
/// for IPv4. Its own table and family because "is this address the host's own" is `fib daddr type local`, and in
/// an `inet` table that expression needs the IPv6 half too, which WSL 2's kernel lacks (`nft_fib_ipv6`).
pub const PORTS_TABLE: &str = "doze_containers_ports";

/// Where this firewall and `doze_runspec::net::allowed` deliberately differ. The test of [`evaluate`] against
/// `allowed` leaves out exactly these packets.
pub const LEFT: &[(&str, &str)] = &[
    (
        "a port published on a loopback address, and any published port reached at 127.0.0.1 from the VM itself",
        "DNAT of loopback traffic needs route_localnet and a second masquerade (Docker uses its userland proxy \
         here). This is not the guest's to do: the engine host is the Mac, whose loopback the engine serves itself, carrying each connection in with `dial`; in the VM nobody is on the loopback to ask",
    ),
    (
        "a port published on an IPv6 host address for a container that has only an IPv4 address (or the reverse)",
        "Docker's userland proxy crosses address families; DNAT cannot. No rule is made for such a binding",
    ),
    (
        "a published SCTP port",
        "no rule is made: the guest kernel has no SCTP",
    ),
    (
        "a container sending from an address outside every network to a neighbour on its own bridge",
        "`allowed` drops it; the bridge switches it at layer 2 before any IP rule. The neighbour's reply has \
         nowhere to go",
    ),
];

/// The VM's interface to the outside.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Uplink {
    /// Its name (`eth0`).
    pub interface: String,
    /// Its addresses. They are added to the policy's `host_addresses`; the two should say the same.
    #[serde(default)]
    pub addresses: Vec<IpAddr>,
}

/// IPv4 or IPv6, as `meta nfproto` tells them apart in an `inet` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// IPv4.
    V4,
    /// IPv6.
    V6,
}

impl Family {
    /// The family of an address.
    #[must_use]
    pub fn of(address: IpAddr) -> Self {
        if address.is_ipv4() {
            Self::V4
        } else {
            Self::V6
        }
    }
}

/// The six named sets of the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetName {
    /// The bridges' own IPv4 addresses (not those of internal networks).
    Gw4,
    /// The bridges' own IPv6 addresses.
    Gw6,
    /// Every IPv4 address a published port on `0.0.0.0` answers at: the uplink's and the bridges'.
    Host4,
    /// The same for `::`.
    Host6,
    /// Every network's bridge device.
    Bridges,
    /// The bridge devices of internal networks.
    Internal,
}

impl SetName {
    /// The set's name in the table.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gw4 => "gw4",
            Self::Gw6 => "gw6",
            Self::Host4 => "host4",
            Self::Host6 => "host6",
            Self::Bridges => "bridges",
            Self::Internal => "internal",
        }
    }
}

/// What a set holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Elements {
    /// Addresses, all of one family.
    Addresses(Vec<IpAddr>),
    /// Interface names.
    Interfaces(Vec<String>),
}

/// One named set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Set {
    /// Which.
    pub name: SetName,
    /// Its elements.
    pub elements: Elements,
}

/// One condition of a rule. A rule matches when all of its conditions do, in order; an address condition comes
/// after the [`Match::Family`] it needs, and a port after its [`Match::L4`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Match {
    /// `iifname "x"`.
    Iif(String),
    /// `iifname != "x"`.
    IifNot(String),
    /// `oifname "x"`.
    Oif(String),
    /// `oifname != "x"`.
    OifNot(String),
    /// `iifname @set`.
    IifIn(SetName),
    /// `oifname @set`.
    OifIn(SetName),
    /// `meta nfproto ipv4` or `ipv6`.
    Family(Family),
    /// `meta l4proto N`.
    L4(u8),
    /// `ip saddr` (or `ip6 saddr`) inside the prefix.
    Saddr(Cidr),
    /// The source address outside the prefix.
    SaddrNot(Cidr),
    /// The destination address is exactly this.
    Daddr(IpAddr),
    /// The destination address is in the set.
    DaddrIn(SetName),
    /// The destination address is inside the prefix.
    DaddrNet(Cidr),
    /// `fib daddr type local`: the destination is an address of this machine, whichever (IPv4 tables only).
    DaddrLocal,
    /// `th dport N`.
    Dport(u16),
    /// `ct state established,related`.
    Established,
    /// `ct status dnat`: the connection's destination was rewritten by a published port.
    Dnatted,
    /// `meta mark N`: the socket that sent it carries this mark (`SO_MARK`).
    Mark(u32),
}

/// What a rule does with a packet it matches. Every action but [`Action::MarkFromConnection`] ends the chain for that
/// packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Let it pass this chain.
    Accept,
    /// Drop it.
    Drop,
    /// Rewrite its destination to this address and port.
    Dnat(IpAddr, u16),
    /// Rewrite its source to the address of the interface it leaves by.
    Masquerade,
    /// [`Action::Dnat`], and first the connection keeps where it was going in its mark (`ct mark`), as
    /// [`Kept`] says: the agent's UDP road to the Mac reads it from each datagram (`linux/net/hostloop_udp.rs`).
    DnatKeeping(IpAddr, u16, Kept),
    /// The packet's mark becomes its connection's (`meta mark set ct mark`); the chain goes on.
    MarkFromConnection,
}

/// What [`Action::DnatKeeping`] keeps in the connection's mark: the bytes `p1 p2 c d`, the destination port
/// (big-endian) and the last two octets of the address, read on a little-endian machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// A destination in the doze zone's block (198.19.0.0/17): `c` is below 128.
    Zone,
    /// The router: the address is known, so `c d` become `0x80 0`.
    Router,
}

/// One rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// Its conditions.
    pub matches: Vec<Match>,
    /// Its action.
    pub action: Action,
}

/// The netfilter hook a chain is attached to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hook {
    /// Before routing, for packets that arrive.
    Prerouting,
    /// For packets addressed to the VM itself.
    Input,
    /// For packets routed through the VM.
    Forward,
    /// For packets the VM itself sends.
    Output,
    /// After routing, for packets that leave.
    Postrouting,
}

/// One base chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    /// Its name.
    pub name: &'static str,
    /// `true` for a `nat` chain, `false` for a `filter` chain.
    pub nat: bool,
    /// Its hook.
    pub hook: Hook,
    /// Its priority within the hook.
    pub priority: i32,
    /// What becomes of a packet no rule matched: `true` accepts, `false` drops.
    pub accept: bool,
    /// Its rules, in order.
    pub rules: Vec<Rule>,
}

/// The whole firewall as data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ruleset {
    /// The table the rules live in: [`TABLE`] in the VM, [`HOST_TABLE`] or [`PORTS_TABLE`] on a Linux host.
    pub table: &'static str,
    /// The table's family: `inet` (both), or `ip` (IPv4 only, [`PORTS_TABLE`]).
    pub ipv4_only: bool,
    /// The uplink's name. (On a Linux host no rule names it: the evaluator takes it as "the outside".)
    pub uplink: String,
    /// The sets.
    pub sets: Vec<Set>,
    /// The chains.
    pub chains: Vec<Chain>,
    /// Bridges whose container-side ports must be isolated from each other (`inter_container == false`). Not
    /// nftables' business: see the module's documentation.
    pub isolated_bridges: Vec<String>,
    /// Which bridge each subnet is on: what the kernel's routing table says once the bridges have their
    /// addresses. The evaluator routes by it; the netlink batch does not use it.
    pub routes: Vec<(Cidr, String)>,
}

impl Ruleset {
    /// The elements of one set.
    #[must_use]
    pub fn set(&self, name: SetName) -> Option<&Elements> {
        self.sets
            .iter()
            .find(|s| s.name == name)
            .map(|s| &s.elements)
    }
}
