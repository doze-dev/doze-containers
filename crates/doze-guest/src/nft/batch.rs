//! The rule descriptions as one nfnetlink batch.
//!
//! The batch keeps the table and its chains and replaces what is in them (the module's documentation says why):
//! table, chains, a flush of every chain, then for each set the set, a flush of it and its elements, then the
//! rules. Every message asks for an acknowledgement, so the sender can tell which one the kernel refused.

use std::net::IpAddr;

use doze_runspec::net::Cidr;

use super::wire::{ACK, APPEND, Bytes, CREATE, INET, IPV4, REG_1, REG_2, REQUEST, SUBSYSTEM};
use super::{Action, Chain, Elements, Family, Hook, Kept, Match, Rule, Ruleset, Set, TABLE};

const BATCH_BEGIN: u16 = 0x10;
const BATCH_END: u16 = 0x11;
const NEW_TABLE: u16 = 0;
const DEL_TABLE: u16 = 2;
const NEW_CHAIN: u16 = 3;
const NEW_RULE: u16 = 6;
const DEL_RULE: u16 = 8;
const NEW_SET: u16 = 9;
const NEW_ELEMENTS: u16 = 12;
const DEL_ELEMENTS: u16 = 14;
/// nft's number for the type "interface name".
const IFNAME: u32 = 41;
/// `RTN_LOCAL`: the address type `fib` gives for an address of this machine.
const RTN_LOCAL: u32 = 2;
/// `IFNAMSIZ`: an interface name in a register is this long, padded with zeros.
const NAME_LENGTH: usize = 16;

/// Writes the messages of a batch, numbering them.
struct Writer {
    bytes: Bytes,
    seq: u32,
    /// `NFPROTO_INET` or `NFPROTO_IPV4`.
    family: u8,
}

impl Writer {
    fn edge(&mut self, kind: u16) {
        self.bytes
            .message(kind, REQUEST, self.seq, (0, SUBSYSTEM), |_| {});
        self.seq = self.seq.wrapping_add(1);
    }

    fn message(&mut self, kind: u16, flags: u16, inside: impl FnOnce(&mut Bytes)) {
        let kind = (SUBSYSTEM << 8) | kind;
        self.bytes.message(
            kind,
            REQUEST | ACK | flags,
            self.seq,
            (self.family, 0),
            inside,
        );
        self.seq = self.seq.wrapping_add(1);
    }
}

fn name_bytes(name: &str) -> [u8; NAME_LENGTH] {
    let mut bytes = [0; NAME_LENGTH];
    // A name the kernel would not take (longer than 15 bytes) is cut: it then matches no interface.
    for (place, byte) in bytes.iter_mut().take(NAME_LENGTH - 1).zip(name.bytes()) {
        *place = byte;
    }
    bytes
}

fn address_bytes(address: IpAddr) -> Vec<u8> {
    match address {
        IpAddr::V4(v4) => v4.octets().to_vec(),
        IpAddr::V6(v6) => v6.octets().to_vec(),
    }
}

fn mask_bytes(prefix: &Cidr) -> Vec<u8> {
    let length = if prefix.is_ipv4() { 4 } else { 16 };
    let ones = usize::from(prefix.prefix());
    let byte = |index: usize| match ones.saturating_sub(index * 8) {
        0 => 0u8,
        bits if bits >= 8 => 0xff,
        bits => 0xffu8 << (8 - bits),
    };
    (0..length).map(byte).collect()
}

/// Loads the source (`true`) or destination address into register 1.
fn load_address(to: &mut Bytes, v4: bool, source: bool) {
    match (v4, source) {
        (true, true) => to.payload(1, 12, 4),
        (true, false) => to.payload(1, 16, 4),
        (false, true) => to.payload(1, 8, 16),
        (false, false) => to.payload(1, 24, 16),
    }
}

fn prefix(to: &mut Bytes, prefix: &Cidr, differs: bool) {
    load_address(to, prefix.is_ipv4(), true);
    let whole = if prefix.is_ipv4() { 32 } else { 128 };
    if prefix.prefix() < whole {
        to.mask(&mask_bytes(prefix));
    }
    to.compare(differs, &address_bytes(prefix.network().address()));
}

