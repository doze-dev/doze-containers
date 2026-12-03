//! Every request decoded again by the readers of `replies`, which were written apart from the builders.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::*;
use crate::netlink::replies::{attributes, link, messages};

fn one(bytes: &[u8]) -> (u16, u16, u32, Vec<u8>) {
    let all = messages(bytes);
    assert_eq!(all.len(), 1, "one whole message, nothing after it");
    assert_eq!(bytes.len() % 4, 0);
    (
        all[0].kind,
        all[0].flags,
        all[0].seq,
        all[0].payload.to_vec(),
    )
}

#[test]
fn link_up_is_the_32_bytes_iproute2_sends() {
    let message = link_up(1);
    if cfg!(target_endian = "little") {
        assert_eq!(
            message,
            [
                32, 0, 0, 0, 16, 0, 5, 0, 1, 0, 0, 0, 0, 0, 0, 0, // nlmsghdr
                0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, // ifinfomsg
            ]
        );
    }
}

#[test]
fn a_bridge_is_a_new_link_of_kind_bridge_with_its_settings() {
    let settings = Change {
        mtu: Some(1450),
        mac: Some([2, 0, 0, 0, 0, 9]),
        ..Change::default()
    };
    let (kind, flags, seq, payload) = one(&new_bridge(7, "br-abc", &settings));
    assert_eq!(
        (kind, flags, seq),
        (16, 0x605, 7),
        "RTM_NEWLINK, request|ack|create|excl"
    );
    let read = link(&payload).unwrap();
    assert_eq!(
        (read.name.as_str(), read.kind.as_str(), read.mtu, read.index),
        ("br-abc", "bridge", 1450, 0)
    );
    assert_eq!(read.mac, Some([2, 0, 0, 0, 0, 9]));
}

#[test]
fn a_veth_pair_carries_its_peer_whole_inside_it() {
    let host = Change {
        master: Some(4),
        mtu: Some(1500),
        up: None,
        ..Change::default()
    };
    let peer = Change {
        name: Some("eth0"),
        mac: Some([0x02, 1, 2, 3, 4, 5]),
        mtu: Some(1500),
        netns_fd: Some(9),
        ..Change::default()
    };
    let (kind, _, _, payload) = one(&new_veth(3, "vd0001", &host, &peer));
    assert_eq!(kind, 16);
    let outer = link(&payload).unwrap();
    assert_eq!(
        (outer.name.as_str(), outer.kind.as_str(), outer.master),
        ("vd0001", "veth", 4)
    );
    // linkinfo(18) > data(2) > peer(1) > ifinfomsg + attributes
    let top = attributes(&payload[16..]);
    let info = attributes(top.iter().find(|(k, _)| *k == 18).unwrap().1);
    let data = attributes(info.iter().find(|(k, _)| *k == 2).unwrap().1);
    let inner = data.iter().find(|(k, _)| *k == 1).unwrap().1;
    let read = link(inner).unwrap();
    assert_eq!(
        (read.name.as_str(), read.mac, read.mtu),
        ("eth0", Some([2, 1, 2, 3, 4, 5]), 1500)
    );
    let ns = attributes(&inner[16..])
        .into_iter()
        .find(|(k, _)| *k == 28)
        .unwrap()
        .1
        .to_vec();
    assert_eq!(ns, 9u32.to_ne_bytes());
}

#[test]
fn set_link_changes_only_what_is_asked() {
    let (kind, flags, _, payload) = one(&set_link(
        2,
        5,
        &Change {
            up: Some(true),
            ..Change::default()
        },
    ));
    assert_eq!((kind, flags, payload.len()), (19, 5, 16));
    let read = link(&payload).unwrap();
    assert_eq!((read.index, read.flags & 1), (5, 1));
    assert_eq!(
        payload[12..16],
        1u32.to_ne_bytes(),
        "the change mask is IFF_UP"
    );
    let (_, _, _, down) = one(&set_link(
        2,
        5,
        &Change {
            up: Some(false),
            name: Some("eth1"),
            ..Change::default()
        },
    ));
    let read = link(&down).unwrap();
    assert_eq!((read.flags & 1, read.name.as_str()), (0, "eth1"));
    let (_, _, _, moved) = one(&set_link(
        2,
        5,
        &Change {
            master: Some(0),
            ..Change::default()
        },
    ));
    assert_eq!(moved[12..16], 0u32.to_ne_bytes(), "no flag is touched");
    assert_eq!(
        attributes(&moved[16..]),
        vec![(10, &0u32.to_ne_bytes()[..])]
    );
}

#[test]
fn delete_get_and_dump_name_what_they_mean() {
    let (kind, flags, _, payload) = one(&del_link(1, 12));
    assert_eq!((kind, flags, link(&payload).unwrap().index), (17, 5, 12));
    let (kind, flags, _, payload) = one(&get_link(1, "eth0"));
    assert_eq!(
        (kind, flags, link(&payload).unwrap().name.as_str()),
        (18, 1, "eth0")
    );
    let (kind, flags, _, _) = one(&dump_links(1));
    assert_eq!((kind, flags), (18, 0x301));
}

#[test]
fn an_isolated_port_is_a_nested_protinfo_in_the_bridge_family() {
    let (kind, _, _, payload) = one(&isolate_port(1, 6, true));
    assert_eq!((kind, payload[0]), (19, 7), "RTM_SETLINK, AF_BRIDGE");
    let raw = u16::from_ne_bytes([payload[18], payload[19]]);
    assert_eq!(raw, 12 | 0x8000, "IFLA_PROTINFO with the nested flag");
    let top = attributes(&payload[16..]);
    assert_eq!(attributes(top[0].1), vec![(33, &[1u8][..])]);
}

