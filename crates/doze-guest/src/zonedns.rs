//! A `.doze` name that the Mac resolves to its own loopback, as a container in the VM must see it.
//!
//! When doze's names are on but the Mac is not set up for addresses of their own (doze's `Addressing::Shared`),
//! every `.doze` name resolves to 127.0.0.1: the Mac's own loopback, where doze's front door listens. Inside a
//! container 127.0.0.1 is the container itself, so a container given `db.shop.doze:5432` reached nothing. The agent
//! answers such a name with the router instead (what `host.docker.internal` names), and the container's connection
//! to the router is carried to the Mac's loopback (decision 0022). Decision 0025.
//!
//! Only names in the zone, and only IPv4 loopback answers to them: any other name the Mac answers with loopback
//! (`localtest.me`, a developer's own `/etc/resolver` domain) means "this machine" to the container as it does
//! under Docker, and an IPv6 loopback answer has no IPv4 router to stand for it.

use std::net::Ipv4Addr;

/// The zone's name: every name doze gives is under it.
pub const ZONE: &str = "doze";

/// Whether `name` (dotted, a final dot or not, any case) is in the zone.
#[must_use]
pub fn in_zone(name: &str) -> bool {
    let name = name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase();
    name == ZONE || name.ends_with(&format!(".{ZONE}"))
}

/// The most labels or pointers followed in one name: more is a loop or no name.
const MOST_STEPS: usize = 128;

/// Reads the name at `at` of `message`: the name, dotted, and where the bytes after it begin. Compression pointers
/// are followed (each must point back), at most [`MOST_STEPS`] steps.
fn name(message: &[u8], at: usize) -> Option<(String, usize)> {
    let (mut out, mut pos, mut after) = (String::new(), at, None);
    for _ in 0..MOST_STEPS {
        let length = *message.get(pos)?;
        match length {
            0 => return Some((out, after.unwrap_or(pos + 1))),
            0xc0..=0xff => {
                let low = *message.get(pos + 1)?;
                let to = usize::from(length & 0x3f) << 8 | usize::from(low);
                if to >= pos {
                    return None;
                }
                after.get_or_insert(pos + 2);
                pos = to;
            }
            1..=63 => {
                let label = message.get(pos + 1..pos + 1 + usize::from(length))?;
                if !out.is_empty() {
                    out.push('.');
                }
                out.extend(label.iter().map(|b| char::from(*b)));
                pos += 1 + usize::from(length);
            }
            _ => return None,
        }
    }
    None
}

fn be16(message: &[u8], at: usize) -> Option<u16> {
    let bytes = message.get(at..at + 2)?;
    Some(u16::from_be_bytes([*bytes.first()?, *bytes.get(1)?]))
}