fn condition(to: &mut Bytes, condition: &Match) {
    const IIFNAME: u32 = 6;
    const OIFNAME: u32 = 7;
    match condition {
        Match::Iif(name) | Match::IifNot(name) => {
            to.meta(IIFNAME);
            to.compare(matches!(condition, Match::IifNot(_)), &name_bytes(name));
        }
        Match::Oif(name) | Match::OifNot(name) => {
            to.meta(OIFNAME);
            to.compare(matches!(condition, Match::OifNot(_)), &name_bytes(name));
        }
        Match::IifIn(set) | Match::OifIn(set) => {
            to.meta(if matches!(condition, Match::IifIn(_)) {
                IIFNAME
            } else {
                OIFNAME
            });
            to.lookup(set.as_str());
        }
        // NFT_META_NFPROTO 15, NFT_META_L4PROTO 16, NFT_META_MARK 3 (a u32 in the host's order).
        Match::Family(family) => meta_is(to, 15, &[if *family == Family::V4 { 2 } else { 10 }]),
        Match::L4(number) => meta_is(to, 16, &[*number]),
        Match::Mark(mark) => meta_is(to, 3, &mark.to_ne_bytes()),
        Match::Saddr(net) | Match::SaddrNot(net) => {
            prefix(to, net, matches!(condition, Match::SaddrNot(_)))
        }
        Match::Daddr(address) => {
            load_address(to, address.is_ipv4(), false);
            to.compare(false, &address_bytes(*address));
        }
        Match::DaddrNet(net) => {
            load_address(to, net.is_ipv4(), false);
            let whole = if net.is_ipv4() { 32 } else { 128 };
            if net.prefix() < whole {
                to.mask(&mask_bytes(net));
            }
            to.compare(false, &address_bytes(net.network().address()));
        }
        Match::DaddrLocal => {
            to.fib_daddr_type();
            to.compare(false, &RTN_LOCAL.to_ne_bytes());
        }
        Match::DaddrIn(set) => {
            load_address(
                to,
                matches!(set, super::SetName::Gw4 | super::SetName::Host4),
                false,
            );
            to.lookup(set.as_str());
        }
        Match::Dport(port) => {
            to.payload(2, 2, 2);
            to.compare(false, &port.to_be_bytes());
        }
        // NFT_CT_STATE 0: established is bit 1, related bit 2. NFT_CT_STATUS 2: IPS_DST_NAT is bit 5.
        Match::Established | Match::Dnatted => {
            let (key, bits) = if matches!(condition, Match::Established) {
                (0, 0x6u32)
            } else {
                (2, 0x20)
            };
            to.ct(key);
            to.mask(&bits.to_ne_bytes());
            to.compare(true, &0u32.to_ne_bytes());
        }
    }
}

/// `meta KEY == value`.
fn meta_is(to: &mut Bytes, key: u32, value: &[u8]) {
    to.meta(key);
    to.compare(false, value);
}

fn rule(to: &mut Bytes, table: &str, chain: &str, rule: &Rule) {
    to.attr_str(1, table); // NFTA_RULE_TABLE
    to.attr_str(2, chain); // NFTA_RULE_CHAIN
    to.nested(4, |list| {
        for one in &rule.matches {
            condition(list, one);
        }
        match rule.action {
            Action::Accept => list.verdict(true),
            Action::Drop => list.verdict(false),
            Action::Masquerade => list.masquerade(),
            Action::Dnat(address, port) => dnat(list, address, port),
            Action::DnatKeeping(address, port, kept) => {
                list.destination_word();
                if kept == Kept::Router {
                    list.mask_xor([0xff, 0xff, 0, 0], [0, 0, 0x80, 0]);
                }
                list.set_ct_mark();
                dnat(list, address, port);
            }
            Action::MarkFromConnection => list.mark_from_ct(),
        }
    });
}

fn dnat(list: &mut Bytes, address: IpAddr, port: u16) {
    list.load(REG_1, &address_bytes(address));
    list.load(REG_2, &port.to_be_bytes());
    list.dnat(if address.is_ipv4() { 2 } else { 10 });
}

