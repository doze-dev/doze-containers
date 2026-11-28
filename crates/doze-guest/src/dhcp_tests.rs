//! The client's packets read back field by field, and the server's packets as a real server lays them out.

use std::net::Ipv4Addr;

use proptest::prelude::*;

use super::*;

const MAC: [u8; 6] = [0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee];

/// A server's packet as Apple's `bootpd` sends it: (code, value) options after the fixed part.
fn reply(xid: u32, mac: [u8; 6], yiaddr: [u8; 4], opts: &[(u8, &[u8])]) -> Vec<u8> {
    let mut packet = vec![0u8; 240];
    packet[0] = 2;
    packet[1] = 1;
    packet[2] = 6;
    packet[4..8].copy_from_slice(&xid.to_be_bytes());
    packet[16..20].copy_from_slice(&yiaddr);
    packet[28..34].copy_from_slice(&mac);
    packet[236..240].copy_from_slice(&MAGIC);
    for (code, value) in opts {
        packet.push(*code);
        packet.push(value.len() as u8);
        packet.extend_from_slice(value);
    }
    packet.push(255);
    packet
}

fn sent_options(packet: &[u8]) -> Vec<(u8, Vec<u8>)> {
    options(&packet[240..])
        .into_iter()
        .map(|(c, v)| (c, v.to_vec()))
        .collect()
}

#[test]
fn discover_is_a_broadcast_request_with_our_address_and_wishes() {
    let packet = discover(0xdead_beef, MAC);
    assert_eq!(packet.len(), 300, "padded to the BOOTP minimum");
    assert_eq!(&packet[..4], &[1, 1, 6, 0]);
    assert_eq!(&packet[4..8], &[0xde, 0xad, 0xbe, 0xef]);
    assert_eq!(&packet[10..12], &[0x80, 0], "answer by broadcast");
    assert_eq!(&packet[12..28], &[0u8; 16], "no addresses yet");
    assert_eq!(&packet[28..34], &MAC);
    assert_eq!(&packet[236..240], &[99, 130, 83, 99]);
    let opts = sent_options(&packet);
    assert_eq!(opts[0], (53, vec![1]));
    assert_eq!(opts[1], (61, vec![1, 0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee]));
    assert_eq!(opts[2], (55, vec![1, 3, 6, 26, 51, 58]));
    assert_eq!(opts.len(), 4);
}

fn offer() -> Lease {
    let packet = reply(
        7,
        MAC,
        [192, 168, 64, 5],
        &[
            (53, &[2]),
            (54, &[192, 168, 64, 1]),
            (51, &86_400u32.to_be_bytes()),
            (1, &[255, 255, 255, 0]),
            (3, &[192, 168, 64, 1]),
            (6, &[192, 168, 64, 1, 1, 1, 1, 1]),
        ],
    );
    let (kind, lease) = parse(&packet, 7, MAC).unwrap();
    assert_eq!(kind, Kind::Offer);
    lease
}

#[test]
fn an_offer_gives_address_prefix_router_resolvers_and_times() {
    let lease = offer();
    assert_eq!(lease.address, Ipv4Addr::new(192, 168, 64, 5));
    assert_eq!(
        (lease.prefix, lease.router),
        (24, Some(Ipv4Addr::new(192, 168, 64, 1)))
    );
    assert_eq!(
        lease.dns,
        vec![Ipv4Addr::new(192, 168, 64, 1), Ipv4Addr::new(1, 1, 1, 1)]
    );
    assert_eq!(
        (lease.lease_seconds, lease.renew_seconds, lease.mtu),
        (86_400, 43_200, None)
    );
}

#[test]
fn request_names_the_offer_and_renew_speaks_from_the_address() {
    let lease = offer();
    let packet = request(8, MAC, &lease);
    assert_eq!(&packet[10..12], &[0x80, 0]);
    assert_eq!(
        &packet[12..16],
        &[0; 4],
        "ciaddr stays empty until the address is ours"
    );
    let opts = sent_options(&packet);
    assert_eq!(opts[0], (53, vec![3]));
    assert!(
        opts.contains(&(50, vec![192, 168, 64, 5])) && opts.contains(&(54, vec![192, 168, 64, 1]))
    );
    let packet = renew(9, MAC, &lease);
    assert_eq!(
        (&packet[10..12], &packet[12..16]),
        (&[0u8, 0][..], &[192u8, 168, 64, 5][..])
    );
    let opts = sent_options(&packet);
    assert!(
        opts.iter().all(|(code, _)| *code != 50 && *code != 54),
        "RFC 2131 4.3.2: neither in RENEWING"
    );
}

