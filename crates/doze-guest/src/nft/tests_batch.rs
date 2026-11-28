//! The batch's bytes, read back by a reader written apart from the writer.

use doze_runspec::net::Policy;

use super::tests_support::{big, policies, uplink};
use super::{Elements, batch, messages, remove_batch, ruleset};

/// One attribute: its type without the flag bits, whether it was marked nested, its payload.
struct Attr<'a>(u16, bool, &'a [u8]);

/// Splits attributes; panics unless they fill `bytes` exactly, each padded to four.
fn attrs(mut bytes: &[u8]) -> Vec<Attr<'_>> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let length = usize::from(u16::from_ne_bytes(bytes[0..2].try_into().unwrap()));
        let kind = u16::from_ne_bytes(bytes[2..4].try_into().unwrap());
        assert!(
            length >= 4 && length <= bytes.len(),
            "attribute of {length} in {}",
            bytes.len()
        );
        out.push(Attr(kind & 0x7fff, kind & 0x8000 != 0, &bytes[4..length]));
        let padded = (length + 3) & !3;
        assert!(padded <= bytes.len(), "an attribute's padding is missing");
        assert!(bytes[length..padded].iter().all(|b| *b == 0));
        bytes = &bytes[padded..];
    }
    out
}

struct Message<'a> {
    kind: u16,
    flags: u16,
    seq: u32,
    family: u8,
    res_id: u16,
    body: &'a [u8],
}

fn split(mut bytes: &[u8]) -> Vec<Message<'_>> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        assert_eq!(bytes.len() % 4, 0, "messages are aligned to four");
        let length = u32::from_ne_bytes(bytes[0..4].try_into().unwrap()) as usize;
        assert!(length >= 20 && length <= bytes.len());
        assert_eq!(
            &bytes[12..16],
            [0; 4],
            "the port id is the kernel's to fill"
        );
        assert_eq!(bytes[17], 0, "NFNETLINK_V0");
        out.push(Message {
            kind: u16::from_ne_bytes(bytes[4..6].try_into().unwrap()),
            flags: u16::from_ne_bytes(bytes[6..8].try_into().unwrap()),
            seq: u32::from_ne_bytes(bytes[8..12].try_into().unwrap()),
            family: bytes[16],
            res_id: u16::from_be_bytes(bytes[18..20].try_into().unwrap()),
            body: &bytes[20..length],
        });
        bytes = &bytes[(length + 3) & !3..];
    }
    out
}

fn text(bytes: &[u8]) -> &str {
    assert_eq!(bytes.last(), Some(&0), "strings end in a zero");
    std::str::from_utf8(&bytes[..bytes.len() - 1]).unwrap()
}

/// The names of a rule's expressions, in order, each with its attributes checked to parse.
fn expressions<'a>(rule: &Message<'a>) -> Vec<(&'a str, Vec<Attr<'a>>)> {
    let top = attrs(rule.body);
    let list = top.iter().find(|a| a.0 == 4).unwrap();
    assert!(list.1, "the expression list is nested");
    let mut out = Vec::new();
    for element in attrs(list.2) {
        assert_eq!((element.0, element.1), (1, true));
        let parts = attrs(element.2);
        assert_eq!((parts[0].0, parts[1].0, parts[1].1), (1, 2, true));
        out.push((text(parts[0].2), attrs(parts[1].2)));
    }
    out
}

fn count_rules(policy: &Policy) -> usize {
    ruleset(policy, &uplink())
        .chains
        .iter()
        .map(|c| c.rules.len())
        .sum()
}