fn chain(to: &mut Bytes, table: &str, chain: &Chain) {
    let hook = match chain.hook {
        Hook::Prerouting => 0,
        Hook::Input => 1,
        Hook::Forward => 2,
        Hook::Output => 3,
        Hook::Postrouting => 4,
    };
    to.attr_str(1, table); // NFTA_CHAIN_TABLE
    to.attr_str(3, chain.name); // NFTA_CHAIN_NAME
    to.nested(4, |h| {
        h.attr_u32(1, hook); // NFTA_HOOK_HOOKNUM
        h.attr(2, &chain.priority.to_be_bytes()); // NFTA_HOOK_PRIORITY
    });
    to.attr_u32(5, u32::from(chain.accept)); // NFTA_CHAIN_POLICY: NF_ACCEPT 1, NF_DROP 0
    to.attr_str(7, if chain.nat { "nat" } else { "filter" }); // NFTA_CHAIN_TYPE
}

/// The keys of a set, and nft's number for their type (7 ipv4_addr, 8 ipv6_addr, 41 ifname).
fn keys(set: &Set) -> (u32, usize, Vec<Vec<u8>>) {
    match &set.elements {
        Elements::Interfaces(names) => (
            41,
            NAME_LENGTH,
            names.iter().map(|n| name_bytes(n).to_vec()).collect(),
        ),
        Elements::Addresses(all) => {
            let v4 = matches!(set.name, super::SetName::Gw4 | super::SetName::Host4);
            let (kind, length) = if v4 { (7, 4) } else { (8, 16) };
            (
                kind,
                length,
                all.iter().map(|a| address_bytes(*a)).collect(),
            )
        }
    }
}

fn set(to: &mut Writer, table: &str, set: &Set, id: u32) {
    let (kind, length, elements) = keys(set);
    let name = set.name.as_str();
    to.message(NEW_SET, CREATE, |m| {
        m.attr_str(1, table); // NFTA_SET_TABLE
        m.attr_str(2, name); // NFTA_SET_NAME
        m.attr_u32(3, 0); // NFTA_SET_FLAGS: a plain set
        m.attr_u32(4, kind); // NFTA_SET_KEY_TYPE
        m.attr_u32(5, u32::try_from(length).unwrap_or(0)); // NFTA_SET_KEY_LEN
        m.attr_u32(10, id); // NFTA_SET_ID
        if kind == IFNAME {
            // NFTA_SET_USERDATA, which the kernel only keeps: nft's note to itself that the key is a string in
            // host byte order (type 0, length 4, the number 1). Without it `nft list` prints the names empty.
            m.attr(13, &[&[0u8, 4][..], &1u32.to_ne_bytes()].concat());
        }
    });
    let named = |m: &mut Bytes| {
        m.attr_str(1, table); // NFTA_SET_ELEM_LIST_TABLE
        m.attr_str(2, name); // NFTA_SET_ELEM_LIST_SET
    };
    // Without a list of elements this is "every element".
    to.message(DEL_ELEMENTS, 0, named);
    if elements.is_empty() {
        return;
    }
    to.message(NEW_ELEMENTS, CREATE, |m| {
        named(m);
        m.nested(3, |list| {
            for key in &elements {
                // NFTA_LIST_ELEM { NFTA_SET_ELEM_KEY { NFTA_DATA_VALUE } }
                list.nested(1, |e| e.nested(1, |k| k.attr(1, key)));
            }
        });
    });
}

