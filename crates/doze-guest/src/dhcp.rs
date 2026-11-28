//! DHCP for the VM's own interface: the four packets of a lease and the renewal, as bytes (RFC 2131, 2132).
//!
//! The agent is the only DHCP client in the VM and wants little: an address and its prefix, the router, the
//! resolvers (which become where containers' unanswered questions go), and how long the lease lasts. This
//! module builds the client's packets and reads the server's; it opens no socket. The exchange is
//!
//! ```text
//! DISCOVER (broadcast)  ->   <- OFFER       the first OFFER is taken
//! REQUEST  (broadcast)  ->   <- ACK | NAK   REQUEST names the offered address and the server
//! ... at half the lease (or the server's T1):
//! REQUEST  (to the server, from the leased address)  ->  <- ACK | NAK
//! ```
//!
//! Every packet the client sends before it has an address asks, with the broadcast flag, for the answer to be
//! broadcast: an interface with no address accepts a broadcast and would not accept a packet to an address it
//! does not have yet.

use std::net::Ipv4Addr;

/// The UDP port a server listens on.
pub const SERVER_PORT: u16 = 67;
/// The UDP port a client listens on.
pub const CLIENT_PORT: u16 = 68;

const MAGIC: [u8; 4] = [99, 130, 83, 99];
const OPTIONS_AT: usize = 240;
/// The least a BOOTP packet may be; some servers drop shorter ones.
const MIN_LENGTH: usize = 300;

const DISCOVER: u8 = 1;
const OFFER: u8 = 2;
const REQUEST: u8 = 3;
const ACK: u8 = 5;
const NAK: u8 = 6;

/// What a server's packet is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An address is offered.
    Offer,
    /// The address is ours for the lease's time.
    Ack,
    /// The request is refused: start again from DISCOVER.
    Nak,
}

/// What a server offers or confirms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    /// Our address.
    pub address: Ipv4Addr,
    /// The length of the subnet's prefix, from the subnet mask (24 when the server sent no mask).
    pub prefix: u8,
    /// The router: the default route's next hop.
    pub router: Option<Ipv4Addr>,
    /// The resolvers, in the server's order.
    pub dns: Vec<Ipv4Addr>,
    /// The server that made the offer (its identifier option).
    pub server: Ipv4Addr,
    /// How long the address is ours, in seconds (a day when the server did not say).
    pub lease_seconds: u32,
    /// When to renew, in seconds: the server's T1, or half the lease.
    pub renew_seconds: u32,
    /// The interface MTU the server asks for, if it does.
    pub mtu: Option<u16>,
}

fn put(packet: &mut [u8], at: usize, bytes: &[u8]) {
    if let Some(slot) = packet.get_mut(at..at + bytes.len()) {
        slot.copy_from_slice(bytes);
    }
}

fn header(xid: u32, mac: [u8; 6], broadcast: bool, client: Ipv4Addr) -> Vec<u8> {
    let mut packet = vec![0u8; OPTIONS_AT];
    // BOOTREQUEST, Ethernet, six bytes of hardware address.
    put(&mut packet, 0, &[1, 1, 6]);
    put(&mut packet, 4, &xid.to_be_bytes());
    if broadcast {
        put(&mut packet, 10, &[0x80]);
    }
    put(&mut packet, 12, &client.octets()); // ciaddr
    put(&mut packet, 28, &mac);
    put(&mut packet, 236, &MAGIC);
    packet
}

fn option(packet: &mut Vec<u8>, code: u8, value: &[u8]) {
    packet.push(code);
    packet.push(u8::try_from(value.len()).unwrap_or(u8::MAX));
    packet.extend_from_slice(value.get(..255).unwrap_or(value));
}

fn finish(mut packet: Vec<u8>, kind: u8, mac: [u8; 6], more: &[(u8, [u8; 4])]) -> Vec<u8> {
    option(&mut packet, 53, &[kind]);
    let mut id = vec![1u8]; // client identifier: hardware type, then the address
    id.extend_from_slice(&mac);
    option(&mut packet, 61, &id);
    for (code, value) in more {
        option(&mut packet, *code, value);
    }
    // What we want to be told: subnet mask, router, resolvers, MTU, lease time, renewal time.
    option(&mut packet, 55, &[1, 3, 6, 26, 51, 58]);
    option(&mut packet, 57, &1500u16.to_be_bytes());
    packet.push(255);
    if packet.len() < MIN_LENGTH {
        packet.resize(MIN_LENGTH, 0);
    }
    packet
}

/// DHCPDISCOVER: "who has an address for `mac`?". `xid` is the client's random number for this exchange.
#[must_use]
pub fn discover(xid: u32, mac: [u8; 6]) -> Vec<u8> {
    finish(
        header(xid, mac, true, Ipv4Addr::UNSPECIFIED),
        DISCOVER,
        mac,
        &[],
    )
}