#[test]
fn every_message_is_framed_numbered_and_flagged() {
    for policy in policies() {
        let rules = ruleset(&policy, &uplink());
        let bytes = batch(&rules, 100);
        let all = split(&bytes);
        let (first, last) = (all.first().unwrap(), all.last().unwrap());
        assert_eq!(
            (first.kind, first.flags, first.family, first.res_id),
            (0x10, 1, 0, 10)
        );
        assert_eq!(
            (last.kind, last.flags, last.family, last.res_id),
            (0x11, 1, 0, 10)
        );
        for (index, message) in all.iter().enumerate() {
            assert_eq!(message.seq, 100 + index as u32);
            if index == 0 || index == all.len() - 1 {
                assert!(message.body.is_empty());
                continue;
            }
            assert_eq!(message.kind >> 8, 10, "the nf_tables subsystem");
            assert_eq!((message.family, message.res_id), (1, 0), "the inet family");
            assert_eq!(
                message.flags & 0x5,
                0x5,
                "a request that asks for an acknowledgement"
            );
            let top = attrs(message.body);
            assert_eq!(
                (top[0].0, text(top[0].2)),
                (1, "doze"),
                "every message names the table first"
            );
        }
        let kinds: Vec<u16> = all.iter().map(|m| m.kind & 0xff).collect();
        let count = |kind: u16| {
            kinds[1..kinds.len() - 1]
                .iter()
                .filter(|k| **k == kind)
                .count()
        };
        let filled = rules.sets.iter().filter(|s| match &s.elements {
            Elements::Addresses(a) => !a.is_empty(),
            Elements::Interfaces(i) => !i.is_empty(),
        });
        assert_eq!(
            (count(0), count(2), count(3), count(8)),
            (1, 0, 6, 6),
            "one table, never deleted; six chains, each flushed"
        );
        assert_eq!(
            (count(9), count(14), count(12)),
            (6, 6, filled.count()),
            "six sets, each flushed, the non-empty ones filled"
        );
        assert_eq!(count(6), count_rules(&policy));
        // Chains and flushes come before any rule; a set comes before the rules that look into it.
        let first_rule = kinds.iter().position(|k| *k == 6).unwrap_or(kinds.len());
        assert!(kinds[..first_rule].iter().all(|k| *k != 6));
        assert!(kinds[first_rule..kinds.len() - 1].iter().all(|k| *k == 6));
        // The listing used for naming a refused message agrees with the reader here.
        let listed = messages(&bytes);
        assert_eq!(listed.len(), all.len());
        assert!(listed.iter().zip(&all).all(|(l, m)| l.0 == m.seq));
    }
}

#[test]
fn chains_sets_and_rules_say_what_the_descriptions_say() {
    let rules = ruleset(&big(), &uplink());
    let bytes = batch(&rules, 1);
    let all = split(&bytes);
    // The forward chain: a filter chain on hook 2 at priority 0 that drops by default.
    let chain = |name: &str| {
        let found = all.iter().find(|m| {
            m.kind & 0xff == 3 && attrs(m.body).iter().any(|a| a.0 == 3 && text(a.2) == name)
        });
        attrs(found.unwrap().body)
    };
    let forward = chain("forward");
    let hook = attrs(forward.iter().find(|a| a.0 == 4).unwrap().2);
    assert_eq!(
        (hook[0].2, hook[1].2),
        (&2u32.to_be_bytes()[..], &0i32.to_be_bytes()[..])
    );
    assert_eq!(
        forward.iter().find(|a| a.0 == 5).unwrap().2,
        0u32.to_be_bytes()
    );
    assert_eq!(text(forward.iter().find(|a| a.0 == 7).unwrap().2), "filter");
    let guard = chain("guard");
    let hook = attrs(guard.iter().find(|a| a.0 == 4).unwrap().2);
    assert_eq!(
        (hook[0].2, hook[1].2),
        (&0u32.to_be_bytes()[..], &(-300i32).to_be_bytes()[..])
    );
    assert_eq!(
        text(chain("masq_out").iter().find(|a| a.0 == 7).unwrap().2),
        "nat"
    );
    // The set of bridges: interface names, sixteen bytes each, five of them.
    let set = all.iter().find(|m| {
        m.kind & 0xff == 9
            && attrs(m.body)
                .iter()
                .any(|a| a.0 == 2 && text(a.2) == "bridges")
    });
    let set = attrs(set.unwrap().body);
    assert_eq!(
        set.iter().find(|a| a.0 == 5).unwrap().2,
        16u32.to_be_bytes()
    );
    assert!(set.iter().any(|a| a.0 == 10), "a new set needs an id");
    let elements = all.iter().find(|m| {
        m.kind & 0xff == 12
            && attrs(m.body)
                .iter()
                .any(|a| a.0 == 2 && text(a.2) == "bridges")
    });
    let list = attrs(elements.unwrap().body);
    let keys: Vec<Vec<u8>> = attrs(list.iter().find(|a| a.0 == 3).unwrap().2)
        .iter()
        .map(|e| attrs(attrs(e.2)[0].2)[0].2.to_vec())
        .collect();
    assert_eq!(keys.len(), 5);
    assert_eq!(&keys[0][..5], b"br-a\0");
    assert!(keys.iter().all(|k| k.len() == 16));
}