/// One batch that makes the kernel's table say exactly what `rules` says, in one transaction. Its messages are
/// numbered from `seq`; [`messages`] lists them.
#[must_use]
pub fn batch(rules: &Ruleset, seq: u32) -> Vec<u8> {
    let mut to = Writer {
        bytes: Bytes::default(),
        seq,
        family: if rules.ipv4_only { IPV4 } else { INET },
    };
    let table = rules.table;
    to.edge(BATCH_BEGIN);
    to.message(NEW_TABLE, CREATE, |m| m.attr_str(1, table));
    for one in &rules.chains {
        to.message(NEW_CHAIN, CREATE, |m| chain(m, table, one));
    }
    for one in &rules.chains {
        // A rule deletion that names no rule deletes every rule of the chain.
        to.message(DEL_RULE, 0, |m| {
            m.attr_str(1, table);
            m.attr_str(2, one.name);
        });
    }
    for (id, one) in (1..).zip(&rules.sets) {
        set(&mut to, table, one, id);
    }
    for one in &rules.chains {
        for each in &one.rules {
            to.message(NEW_RULE, CREATE | APPEND, |m| {
                rule(m, table, one.name, each)
            });
        }
    }
    to.edge(BATCH_END);
    to.bytes.0
}

/// One batch that removes the VM's table and everything in it. The kernel refuses it when there is no table.
#[must_use]
pub fn remove_batch(seq: u32) -> Vec<u8> {
    remove_table_batch(TABLE, seq)
}

/// One batch that removes the `inet` table `table` and everything in it.
#[must_use]
pub fn remove_table_batch(table: &str, seq: u32) -> Vec<u8> {
    remove_family_batch(table, false, seq)
}

/// One batch that removes the table `table` of the `ip` family (`ipv4_only`) or the `inet` one.
#[must_use]
pub fn remove_family_batch(table: &str, ipv4_only: bool, seq: u32) -> Vec<u8> {
    let mut to = Writer {
        bytes: Bytes::default(),
        seq,
        family: if ipv4_only { IPV4 } else { INET },
    };
    to.edge(BATCH_BEGIN);
    to.message(DEL_TABLE, 0, |m| m.attr_str(1, table));
    to.edge(BATCH_END);
    to.bytes.0
}

fn kind_name(kind: u16) -> &'static str {
    match kind {
        BATCH_BEGIN => "the start of the batch",
        BATCH_END => "the end of the batch",
        kind if kind >> 8 != SUBSYSTEM => "a message that is not nf_tables'",
        kind => match kind & 0xff {
            NEW_TABLE => "add table",
            DEL_TABLE => "delete table",
            NEW_CHAIN => "add chain",
            NEW_RULE => "add rule",
            DEL_RULE => "flush chain",
            NEW_SET => "add set",
            NEW_ELEMENTS => "add elements",
            DEL_ELEMENTS => "flush set",
            _ => "an unknown request",
        },
    }
}

/// The messages of a batch in order: each one's sequence number, what it asks for, and the name it is about
/// (the chain or set; the table for the others). For naming the one the kernel refused.
#[must_use]
pub fn messages(batch: &[u8]) -> Vec<(u32, &'static str, String)> {
    let mut list = Vec::new();
    let mut rest = batch;
    while let (Some(length), Some(kind), Some(seq)) =
        (rest.get(0..4), rest.get(4..6), rest.get(8..12))
    {
        let length =
            usize::try_from(u32::from_ne_bytes(length.try_into().unwrap_or_default())).unwrap_or(0);
        let kind = u16::from_ne_bytes(kind.try_into().unwrap_or_default());
        let seq = u32::from_ne_bytes(seq.try_into().unwrap_or_default());
        let Some(message) = rest.get(..length).filter(|_| length >= 20) else {
            break;
        };
        // The last string among the first two attributes is the most specific name: table, then chain or set.
        let mut name = String::new();
        let mut attributes = message.get(20..).unwrap_or_default();
        for _ in 0..2 {
            let Some(size) = attributes.get(0..2) else {
                break;
            };
            let size = usize::from(u16::from_ne_bytes(size.try_into().unwrap_or_default()));
            let Some(value) = attributes.get(4..size) else {
                break;
            };
            if value.last() == Some(&0) && size <= 4 + 32 {
                name = String::from_utf8_lossy(value.get(..value.len() - 1).unwrap_or_default())
                    .into_owned();
            }
            attributes = attributes.get((size + 3) & !3..).unwrap_or_default();
        }
        list.push((seq, kind_name(kind), name));
        rest = rest.get((length + 3) & !3..).unwrap_or_default();
    }
    list
}