/// DHCPREQUEST after an OFFER: "I take `offer.address` from `offer.server`". Broadcast, so that other servers
/// that offered hear it was not theirs.
#[must_use]
pub fn request(xid: u32, mac: [u8; 6], offer: &Lease) -> Vec<u8> {
    let more = [(50, offer.address.octets()), (54, offer.server.octets())];
    finish(
        header(xid, mac, true, Ipv4Addr::UNSPECIFIED),
        REQUEST,
        mac,
        &more,
    )
}

/// DHCPREQUEST to renew: sent from the leased address to the server, naming the address as the client's own
/// (and, as the RFC says for this state, neither a requested address nor a server).
#[must_use]
pub fn renew(xid: u32, mac: [u8; 6], lease: &Lease) -> Vec<u8> {
    finish(header(xid, mac, false, lease.address), REQUEST, mac, &[])
}

fn ipv4(bytes: &[u8]) -> Option<Ipv4Addr> {
    let four: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
    Some(Ipv4Addr::from(four))
}

fn seconds(bytes: &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?))
}

/// The options of a packet: (code, value). Padding is skipped; the end option or a cut-off option stops it.
fn options(mut bytes: &[u8]) -> Vec<(u8, &[u8])> {
    let mut out = Vec::new();
    loop {
        match bytes {
            [0, rest @ ..] => bytes = rest,
            [255, ..] | [] | [_] => return out,
            [code, length, rest @ ..] => {
                let Some(value) = rest.get(..usize::from(*length)) else {
                    return out;
                };
                out.push((*code, value));
                bytes = rest.get(usize::from(*length)..).unwrap_or_default();
            }
        }
    }
}

/// The terms of an OFFER or ACK from its options (`find` gives an option's value by its code).
fn terms<'a>(address: Ipv4Addr, server: Ipv4Addr, find: &impl Fn(u8) -> Option<&'a [u8]>) -> Lease {
    let mask = find(1)
        .and_then(ipv4)
        .map_or(24, |mask| u32::from(mask).leading_ones());
    let lease_seconds = find(51)
        .and_then(seconds)
        .filter(|s| *s > 0)
        .unwrap_or(86_400);
    let renew_seconds = find(58)
        .and_then(seconds)
        .filter(|s| *s > 0 && *s < lease_seconds)
        .unwrap_or(lease_seconds / 2);
    Lease {
        address,
        prefix: u8::try_from(mask).unwrap_or(24),
        router: find(3).and_then(ipv4),
        dns: find(6)
            .map(|v| {
                v.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|four| Ipv4Addr::from(*four))
                    .collect()
            })
            .unwrap_or_default(),
        server,
        lease_seconds,
        renew_seconds,
        mtu: find(26)
            .and_then(|v| Some(u16::from_be_bytes(v.get(..2)?.try_into().ok()?)))
            .filter(|mtu| *mtu >= 576),
    }
}

/// Reads a server's packet. `None` for anything that is not a reply to the exchange `xid` of `mac`: another
/// client's, a request, a truncated packet, one without the magic number or without a message type we act on,
/// or an OFFER or ACK without an address or without the server's identifier.
#[must_use]
pub fn parse(packet: &[u8], xid: u32, mac: [u8; 6]) -> Option<(Kind, Lease)> {
    if packet.first() != Some(&2) || packet.get(4..8)? != xid.to_be_bytes() {
        return None;
    }
    if packet.get(28..34)? != mac || packet.get(236..240)? != MAGIC {
        return None;
    }
    let options = options(packet.get(OPTIONS_AT..)?);
    let find = |code: u8| {
        options
            .iter()
            .find(|(c, _)| *c == code)
            .map(|(_, value)| *value)
    };
    let kind = match *find(53)?.first()? {
        OFFER => Kind::Offer,
        ACK => Kind::Ack,
        NAK => Kind::Nak,
        _ => return None,
    };
    let address = ipv4(packet.get(16..20)?)?;
    let server = find(54).and_then(ipv4);
    if kind == Kind::Nak {
        let server = server.unwrap_or(Ipv4Addr::UNSPECIFIED);
        let lease = Lease {
            address,
            prefix: 0,
            router: None,
            dns: Vec::new(),
            server,
            lease_seconds: 0,
            renew_seconds: 0,
            mtu: None,
        };
        return Some((kind, lease));
    }
    if address.is_unspecified()
        || address.is_broadcast()
        || address.is_multicast()
        || address.is_loopback()
    {
        return None;
    }
    let lease = terms(address, server?, &find);
    Some((kind, lease))
}

#[cfg(test)]
#[path = "dhcp_tests.rs"]
mod tests;
