//! The registries a person treats specially: mirrors of Docker Hub (Docker's `registry-mirrors`) and the
//! registries reached without a certificate that checks out (Docker's `insecure-registries`). Here they are
//! checked as they are set; `engine/images/mirrors.rs` and `transport/route.rs` are where they are used.

/// The most mirrors kept.
pub const MOST_MIRRORS: usize = 16;
/// The most insecure registries kept.
pub const MOST_INSECURE: usize = 256;

/// The host a reference names for Docker Hub, and where its API lives: the only registry mirrors stand in for.
pub const HUB_ORIGIN: &str = "https://registry-1.docker.io";
/// The host of [`HUB_ORIGIN`].
pub const HUB_HOST: &str = "registry-1.docker.io";

fn host_ok(host: &str) -> bool {
    let (name, port) = split_port(host);
    let name_ok = if let Some(inner) = name.strip_prefix('[').and_then(|n| n.strip_suffix(']')) {
        inner.parse::<std::net::Ipv6Addr>().is_ok()
    } else {
        !name.is_empty()
            && name.len() <= 253
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    };
    name_ok && port.is_none_or(|p| p.parse::<u16>().is_ok_and(|p| p > 0))
}

/// What a person gave, to say back in a refusal: quoted, unless it has a login in it (`user:password@host`), which
/// is never repeated: a refusal is shown, and logged.
fn quoted(text: &str) -> String {
    if text.contains('@') {
        "that address (it has a login in it)".to_owned()
    } else {
        format!("{text:?}")
    }
}

/// `host` and its port, when it names one (`[::1]:5000`, `reg.test:5000`, `reg.test`).
#[must_use]
pub fn split_port(host: &str) -> (&str, Option<&str>) {
    match host.rsplit_once(':') {
        Some((name, port)) if !port.contains(']') => (name, Some(port)),
        _ => (host, None),
    }
}

/// A mirror as kept: `scheme://host[:port]`, lower case, nothing after the host.
///
/// # Errors
/// A sentence: what a mirror is.
pub fn mirror(text: &str) -> Result<String, String> {
    let bad = || {
        format!(
            "{} is not a mirror: a mirror is an http or https address with a host and nothing after it (no \
             login: a mirror is asked without one), like https://mirror.example.com",
            quoted(text)
        )
    };
    let trimmed = text.trim().trim_end_matches('/');
    let (scheme, host) = trimmed.split_once("://").ok_or_else(bad)?;
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") || !host_ok(host) {
        return Err(bad());
    }
    Ok(format!("{scheme}://{}", host.to_ascii_lowercase()))
}

/// The mirrors as kept, in the order given, each once.
///
/// # Errors
/// A sentence naming the one that is not a mirror, or that there are too many.
pub fn mirrors(given: &[String]) -> Result<Vec<String>, String> {
    let mut all: Vec<String> = Vec::new();
    for text in given {
        let one = mirror(text)?;
        if !all.contains(&one) {
            all.push(one);
        }
    }
    if all.len() > MOST_MIRRORS {
        return Err(format!(
            "{} mirrors are too many: at most {MOST_MIRRORS}",
            all.len()
        ));
    }
    Ok(all)
}

/// The insecure registries as kept: `host[:port]`, lower case, each once.
///
/// # Errors
/// A sentence naming the one that is not a registry's host, or that there are too many.
pub fn insecure(given: &[String]) -> Result<Vec<String>, String> {
    let mut all: Vec<String> = Vec::new();
    for text in given {
        let one = text.trim().to_ascii_lowercase();
        if !host_ok(&one) {
            return Err(format!(
                "{} is not a registry: name it as a reference does, a host with its port if it has one, \
                 like registry.internal:5000",
                quoted(text)
            ));
        }
        if !all.contains(&one) {
            all.push(one);
        }
    }
    if all.len() > MOST_INSECURE {
        return Err(format!(
            "{} registries are too many: at most {MOST_INSECURE}",
            all.len()
        ));
    }
    Ok(all)
}

/// Whether a URL's host (with its port, as the URL has it) is one of `insecure`. An entry without a port is the
/// registry at any port.
#[must_use]
pub fn is_insecure(insecure: &[String], host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    let (name, _) = split_port(&host);
    insecure.iter().any(|entry| *entry == host || entry == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mirror_is_an_http_address_with_a_host_and_nothing_after_it() {
        assert_eq!(
            mirror("https://Mirror.Example.com/").unwrap(),
            "https://mirror.example.com"
        );
        assert_eq!(
            mirror("http://10.0.0.5:5000").unwrap(),
            "http://10.0.0.5:5000"
        );
        assert_eq!(mirror("http://[::1]:5000").unwrap(), "http://[::1]:5000");
        for bad in [
            "mirror.example.com",
            "ftp://mirror.example.com",
            "https://",
            "https://mirror.example.com/v2",
            "https://user:pw@mirror.example.com",
            "https://mirror.example.com:0",
            "https://mirror.example.com:port",
            "https://mirror example.com",
            "https://mirror.example.com?x=1",
        ] {
            let why = mirror(bad).unwrap_err();
            assert!(why.contains("is not a mirror"), "{bad}: {why}");
        }
    }

    #[test]
    fn an_address_with_a_login_is_refused_without_being_said_back() {
        let why = mirror("https://ana:hunter2@mirror.example.com").unwrap_err();
        assert!(
            why.contains("is not a mirror") && why.contains("no login"),
            "{why}"
        );
        assert!(!why.contains("hunter2") && !why.contains("ana"), "{why}");
        let why = insecure(&["ana:hunter2@reg.test:5000".to_owned()]).unwrap_err();
        assert!(why.contains("is not a registry"), "{why}");
        assert!(!why.contains("hunter2"), "{why}");
    }

    #[test]
    fn mirrors_keep_their_order_once_each_and_sixteen_at_most() {
        let given = ["https://b.test", "https://a.test/", "https://B.test"].map(str::to_owned);
        assert_eq!(
            mirrors(&given).unwrap(),
            ["https://b.test", "https://a.test"]
        );
        let many: Vec<String> = (0..17).map(|n| format!("https://m{n}.test")).collect();
        assert!(mirrors(&many).unwrap_err().contains("at most 16"));
        assert_eq!(mirrors(&many[..16]).unwrap().len(), 16);
    }

    #[test]
    fn an_insecure_registry_is_a_host_with_or_without_a_port() {
        let given = ["Reg.Test:5000", "10.0.0.5", "[fd00::1]:5000"].map(str::to_owned);
        let kept = insecure(&given).unwrap();
        assert_eq!(kept, ["reg.test:5000", "10.0.0.5", "[fd00::1]:5000"]);
        assert!(is_insecure(&kept, "reg.test:5000"));
        assert!(
            !is_insecure(&kept, "reg.test"),
            "another port is another registry"
        );
        assert!(!is_insecure(&kept, "reg.test:443"));
        assert!(is_insecure(&kept, "10.0.0.5:8443") && is_insecure(&kept, "10.0.0.5"));
        assert!(is_insecure(&kept, "[fd00::1]:5000"));
        for bad in ["https://reg.test", "reg.test/team", "", "reg.test:99999"] {
            assert!(insecure(&[bad.to_owned()]).is_err(), "{bad}");
        }
        let many: Vec<String> = (0..257).map(|n| format!("r{n}.test")).collect();
        assert!(insecure(&many).unwrap_err().contains("at most 256"));
    }
}
