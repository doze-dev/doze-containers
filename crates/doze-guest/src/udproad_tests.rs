#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::{Duration, Instant};

use super::*;

fn at(a: [u8; 4], port: u16) -> SocketAddrV4 {
    SocketAddrV4::new(Ipv4Addr::from(a), port)
}

#[test]
fn a_udp_request_is_version_3_udp_the_address_and_the_port() {
    assert_eq!(
        request(at([198, 19, 83, 116], 9000)),
        [3, 17, 198, 19, 83, 116, 0x23, 0x28]
    );
    // The Mac's loopback is 0.0.0.0.
    assert_eq!(
        request(at([0, 0, 0, 0], 47_811)),
        [3, 17, 0, 0, 0, 0, 0xba, 0xc3]
    );
}

#[test]
fn the_mark_says_a_zone_address_or_the_router_and_the_port() {
    for to in [
        at([198, 19, 0, 2], 1),
        at([198, 19, 83, 116], 9000),
        at([198, 19, 127, 255], 65_535),
        at([0, 0, 0, 0], 47_811),
    ] {
        assert_eq!(destination(mark_for(to)), Some(to), "{to}");
    }
    // The bytes as the rules write them on a little-endian machine: p1 p2 c d.
    #[cfg(target_endian = "little")]
    {
        assert_eq!(mark_for(at([198, 19, 83, 116], 9000)), 0x7453_2823);
        assert_eq!(mark_for(at([0, 0, 0, 0], 9000)), 0x0080_2823);
    }
}

#[test]
fn a_mark_the_rules_did_not_write_says_nothing() {
    assert_eq!(destination(0), None);
    // Port 0.
    assert_eq!(destination(u32::from_ne_bytes([0, 0, 83, 116])), None);
    // A router mark with anything in its second byte.
    assert_eq!(destination(u32::from_ne_bytes([0x23, 0x28, 0x80, 1])), None);
    assert_eq!(destination(u32::from_ne_bytes([0x23, 0x28, 0x81, 0])), None);
    // Every other mark is in the block or the router: nothing outside them can come out.
    for c in 0..=255u8 {
        for d in [0u8, 1, 255] {
            if let Some(to) = destination(u32::from_ne_bytes([0, 53, c, d])) {
                assert!(
                    to.ip().is_unspecified() || crate::zone::contains(*to.ip()),
                    "{to}"
                );
            }
        }
    }
}

/// One control message as a 64-bit Linux kernel writes it.
fn cmsg(level: i32, kind: i32, data: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&(16 + data.len() as u64).to_ne_bytes());
    bytes.extend_from_slice(&level.to_ne_bytes());
    bytes.extend_from_slice(&kind.to_ne_bytes());
    bytes.extend_from_slice(data);
    while bytes.len() % 8 != 0 {
        bytes.push(0);
    }
    bytes
}

#[test]
fn the_mark_and_the_original_destination_are_read_from_the_control_messages() {
    let mut sockaddr = vec![2, 0, 0x1f, 0x90, 127, 0, 0, 11];
    sockaddr.extend_from_slice(&[0; 8]);
    let mut control = cmsg(0, 20, &sockaddr);
    control.extend(cmsg(1, 36, &0x7453_2823u32.to_ne_bytes()));
    assert_eq!(mark_of(&control), Some(0x7453_2823));
    assert_eq!(original_of(&control), Some(at([127, 0, 0, 11], 8080)));
    assert_eq!(
        mark_of(&control[..24]),
        None,
        "the mark's message cut short"
    );
    assert_eq!(mark_of(&[]), None);
    // A length running past the end, or one shorter than the header, ends the walk.
    let mut lying = cmsg(1, 36, &[1, 2, 3, 4]);
    lying[..8].copy_from_slice(&4096u64.to_ne_bytes());
    assert_eq!(mark_of(&lying), None);
    let mut short = cmsg(1, 36, &[1, 2, 3, 4]);
    short[..8].copy_from_slice(&3u64.to_ne_bytes());
    assert_eq!(mark_of(&short), None);
}

#[test]
fn any_control_bytes_are_safe() {
    let mut seed = 0x5eed_u64;
    for _ in 0..20_000 {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let length = usize::try_from(seed >> 58).unwrap();
        let bytes: Vec<u8> = (0..length)
            .map(|i| u8::try_from((seed >> (i % 56)) & 0xff).unwrap())
            .collect();
        let _ = (mark_of(&bytes), original_of(&bytes));
    }
}

