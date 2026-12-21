//! Which hosts are reached directly, past the proxy: the `NO_PROXY` list.
//!
//! An entry is one of: `*` (every host); a host (`registry.internal`), which is that host alone; a domain with a
//! leading dot (`.example.com`, or macOS's `*.example.com`), which is every host under it and the domain itself;
//! an address (`10.0.0.5`); a range (`10.0.0.0/8`, or macOS's `169.254/16`), which is every address in it. A port
//! on an entry (`host:5000`) is read and not compared: the host is direct at every port. `<local>` (how macOS's
//! "exclude simple hostnames" is kept) is every name without a dot. This machine's own names
//! (`localhost`, 127.0.0.0/8, `::1`) are always direct, listed or not, as with Go's and curl's clients.

use std::net::IpAddr;

/// A host as a URL has it, without its port or an IPv6 address's brackets, in lower case.
fn bare(host: &str) -> String {
    let host = host.trim().to_ascii_lowercase();
    let name = match host.rsplit_once(':') {
        // One colon and digits after it: a port. More colons without brackets: an IPv6 address.
        Some((name, port))
            if !port.is_empty()
                && port.bytes().all(|b| b.is_ascii_digit())
                && (name.ends_with(']') || !name.contains(':')) =>
        {
            name.to_owned()
        }
        _ => host,
    };
    name.trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned()
}

/// A range written whole (`10.0.0.0/8`, `fd00::/8`) or as macOS shortens it (`169.254/16`).
fn range(entry: &str) -> Option<(IpAddr, u8)> {
    let (address, prefix) = entry.split_once('/')?;
    let prefix: u8 = prefix.parse().ok()?;
    if let Ok(v6) = address.parse::<std::net::Ipv6Addr>() {
        return (prefix <= 128).then_some((IpAddr::V6(v6), prefix));
    }
    let octets: Vec<u8> = address
        .split('.')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    if octets.is_empty() || octets.len() > 4 || prefix > 32 {
        return None;
    }
    let mut four = [0u8; 4];
    for (to, from) in four.iter_mut().zip(&octets) {
        *to = *from;
    }
    Some((IpAddr::from(four), prefix))
}

fn within(address: IpAddr, (base, prefix): (IpAddr, u8)) -> bool {
    match (address, base) {
        (IpAddr::V4(a), IpAddr::V4(b)) => {
            let mask = u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0);
            u32::from(a) & mask == u32::from(b) & mask
        }
        (IpAddr::V6(a), IpAddr::V6(b)) => {
            let mask = u128::MAX.checked_shl(128 - u32::from(prefix)).unwrap_or(0);
            u128::from(a) & mask == u128::from(b) & mask
        }
        _ => false,
    }
}

fn own(name: &str, address: Option<IpAddr>) -> bool {
    name == "localhost" || address.is_some_and(|a| a.is_loopback())
}

/// Whether `host` (as a URL has it: a name or an address, with or without a port) is reached directly under
/// the list `entries`.
#[must_use]
pub fn is_direct(entries: &[String], host: &str) -> bool {
    let name = bare(host);
    let address = name.parse::<IpAddr>().ok();
    if own(&name, address) {
        return true;
    }
    entries.iter().any(|entry| {
        let entry = entry.trim().to_ascii_lowercase();
        if entry == "*" {
            return true;
        }
        if entry == super::system::SIMPLE {
            return address.is_none() && !name.contains('.');
        }
        if let Some(range) = range(&entry) {
            return address.is_some_and(|a| within(a, range));
        }
        if let Some(domain) = entry.strip_prefix("*.").or_else(|| entry.strip_prefix('.')) {
            return !domain.is_empty()
                && address.is_none()
                && (name == domain || name.ends_with(&format!(".{domain}")));
        }
        !entry.is_empty() && bare(&entry) == name
    })
}

/// The entries of a list written as one string (`NO_PROXY`): split at commas and blanks.
#[must_use]
pub fn entries(list: &str) -> Vec<String> {
    list.split([',', ' ', '\t', '\n'])
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn direct(list: &str, host: &str) -> bool {
        is_direct(&entries(list), host)
    }

    #[test]
    fn a_host_is_itself_alone_and_a_dotted_domain_is_all_under_it() {
        assert!(direct("registry.internal", "registry.internal"));
        assert!(direct("registry.internal", "Registry.Internal:5000"));
        assert!(!direct("registry.internal", "a.registry.internal"));
        assert!(!direct("registry.internal", "notregistry.internal"));
        assert!(direct(".example.com", "a.example.com"));
        assert!(direct(".example.com", "a.b.example.com:443"));
        assert!(direct(".example.com", "example.com"));
        assert!(!direct(".example.com", "badexample.com"));
        assert!(direct("*.corp", "git.corp"), "as macOS writes a domain");
        assert!(!direct(".", "anything.test") && !direct("", "anything.test"));
    }

    #[test]
    fn a_star_is_every_host_and_a_port_on_an_entry_is_not_compared() {
        assert!(direct("*", "registry-1.docker.io"));
        assert!(direct("a.test, *", "10.1.2.3"));
        assert!(direct("reg.test:5000", "reg.test:443"));
        assert!(!direct("a.test,b.test", "c.test"));
    }

    #[test]
    fn an_address_is_itself_and_a_range_is_every_address_in_it() {
        assert!(direct("10.0.0.5", "10.0.0.5:5000"));
        assert!(!direct("10.0.0.5", "10.0.0.6"));
        assert!(direct("10.0.0.0/8", "10.200.3.4"));
        assert!(!direct("10.0.0.0/8", "11.0.0.1"));
        assert!(
            direct("169.254/16", "169.254.10.1"),
            "as macOS writes a range"
        );
        assert!(!direct("169.254/16", "169.253.10.1"));
        assert!(direct("0.0.0.0/0", "8.8.8.8"));
        assert!(direct("fd00::/8", "[fd12::5]:5000"));
        assert!(!direct("fd00::/8", "[2001:db8::1]"));
        assert!(direct("fd12::5", "[fd12::5]:5000"));
        // A range says nothing of a name, and a domain nothing of an address.
        assert!(!direct("10.0.0.0/8", "ten.test") && !direct(".0.5", "10.0.0.5"));
        assert!(!direct("10.0.0.0/33", "10.0.0.1") && !direct("10.0.0.0/x", "10.0.0.1"));
    }

    #[test]
    fn this_machines_own_names_are_always_direct() {
        for host in [
            "localhost",
            "localhost:5000",
            "127.0.0.1:5000",
            "127.8.9.1",
            "[::1]:5000",
        ] {
            assert!(direct("", host), "{host}");
        }
        assert!(!direct("", "localhost.example.com"));
    }

    #[test]
    fn a_list_is_split_at_commas_and_blanks() {
        assert_eq!(
            entries(" a.test, .b.test,,10.0.0.0/8 c.test "),
            ["a.test", ".b.test", "10.0.0.0/8", "c.test"]
        );
        assert!(entries("").is_empty());
    }
}
