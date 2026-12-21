//! What the system says the proxy is: the daemon's own environment (`HTTPS_PROXY`, `HTTP_PROXY`, `NO_PROXY`, and
//! their lower-case spellings) when it names one, else on macOS the proxies of System Settings as
//! `scutil --proxy` prints them. A proxy auto-configuration file (PAC) is not read: only the web and secure web
//! proxies written there by hand.

use super::direct::entries;
use super::{Address, InForce};

fn var(names: [&str; 2], get: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    names
        .iter()
        .find_map(|name| get(name))
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

/// The proxy of an environment, read through `get`; `None` when it names none.
#[must_use]
pub fn from_env(get: &dyn Fn(&str) -> Option<String>) -> Option<InForce> {
    let address = |names| var(names, get).and_then(|v| Address::parse(&v).ok());
    let http = address(["HTTP_PROXY", "http_proxy"]);
    let https = address(["HTTPS_PROXY", "https_proxy"]);
    if http.is_none() && https.is_none() {
        return None;
    }
    Some(InForce {
        http,
        https,
        direct: var(["NO_PROXY", "no_proxy"], get)
            .map(|list| entries(&list))
            .unwrap_or_default(),
    })
}

/// The keys of `scutil --proxy`'s dictionary and the entries of its `ExceptionsList`.
fn dictionary(text: &str) -> (std::collections::BTreeMap<&str, &str>, Vec<String>) {
    let mut keys = std::collections::BTreeMap::new();
    let mut exceptions = Vec::new();
    let mut in_exceptions = false;
    for line in text.lines() {
        let line = line.trim();
        if in_exceptions {
            if line == "}" {
                in_exceptions = false;
            } else if let Some((_, value)) = line.split_once(" : ") {
                exceptions.push(value.trim().to_owned());
            }
            continue;
        }
        let Some((key, value)) = line.split_once(" : ") else {
            continue;
        };
        if key.trim() == "ExceptionsList" {
            in_exceptions = value.contains('{');
        } else {
            keys.insert(key.trim(), value.trim());
        }
    }
    (keys, exceptions)
}

/// The proxies `scutil --proxy` prints: the web proxy (`HTTPEnable`, `HTTPProxy`, `HTTPPort`), the secure web
/// proxy (`HTTPS...`), the hosts to bypass (`ExceptionsList`) and "exclude simple hostnames".
#[must_use]
pub fn parse_scutil(text: &str) -> Option<InForce> {
    let (keys, mut direct) = dictionary(text);
    let proxy = |kind: &str| {
        if keys.get(format!("{kind}Enable").as_str()) != Some(&"1") {
            return None;
        }
        let host = keys.get(format!("{kind}Proxy").as_str())?;
        let host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            (*host).to_owned()
        };
        let port = keys
            .get(format!("{kind}Port").as_str())
            .and_then(|p| p.parse::<u16>().ok())
            .filter(|p| *p > 0);
        let user = keys.get(format!("{kind}User").as_str());
        let login = user.map(|u| format!("{u}@")).unwrap_or_default();
        let port = port.map(|p| format!(":{p}")).unwrap_or_default();
        // The proxy itself is spoken to in plain HTTP, whichever kind it is for.
        Address::parse(&format!("http://{login}{host}{port}")).ok()
    };
    let (http, https) = (proxy("HTTP"), proxy("HTTPS"));
    if http.is_none() && https.is_none() {
        return None;
    }
    if keys.get("ExcludeSimpleHostnames") == Some(&"1") {
        direct.push(SIMPLE.to_owned());
    }
    Some(InForce {
        http,
        https,
        direct,
    })
}

/// The entry that stands for macOS's "exclude simple hostnames": a name without a dot is reached directly.
pub const SIMPLE: &str = "<local>";