fn sum(bytes: &[u8]) -> u32 {
    let mut total: u32 = bytes
        .chunks(2)
        .map(|p| u32::from(u16::from_be_bytes([p[0], *p.get(1).unwrap_or(&0)])))
        .sum();
    while total > 0xffff {
        total = (total & 0xffff) + (total >> 16);
    }
    total
}

#[test]
fn a_port_unreachable_names_the_datagram_and_its_checksums_hold() {
    let client = at([172, 17, 0, 2], 40_000);
    let listener = at([127, 0, 0, 11], 35_001);
    let icmp = port_unreachable(client, listener, 5);
    assert_eq!(icmp.len(), 36);
    assert_eq!(&icmp[..2], &[3, 3]);
    assert_eq!(sum(&icmp), 0xffff, "the ICMP checksum");
    let inner = &icmp[8..28];
    assert_eq!(sum(inner), 0xffff, "the inner IP header's checksum");
    assert_eq!(inner[9], 17);
    assert_eq!(&inner[12..16], &[172, 17, 0, 2]);
    assert_eq!(&inner[16..20], &[127, 0, 0, 11]);
    assert_eq!(u16::from_be_bytes([inner[2], inner[3]]), 33);
    let udp = &icmp[28..];
    assert_eq!(u16::from_be_bytes([udp[0], udp[1]]), 40_000);
    assert_eq!(u16::from_be_bytes([udp[2], udp[3]]), 35_001);
    assert_eq!(u16::from_be_bytes([udp[4], udp[5]]), 13);
}

fn key(n: u16) -> Key {
    Key {
        client: at([172, 17, 0, 2], n),
        to: at([198, 19, 1, 1], 9000),
    }
}

#[test]
fn a_session_is_found_until_it_is_removed() {
    let now = Instant::now();
    let mut table = Table::new(4);
    assert_eq!(table.find(&key(1), now), Found::New);
    assert!(table.insert(key(1), "one", now).is_none());
    assert_eq!(table.find(&key(1), now), Found::Live(&"one"));
    assert_eq!(
        table.find(&key(2), now),
        Found::New,
        "another source is another session"
    );
    assert_eq!(table.remove(&key(1)), Some("one"));
    assert!(table.is_empty());
}

#[test]
fn at_the_bound_the_session_quiet_longest_goes() {
    let start = Instant::now();
    let mut table = Table::new(3);
    for n in 0..3u16 {
        table.insert(key(n), n, start + Duration::from_secs(u64::from(n)));
    }
    // Key 0 is heard again, so key 1 is now the quietest.
    let _ = table.find(&key(0), start + Duration::from_secs(10));
    let gone = table.insert(key(9), 9, start + Duration::from_secs(11));
    assert_eq!(gone, Some(1));
    assert_eq!(table.len(), 3);
    assert_eq!(
        table.find(&key(1), start + Duration::from_secs(12)),
        Found::New
    );
    // A thousand more never grow it past its bound.
    for n in 100..1100u16 {
        table.insert(key(n), n, start + Duration::from_secs(u64::from(n)));
    }
    assert_eq!(table.len(), 3);
}

#[test]
fn a_session_quiet_for_the_idle_time_ends() {
    let start = Instant::now();
    let mut table = Table::new(MOST);
    table.insert(key(1), 1, start);
    table.insert(key(2), 2, start + Duration::from_secs(60));
    let ended = table.expire(start + IDLE - Duration::from_millis(1), IDLE);
    assert!(ended.is_empty());
    let ended = table.expire(start + IDLE, IDLE);
    assert_eq!(ended, vec![1]);
    assert_eq!(table.find(&key(2), start + IDLE), Found::Live(&2));
}

#[test]
fn a_refused_session_drops_its_datagrams_until_it_has_been_quiet() {
    let start = Instant::now();
    let mut table = Table::new(MOST);
    table.insert(key(1), 1, start);
    table.refuse(&key(1));
    // A client that keeps sending stays refused: no new connection to the helper each time.
    for s in 1..200u64 {
        assert_eq!(
            table.find(&key(1), start + Duration::from_secs(s)),
            Found::Refused
        );
    }
    let last = start + Duration::from_secs(199);
    assert!(
        table.expire(last + IDLE, IDLE).is_empty(),
        "a refused key holds no session"
    );
    assert_eq!(table.find(&key(1), last + IDLE), Found::New);
}

#[test]
fn ended_sessions_are_named() {
    let now = Instant::now();
    let mut table = Table::new(8);
    table.insert(key(1), true, now);
    table.insert(key(2), false, now);
    table.insert(key(3), true, now);
    table.refuse(&key(3));
    assert_eq!(table.ended(|done| *done), vec![key(1)]);
}