// fuzz:parser fuzz_zonedns
/// In a DNS answer to a question in the zone, every IPv4 loopback address (127.0.0.0/8) of an A record in the
/// answer section becomes `router`. Returns how many were changed; a message that does not parse, or whose
/// question is not in the zone, is left as it is (0).
pub fn loopback_to_router(message: &mut [u8], router: Ipv4Addr) -> usize {
    let (Some(questions), Some(answers)) = (be16(message, 4), be16(message, 6)) else {
        return 0;
    };
    let mut pos = 12;
    let mut zone = false;
    for _ in 0..questions {
        let Some((asked, after)) = name(message, pos) else {
            return 0;
        };
        zone |= in_zone(&asked);
        pos = after + 4;
    }
    if !zone {
        return 0;
    }
    let mut changed = 0;
    for _ in 0..answers {
        let Some((_, after)) = name(message, pos) else {
            return changed;
        };
        let (Some(kind), Some(class), Some(length)) = (
            be16(message, after),
            be16(message, after + 2),
            be16(message, after + 8),
        ) else {
            return changed;
        };
        let data = after + 10;
        let end = data + usize::from(length);
        if kind == 1 && class == 1 && length == 4 {
            match message.get_mut(data..end) {
                Some(address) if address.first() == Some(&127) => {
                    address.copy_from_slice(&router.octets());
                    changed += 1;
                }
                Some(_) => {}
                None => return changed,
            }
        }
        pos = end;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROUTER: Ipv4Addr = Ipv4Addr::new(192, 168, 64, 1);

    fn wire(name: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for label in name.split('.') {
            out.push(label.len() as u8);
            out.extend(label.bytes());
        }
        out.push(0);
        out
    }

    /// An answer as the Mac gives it: the question `name A`, then each `(owner, type, rdata)` record, an owner of
    /// `None` being a pointer to the question's name.
    fn answer(name: &str, records: &[(Option<&str>, u16, &[u8])]) -> Vec<u8> {
        let mut out = vec![0, 1, 0x81, 0x80, 0, 1, 0, records.len() as u8, 0, 0, 0, 0];
        out.extend(wire(name));
        out.extend([0, 1, 0, 1]);
        for (owner, kind, data) in records {
            match owner {
                Some(owner) => out.extend(wire(owner)),
                None => out.extend([0xc0, 12]),
            }
            out.extend(kind.to_be_bytes());
            out.extend([0, 1, 0, 0, 0, 30]);
            out.extend((data.len() as u16).to_be_bytes());
            out.extend(*data);
        }
        out
    }

    #[test]
    fn a_doze_name_on_the_macs_loopback_is_answered_with_the_router() {
        let mut message = answer("db.shop.doze", &[(None, 1, &[127, 0, 0, 1])]);
        let before = message.clone();
        assert_eq!(loopback_to_router(&mut message, ROUTER), 1);
        let at = message.len() - 4;
        assert_eq!(message[at..], [192, 168, 64, 1]);
        assert_eq!(
            message[..at],
            before[..at],
            "nothing else changes, the TTL included"
        );
    }

    #[test]
    fn the_zone_is_matched_in_any_case_and_through_a_cname() {
        let mut message = answer(
            "API.Shop.DOZE",
            &[
                (None, 5, &wire("web.shop.doze")),
                (Some("web.shop.doze"), 1, &[127, 0, 0, 1]),
                (Some("web.shop.doze"), 1, &[127, 1, 2, 3]),
            ],
        );
        assert_eq!(loopback_to_router(&mut message, ROUTER), 2);
    }

    #[test]
    fn what_is_not_loopback_or_not_in_the_zone_or_not_an_a_record_is_left_alone() {
        for mut message in [
            answer("db.shop.doze", &[(None, 1, &[198, 19, 81, 192])]),
            answer("localtest.me", &[(None, 1, &[127, 0, 0, 1])]),
            answer("db.shop.dozer", &[(None, 1, &[127, 0, 0, 1])]),
            answer(
                "db.shop.doze",
                &[(None, 28, &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1])],
            ),
        ] {
            let before = message.clone();
            assert_eq!(loopback_to_router(&mut message, ROUTER), 0);
            assert_eq!(message, before);
        }
    }

    #[test]
    fn a_short_or_looping_message_changes_nothing_and_does_not_panic() {
        let whole = answer("db.shop.doze", &[(None, 1, &[127, 0, 0, 1])]);
        for cut in 0..whole.len() {
            let mut message = whole[..cut].to_vec();
            assert_eq!(loopback_to_router(&mut message, ROUTER), 0, "cut at {cut}");
        }
        let mut looping = vec![0, 1, 0x81, 0x80, 0, 1, 0, 0, 0, 0, 0, 0, 0xc0, 12];
        assert_eq!(loopback_to_router(&mut looping, ROUTER), 0);
    }

    #[test]
    fn names_in_the_zone() {
        assert!(in_zone("doze"));
        assert!(in_zone("db.shop.doze."));
        assert!(in_zone("WEB.containers.Doze"));
        assert!(!in_zone("doze.example.com"));
        assert!(!in_zone("notdoze"));
    }
}
