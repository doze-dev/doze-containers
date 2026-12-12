//! The pure half of the UDP road from a container to the Mac (`linux/net/hostloop_udp.rs`, decision 0026): the
//! helper's request, where a datagram was going, the control messages that say it, the ICMP error that refuses it,
//! and the table of sessions with its bounds.
//!
//! **Where a datagram was going.** A rule in the container's namespace moves UDP to the router and to the doze
//! zone's block to one UDP socket on 127.0.0.11. The kernel rewrites the packet's destination for that, so the
//! socket cannot read it from the packet: `IP_RECVORIGDSTADDR` gives the rewritten one (proven by the root test
//! `ip_recvorigdstaddr_gives_the_rewritten_destination_not_the_original`). The rule therefore writes the destination
//! into the connection's mark first (`nft::Action::DnatKeeping`), a second rule copies that onto each packet, and
//! the socket reads each datagram's mark (`SO_RCVMARK`). The mark's bytes are `p1 p2 c d`: the port, big-endian,
//! and the last two octets of a zone address (the first two are 198.19, and `c` is below 128 in the block); for the
//! router, `p1 p2 0x80 0`.
//!
//! **The request**, version 3, 8 bytes: `[3, 17, a, b, c, d, port_hi, port_lo]`. 17 is UDP. 0.0.0.0 asks for the
//! Mac's loopback (127.0.0.1, then ::1); any other address must be in the zone's block, as for version 2. The
//! helper answers one byte as for versions 1 and 2. After "connected" each datagram goes with its two-byte length
//! ([`crate::datagram`]) both ways; from the helper an empty one means the Mac's socket was refused (an ICMP port
//! unreachable there), which the agent passes on to the container as one ([`port_unreachable`]).

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::{Duration, Instant};

/// The first byte of a request for UDP.
pub const VERSION_UDP: u8 = 3;
/// The protocol number a version 3 request carries: UDP.
pub const PROTO_UDP: u8 = 17;
/// How long a session lives with no datagram either way (Docker's proxy and gvisor-tap-vsock use the same).
pub const IDLE: Duration = Duration::from_secs(90);
/// The most sessions of one listener (decision 0022's bound). Past it the session idle longest is ended.
pub const MOST: usize = 1024;

/// What the agent sends the helper for UDP to `to`: [`Ipv4Addr::UNSPECIFIED`] for the Mac's loopback, else an
/// address in the zone's block.
#[must_use]
pub fn request(to: SocketAddrV4) -> [u8; 8] {
    let [a, b, c, d] = to.ip().octets();
    let [high, low] = to.port().to_be_bytes();
    [VERSION_UDP, PROTO_UDP, a, b, c, d, high, low]
}

/// Where the datagram whose mark is `mark` was going: the request's address (0.0.0.0 for the router, which is the
/// Mac's loopback) and its port. `None` for a mark the rules did not write (0: a datagram sent to 127.0.0.11
/// itself), a port of 0, or a router mark whose second byte is not 0.
#[must_use]
pub fn destination(mark: u32) -> Option<SocketAddrV4> {
    let [high, low, c, d] = mark.to_ne_bytes();
    let port = u16::from_be_bytes([high, low]);
    if port == 0 {
        return None;
    }
    if c & 0x80 == 0 {
        return Some(SocketAddrV4::new(Ipv4Addr::new(198, 19, c, d), port));
    }
    (c == 0x80 && d == 0).then_some(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port))
}

/// The mark [`destination`] reads, as the rules write it (for tests, and to say what the rules must do).
#[must_use]
pub fn mark_for(to: SocketAddrV4) -> u32 {
    let [_, _, c, d] = to.ip().octets();
    let [high, low] = to.port().to_be_bytes();
    let (c, d) = if to.ip().is_unspecified() {
        (0x80, 0)
    } else {
        (c, d)
    };
    u32::from_ne_bytes([high, low, c, d])
}