#[test]
fn an_ack_may_set_its_own_renewal_and_mtu_and_a_nak_needs_nothing() {
    let ack = reply(
        7,
        MAC,
        [10, 0, 0, 9],
        &[
            (53, &[5]),
            (54, &[10, 0, 0, 1]),
            (51, &600u32.to_be_bytes()),
            (58, &100u32.to_be_bytes()),
            (1, &[255, 255, 0, 0]),
            (26, &1400u16.to_be_bytes()),
        ],
    );
    let (kind, lease) = parse(&ack, 7, MAC).unwrap();
    assert_eq!(
        (
            kind,
            lease.prefix,
            lease.lease_seconds,
            lease.renew_seconds,
            lease.mtu
        ),
        (Kind::Ack, 16, 600, 100, Some(1400))
    );
    let nak = reply(7, MAC, [0; 4], &[(53, &[6]), (54, &[10, 0, 0, 1])]);
    assert_eq!(parse(&nak, 7, MAC).unwrap().0, Kind::Nak);
}

#[test]
fn packets_that_are_not_ours_or_not_whole_are_passed_over() {
    let good = reply(7, MAC, [10, 0, 0, 9], &[(53, &[2]), (54, &[10, 0, 0, 1])]);
    assert!(parse(&good, 7, MAC).is_some());
    assert!(parse(&good, 8, MAC).is_none(), "another exchange");
    assert!(
        parse(&good, 7, [2, 0, 0, 0, 0, 1]).is_none(),
        "another client"
    );
    let mut request = good.clone();
    request[0] = 1;
    assert!(parse(&request, 7, MAC).is_none(), "a request, not a reply");
    let mut magic = good.clone();
    magic[236] = 0;
    assert!(parse(&magic, 7, MAC).is_none());
    for cut in 0..good.len() - 1 {
        // Cut anywhere: no panic, and never a lease from a packet that lost its server identifier.
        if let Some((_, lease)) = parse(&good[..cut], 7, MAC) {
            assert_eq!(lease.server, Ipv4Addr::new(10, 0, 0, 1));
        }
    }
    assert!(
        parse(&reply(7, MAC, [10, 0, 0, 9], &[(53, &[2])]), 7, MAC).is_none(),
        "no server identifier"
    );
    assert!(
        parse(
            &reply(7, MAC, [0; 4], &[(53, &[2]), (54, &[10, 0, 0, 1])]),
            7,
            MAC
        )
        .is_none(),
        "no address"
    );
    assert!(
        parse(
            &reply(7, MAC, [255; 4], &[(53, &[5]), (54, &[10, 0, 0, 1])]),
            7,
            MAC
        )
        .is_none()
    );
    assert!(
        parse(
            &reply(7, MAC, [10, 0, 0, 9], &[(53, &[8]), (54, &[10, 0, 0, 1])]),
            7,
            MAC
        )
        .is_none(),
        "INFORM"
    );
    // A zero lease or a renewal after the lease's end falls back to the defaults.
    let odd = reply(
        7,
        MAC,
        [10, 0, 0, 9],
        &[
            (53, &[5]),
            (54, &[10, 0, 0, 1]),
            (51, &[0; 4]),
            (58, &u32::MAX.to_be_bytes()),
        ],
    );
    let lease = parse(&odd, 7, MAC).unwrap().1;
    assert_eq!((lease.lease_seconds, lease.renew_seconds), (86_400, 43_200));
}

proptest! {
    /// Any bytes at all: no panic, and what is accepted is a usable address with a server.
    #[test]
    fn parse_never_panics_and_never_accepts_nonsense(bytes in proptest::collection::vec(any::<u8>(), 0..600), xid in any::<u32>()) {
        if let Some((kind, lease)) = parse(&bytes, xid, MAC)
            && kind != Kind::Nak
        {
            prop_assert!(!lease.address.is_unspecified() && !lease.address.is_broadcast());
            prop_assert!(lease.prefix <= 32 && lease.renew_seconds <= lease.lease_seconds);
        }
    }

    /// A well-formed reply with random options after it (some cut short) is read or passed over, never a panic;
    /// and its fixed fields are read exactly.
    #[test]
    fn a_reply_with_any_options_is_read(
        yiaddr in any::<[u8; 4]>(), server in any::<[u8; 4]>(), mask_bits in 0u32..=32,
        junk in proptest::collection::vec((1u8..255, proptest::collection::vec(any::<u8>(), 0..20)), 0..12),
        cut in 0usize..40,
    ) {
        let mask = u32::MAX.checked_shl(32 - mask_bits).unwrap_or(0).to_be_bytes();
        let mut opts: Vec<(u8, &[u8])> = vec![(53, &[5]), (54, &server), (1, &mask)];
        opts.extend(junk.iter().filter(|(c, _)| ![53, 54, 1].contains(c)).map(|(c, v)| (*c, v.as_slice())));
        let packet = reply(1, MAC, yiaddr, &opts);
        let whole = parse(&packet, 1, MAC);
        let address = Ipv4Addr::from(yiaddr);
        if address.is_unspecified() || address.is_broadcast() || address.is_multicast() || address.is_loopback() {
            prop_assert!(whole.is_none());
        } else {
            let (_, lease) = whole.unwrap();
            prop_assert_eq!((lease.address, lease.server, u32::from(lease.prefix)), (address, Ipv4Addr::from(server), mask_bits));
        }
        let _ = parse(&packet[..packet.len().saturating_sub(cut)], 1, MAC);
    }
}