#[test]
fn an_ipv4_address_has_its_prefix_and_broadcast() {
    let address = IpAddr::V4(Ipv4Addr::new(172, 20, 0, 2));
    let (kind, flags, _, payload) = one(&new_address(4, 3, address, 16));
    assert_eq!((kind, flags), (20, 0x605));
    assert_eq!(
        &payload[..8],
        &[2, 16, 0, 0, 3, 0, 0, 0][..if cfg!(target_endian = "little") { 8 } else { 4 }]
    );
    let attrs = attributes(&payload[8..]);
    assert_eq!(
        attrs,
        vec![
            (2, &[172, 20, 0, 2][..]),
            (1, &[172, 20, 0, 2][..]),
            (4, &[172, 20, 255, 255][..])
        ]
    );
    // A /31 and a /32 have no broadcast address.
    let (_, _, _, payload) = one(&new_address(4, 3, address, 32));
    assert_eq!(attributes(&payload[8..]).len(), 2);
}

#[test]
fn an_ipv6_address_skips_duplicate_detection() {
    let address = IpAddr::V6(Ipv6Addr::new(0xfd00, 0, 0, 1, 0, 0, 0, 2));
    let (_, _, _, payload) = one(&new_address(4, 3, address, 64));
    assert_eq!(&payload[..3], &[10, 64, 2]);
    let attrs = attributes(&payload[8..]);
    assert_eq!((attrs.len(), attrs[0].1.len()), (2, 16));
}

#[test]
fn routes_are_default_or_to_a_prefix_through_a_gateway() {
    let gateway = IpAddr::V4(Ipv4Addr::new(172, 20, 0, 1));
    let (kind, flags, _, payload) = one(&new_route(9, None, gateway, 2));
    assert_eq!((kind, flags), (24, 0x605));
    assert_eq!(&payload[..8], &[2, 0, 0, 0, 254, 4, 0, 1]);
    assert_eq!(
        attributes(&payload[12..]),
        vec![(5, &[172, 20, 0, 1][..]), (4, &2u32.to_ne_bytes()[..])]
    );
    let to = (IpAddr::V4(Ipv4Addr::new(10, 1, 0, 0)), 16);
    let (_, _, _, payload) = one(&new_route(9, Some(to), gateway, 2));
    assert_eq!(payload[1], 16);
    assert_eq!(attributes(&payload[12..])[0], (1, &[10, 1, 0, 0][..]));
    let v6 = IpAddr::V6(Ipv6Addr::new(0xfd00, 0, 0, 1, 0, 0, 0, 1));
    let (_, _, _, payload) = one(&new_route(9, None, v6, 2));
    assert_eq!(
        (payload[0], attributes(&payload[12..])[0].1.len()),
        (10, 16)
    );
}

#[test]
fn replies_are_split_and_a_cut_one_ends_the_list() {
    let mut two = link_up(1);
    two.extend_from_slice(&del_link(2, 3));
    assert_eq!(messages(&two).len(), 2);
    assert_eq!(messages(&two[..40]).len(), 1);
    assert_eq!(messages(&two[..10]).len(), 0);
    assert!(attributes(&[5, 0, 1, 0, 9]).len() == 1 && attributes(&[9, 0, 1, 0, 9]).is_empty());
    // An acknowledgement and a refusal.
    let mut ack = Message::new(2, 0, 1).fixed(&0i32.to_ne_bytes()).finish();
    assert_eq!(crate::netlink::ack(&ack), Some(Ok(())));
    ack[16..20].copy_from_slice(&(-17i32).to_ne_bytes());
    assert_eq!(crate::netlink::ack(&ack), Some(Err(17)));
    assert_eq!(crate::netlink::ack(&link_up(1)), None);
}

#[test]
fn deleting_the_default_route_names_only_the_family() {
    let (kind, flags, _, payload) = one(&del_default_route(1, false));
    assert_eq!(
        (kind, flags, payload.as_slice()),
        (25, 5, &[2u8, 0, 0, 0, 254, 0, 255, 0, 0, 0, 0, 0][..])
    );
    assert_eq!(one(&del_default_route(1, true)).3[0], 10);
    let (kind, _, _, payload) = one(&del_address(
        1,
        3,
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)),
        24,
    ));
    assert_eq!((kind, payload[0], payload[1]), (21, 2, 24));
    assert_eq!(attributes(&payload[8..]), vec![(2, &[10, 0, 0, 2][..])]);
}

#[test]
fn a_neighbour_is_replaced_whole_and_left_stale() {
    let address = IpAddr::V4(Ipv4Addr::new(172, 17, 0, 2));
    let mac = [0x02, 0x42, 0xac, 0x11, 0x00, 0x02];
    let (kind, flags, seq, payload) = one(&set_neighbour(9, 5, address, mac));
    assert_eq!((kind, flags, seq), (28, 0x505, 9));
    let index = 5u32.to_ne_bytes();
    let stale = 4u16.to_ne_bytes();
    assert_eq!(
        &payload[..12],
        &[
            2, 0, 0, 0, index[0], index[1], index[2], index[3], stale[0], stale[1], 0, 0
        ]
    );
    assert_eq!(
        attributes(&payload[12..]),
        vec![(1, &[172, 17, 0, 2][..]), (2, &mac[..])]
    );
    let v6 = IpAddr::V6(Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 2));
    let (_, _, _, payload) = one(&set_neighbour(1, 5, v6, mac));
    assert_eq!(
        (payload[0], attributes(&payload[12..])[0].1.len()),
        (10, 16)
    );
}