/// `SOL_SOCKET`, `SO_MARK`: the control message `SO_RCVMARK` gives.
const MARK: (i32, i32) = (1, 36);
/// `SOL_IP`, `IP_ORIGDSTADDR`: the control message `IP_RECVORIGDSTADDR` gives.
const ORIGINAL: (i32, i32) = (0, 20);
/// A control message's header on a 64-bit Linux (`struct cmsghdr`: a `size_t` length, the level, the type).
const HEADER: usize = 16;

/// Each control message of a `recvmsg` (`control` as the kernel filled it), as its level, type and data. A length
/// that does not fit ends the walk.
fn messages(control: &[u8]) -> impl Iterator<Item = (i32, i32, &[u8])> {
    let mut at = 0usize;
    std::iter::from_fn(move || {
        let head = control.get(at..at.checked_add(HEADER)?)?;
        let length = usize::try_from(u64::from_ne_bytes(head.get(..8)?.try_into().ok()?)).ok()?;
        let level = i32::from_ne_bytes(head.get(8..12)?.try_into().ok()?);
        let kind = i32::from_ne_bytes(head.get(12..16)?.try_into().ok()?);
        let data = control.get(at + HEADER..at.checked_add(length)?)?;
        at = at.checked_add(length.checked_add(7)? & !7)?;
        Some((level, kind, data))
    })
}

/// The datagram's mark, from its control messages.
#[must_use]
pub fn mark_of(control: &[u8]) -> Option<u32> {
    messages(control)
        .find(|(level, kind, _)| (*level, *kind) == MARK)
        .and_then(|(_, _, data)| Some(u32::from_ne_bytes(data.get(..4)?.try_into().ok()?)))
}

/// The destination `IP_RECVORIGDSTADDR` gives, from the control messages (a `sockaddr_in`).
#[must_use]
pub fn original_of(control: &[u8]) -> Option<SocketAddrV4> {
    let (_, _, data) = messages(control).find(|(level, kind, _)| (*level, *kind) == ORIGINAL)?;
    let port = u16::from_be_bytes(data.get(2..4)?.try_into().ok()?);
    let address: [u8; 4] = data.get(4..8)?.try_into().ok()?;
    Some(SocketAddrV4::new(Ipv4Addr::from(address), port))
}

/// The internet checksum of `bytes`.
fn checksum(bytes: &[u8]) -> u16 {
    let mut sum: u32 = bytes
        .chunks(2)
        .map(|pair| {
            u32::from(u16::from_be_bytes([
                pair.first().copied().unwrap_or(0),
                pair.get(1).copied().unwrap_or(0),
            ]))
        })
        .sum();
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !u16::try_from(sum).unwrap_or(0xffff)
}

/// The ICMP message (type 3, code 3: port unreachable) that refuses a datagram of `length` bytes from `client` to
/// `listener` (the UDP listener, as the rule rewrote it). Sent from 127.0.0.11 to the client by a raw socket in the
/// container's namespace, the kernel's address translation turns it into one from the datagram's real destination,
/// so the container's client fails at once with "connection refused".
#[must_use]
pub fn port_unreachable(client: SocketAddrV4, listener: SocketAddrV4, length: usize) -> Vec<u8> {
    let [th, tl] = u16::try_from(28 + length).unwrap_or(u16::MAX).to_be_bytes();
    let [uh, ul] = u16::try_from(8 + length).unwrap_or(u16::MAX).to_be_bytes();
    let [s1, s2, s3, s4] = client.ip().octets();
    let [d1, d2, d3, d4] = listener.ip().octets();
    let ip = |sum: u16| {
        let [c1, c2] = sum.to_be_bytes();
        [
            0x45, 0, th, tl, 0, 0, 0x40, 0, 64, PROTO_UDP, c1, c2, s1, s2, s3, s4, d1, d2, d3, d4,
        ]
    };
    let inner = ip(checksum(&ip(0)));
    let [sh, sl] = client.port().to_be_bytes();
    let [dh, dl] = listener.port().to_be_bytes();
    let message = |sum: u16| {
        let [k1, k2] = sum.to_be_bytes();
        let mut bytes = vec![3, 3, k1, k2, 0, 0, 0, 0];
        bytes.extend_from_slice(&inner);
        bytes.extend_from_slice(&[sh, sl, dh, dl, uh, ul, 0, 0]);
        bytes
    };
    message(checksum(&message(0)))
}