#[test]
fn a_published_port_is_a_dnat_rule_with_its_address_and_port_in_registers() {
    let rules = ruleset(&big(), &uplink());
    let bytes = batch(&rules, 1);
    let all = split(&bytes);
    let in_chain = |m: &&Message<'_>, name: &str| {
        m.kind & 0xff == 6 && attrs(m.body).iter().any(|a| a.0 == 2 && text(a.2) == name)
    };
    let dnat: Vec<&Message<'_>> = all.iter().filter(|m| in_chain(m, "dnat_out")).collect();
    // 0.0.0.0:8080/tcp -> 172.18.0.2:80 is the first: nfproto, l4proto, daddr in host4, dport, then the rewrite.
    let first = expressions(dnat[0]);
    let names: Vec<&str> = first.iter().map(|(name, _)| *name).collect();
    assert_eq!(
        names,
        [
            "meta",
            "cmp",
            "meta",
            "cmp",
            "payload",
            "lookup",
            "payload",
            "cmp",
            "immediate",
            "immediate",
            "nat"
        ]
    );
    let value = |index: usize, attribute: u16| {
        attrs(first[index].1.iter().find(|a| a.0 == attribute).unwrap().2)[0]
            .2
            .to_vec()
    };
    assert_eq!(value(1, 3), [2], "nfproto ipv4");
    assert_eq!(value(3, 3), [6], "tcp");
    assert_eq!(text(first[5].1[0].2), "host4");
    assert_eq!(value(7, 3), 8080u16.to_be_bytes());
    assert_eq!(value(8, 2), [172, 18, 0, 2]);
    assert_eq!(value(9, 2), 80u16.to_be_bytes());
    let nat = &first[10].1;
    let number = |attribute: u16| {
        u32::from_be_bytes(
            nat.iter()
                .find(|a| a.0 == attribute)
                .unwrap()
                .2
                .try_into()
                .unwrap(),
        )
    };
    assert_eq!(
        (number(1), number(2), number(3), number(5)),
        (1, 2, 1, 2),
        "dnat, ipv4, address in register 1, port in 2"
    );
    // Nine ports are in the policy; five can be rules (LEFT says which four cannot).
    assert_eq!(dnat.len(), 5);
}

#[test]
fn a_prefix_is_a_mask_and_a_state_is_a_bit_test() {
    let rules = ruleset(&big(), &uplink());
    let bytes = batch(&rules, 1);
    let all = split(&bytes);
    let in_chain = |m: &&Message<'_>, name: &str| {
        m.kind & 0xff == 6 && attrs(m.body).iter().any(|a| a.0 == 2 && text(a.2) == name)
    };
    // A prefix is a load, a mask and a comparison; established is a state load, a mask and "not zero".
    let guard: Vec<&Message<'_>> = all.iter().filter(|m| in_chain(m, "guard")).collect();
    let wrong_source = expressions(guard[1]);
    let names: Vec<&str> = wrong_source.iter().map(|(name, _)| *name).collect();
    assert_eq!(
        names,
        [
            "meta",
            "cmp",
            "meta",
            "cmp",
            "payload",
            "bitwise",
            "cmp",
            "immediate"
        ]
    );
    let mask = attrs(wrong_source[5].1.iter().find(|a| a.0 == 4).unwrap().2)[0]
        .2
        .to_vec();
    assert_eq!(mask, [255, 255, 0, 0]);
    let forward: Vec<&Message<'_>> = all.iter().filter(|m| in_chain(m, "forward")).collect();
    let established = expressions(forward[0]);
    let mask = attrs(established[1].1.iter().find(|a| a.0 == 4).unwrap().2)[0]
        .2
        .to_vec();
    assert_eq!(mask, 6u32.to_ne_bytes());
}

#[test]
fn removing_is_one_delete_of_the_table() {
    let all_bytes = remove_batch(7);
    let all = split(&all_bytes);
    assert_eq!(
        all.iter().map(|m| m.kind).collect::<Vec<_>>(),
        [0x10, (10 << 8) | 2, 0x11]
    );
    assert_eq!(
        messages(&all_bytes)[1],
        (8, "delete table", "doze".to_owned())
    );
}