/// The system's proxy now: the environment's, else (macOS) System Settings'. Nothing when neither names one or
/// the system does not answer.
#[must_use]
pub fn system() -> InForce {
    if let Some(found) = from_env(&|name| std::env::var(name).ok()) {
        return found;
    }
    if !cfg!(target_os = "macos") {
        return InForce::default();
    }
    std::process::Command::new("/usr/sbin/scutil")
        .arg("--proxy")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()
        .and_then(|o| parse_scutil(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default()
}

/// No system proxy: what an engine that was told of none uses (a test's).
#[must_use]
pub fn none() -> InForce {
    InForce::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SET: &str = "<dictionary> {\n  ExceptionsList : <array> {\n    0 : *.local\n    1 : 169.254/16\n    2 : registry.internal\n  }\n  ExcludeSimpleHostnames : 1\n  FTPPassive : 1\n  HTTPEnable : 1\n  HTTPPort : 3128\n  HTTPProxy : proxy.corp.test\n  HTTPSEnable : 1\n  HTTPSPort : 3129\n  HTTPSProxy : secure.corp.test\n  ProxyAutoConfigEnable : 0\n}\n";

    #[test]
    fn scutil_gives_the_two_proxies_and_what_goes_past_them() {
        let found = parse_scutil(SET).unwrap();
        assert_eq!(
            found.http.as_ref().unwrap().whole(),
            "http://proxy.corp.test:3128"
        );
        assert_eq!(
            found.https.as_ref().unwrap().whole(),
            "http://secure.corp.test:3129"
        );
        assert_eq!(
            found.direct,
            ["*.local", "169.254/16", "registry.internal", SIMPLE]
        );
        assert!(
            found
                .proxy_for("https://registry-1.docker.io/v2/")
                .is_some()
        );
        assert!(found.proxy_for("https://nas.local/v2/").is_none());
        assert!(found.proxy_for("http://169.254.1.1/").is_none());
        assert!(
            found.proxy_for("https://buildbox:5000/v2/").is_none(),
            "a simple hostname"
        );
    }

    #[test]
    fn scutil_with_nothing_on_gives_no_proxy() {
        let off = "<dictionary> {\n  ExceptionsList : <array> {\n    0 : *.local\n  }\n  HTTPEnable : 0\n  HTTPProxy : proxy.corp.test\n  HTTPSEnable : 0\n  ProxyAutoConfigEnable : 1\n  ProxyAutoConfigURLString : http://wpad/wpad.dat\n}\n";
        assert_eq!(parse_scutil(off), None);
        assert_eq!(parse_scutil("<dictionary> {\n}\n"), None);
        assert_eq!(parse_scutil(""), None);
        // On, and no host written: no proxy.
        assert_eq!(parse_scutil("<dictionary> {\n  HTTPEnable : 1\n}\n"), None);
    }

    #[test]
    fn scutil_with_the_secure_proxy_alone_and_an_ipv6_host() {
        let one = "<dictionary> {\n  HTTPSEnable : 1\n  HTTPSPort : 8080\n  HTTPSProxy : fd00::9\n  HTTPSUser : ana\n}\n";
        let found = parse_scutil(one).unwrap();
        assert_eq!(found.http, None);
        assert_eq!(found.https.unwrap().whole(), "http://ana@[fd00::9]:8080");
    }

    #[test]
    fn the_environment_names_a_proxy_in_either_case() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        let upper = from_env(&env(&[
            ("HTTPS_PROXY", "http://ana:pw@proxy.test:3128"),
            ("NO_PROXY", "localhost,.corp, 10.0.0.0/8"),
        ]))
        .unwrap();
        assert_eq!(upper.http, None);
        assert_eq!(
            upper.https.unwrap().whole(),
            "http://ana:pw@proxy.test:3128"
        );
        assert_eq!(upper.direct, ["localhost", ".corp", "10.0.0.0/8"]);
        let lower = from_env(&env(&[
            ("http_proxy", "proxy.test:8080"),
            ("no_proxy", "*"),
        ]))
        .unwrap();
        assert_eq!(lower.http.unwrap().whole(), "http://proxy.test:8080");
        assert_eq!(lower.direct, ["*"]);
        assert_eq!(from_env(&env(&[("NO_PROXY", "*")])), None, "no proxy named");
        assert_eq!(from_env(&env(&[("HTTP_PROXY", "  ")])), None);
    }
}