/// One session: a container's socket (`client`) and where it sent (`to`, as [`destination`] says it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    /// The container's socket.
    pub client: SocketAddrV4,
    /// Where it sent.
    pub to: SocketAddrV4,
}

/// What the table holds for a key.
#[derive(Debug)]
enum Held<V> {
    Live(V),
    /// The helper would not carry it (an older helper, or one at its bound): its datagrams are dropped until it has
    /// been quiet for [`IDLE`], so a client that keeps sending does not make a connection to the helper each time.
    Refused,
}

/// The sessions of one listener, with when each last had a datagram from the container.
#[derive(Debug)]
pub struct Table<V> {
    held: HashMap<Key, (Held<V>, Instant)>,
    most: usize,
}

/// What [`Table::find`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Found<'a, V> {
    /// A session: send to it.
    Live(&'a V),
    /// A refused one: drop the datagram.
    Refused,
    /// None: make one.
    New,
}

impl<V> Table<V> {
    /// An empty table of at most `most` sessions.
    #[must_use]
    pub fn new(most: usize) -> Self {
        Self {
            held: HashMap::new(),
            most: most.max(1),
        }
    }

    /// How many keys it holds, refused ones included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.held.len()
    }

    /// Whether it holds none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// The key's session, as of `now`, which counts as its latest datagram.
    pub fn find(&mut self, key: &Key, now: Instant) -> Found<'_, V> {
        match self.held.get_mut(key) {
            Some((held, last)) => {
                *last = now;
                match held {
                    Held::Live(value) => Found::Live(value),
                    Held::Refused => Found::Refused,
                }
            }
            None => Found::New,
        }
    }

    /// Adds a session; at the bound the one quiet longest goes first, and is returned to be ended.
    pub fn insert(&mut self, key: Key, value: V, now: Instant) -> Option<V> {
        let mut out = None;
        if self.held.len() >= self.most && !self.held.contains_key(&key) {
            let oldest = self
                .held
                .iter()
                .min_by_key(|(_, (_, last))| *last)
                .map(|(k, _)| *k);
            if let Some((Held::Live(gone), _)) = oldest.and_then(|k| self.held.remove(&k)) {
                out = Some(gone);
            }
        }
        self.held.insert(key, (Held::Live(value), now));
        out
    }

    /// Marks a key refused, as of its latest datagram.
    pub fn refuse(&mut self, key: &Key) {
        if let Some((held, _)) = self.held.get_mut(key) {
            *held = Held::Refused;
        }
    }

    /// Takes a key away: its session ended.
    pub fn remove(&mut self, key: &Key) -> Option<V> {
        match self.held.remove(key) {
            Some((Held::Live(value), _)) => Some(value),
            _ => None,
        }
    }

    /// Takes away every key quiet for `idle` as of `now`; returns the sessions among them, to be ended.
    pub fn expire(&mut self, now: Instant, idle: Duration) -> Vec<V> {
        let quiet: Vec<Key> = self
            .held
            .iter()
            .filter(|(_, (_, last))| now.saturating_duration_since(*last) >= idle)
            .map(|(k, _)| *k)
            .collect();
        quiet.iter().filter_map(|k| self.remove(k)).collect()
    }

    /// The keys of the live sessions `ended` says have ended.
    pub fn ended(&self, ended: impl Fn(&V) -> bool) -> Vec<Key> {
        self.held
            .iter()
            .filter(|(_, (held, _))| matches!(held, Held::Live(v) if ended(v)))
            .map(|(k, _)| *k)
            .collect()
    }
}

#[cfg(test)]
#[path = "udproad_tests.rs"]
mod tests;
