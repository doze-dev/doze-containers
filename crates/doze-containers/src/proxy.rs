//! The proxy the engine's downloads go through (image pulls and pushes, logins): which one is in force for a
//! request, under the setting a person keeps (`engine.configure`).
//!
//! - `system`: the daemon's environment if it names a proxy, else on macOS what System Settings says
//!   ([`system`]). Looked up again for each download (kept for a few seconds), so a change of network is followed.
//! - `manual`: the addresses of the setting.
//! - `off`: none.
//!
//! The setting's own `no_proxy` list is added to the system's in every mode. HTTPS (and, with this HTTP client,
//! plain HTTP too) goes through the proxy by `CONNECT`; a login in the address is sent as Basic
//! `Proxy-Authorization`. A password is on the wire, in the settings file, and in the environment of a process the
//! engine starts in a container that is given the proxy (`Engine::request_to_run`). It is not in a container's
//! record, which keeps only the variables' names, nor in `inspect`: [`Address::shown`] is what everything that
//! shows a proxy uses.

use doze_containers_proto::control::{Proxy, ProxyMode};

mod address;
pub mod direct;
pub mod system;

pub use address::{Address, HIDDEN, decoded, redact, scrub};

/// The most entries of a `no_proxy` list kept.
pub const MOST_DIRECT: usize = 256;

/// The proxies in force and the hosts that go past them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InForce {
    /// For plain http.
    pub http: Option<Address>,
    /// For https.
    pub https: Option<Address>,
    /// Hosts, domains and ranges reached directly (`direct`).
    pub direct: Vec<String>,
}

/// `scheme` and `host[:port]` of a URL.
fn parts(url: &str) -> (&str, &str) {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    (scheme, host)
}

impl InForce {
    /// The proxy a request to `url` goes through; `None`: directly.
    #[must_use]
    pub fn proxy_for(&self, url: &str) -> Option<&Address> {
        let (scheme, host) = parts(url);
        let proxy = if scheme.eq_ignore_ascii_case("https") {
            self.https.as_ref()
        } else {
            self.http.as_ref()
        }?;
        (!direct::is_direct(&self.direct, host)).then_some(proxy)
    }

    /// The six variables a container is given: `HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY` and their lower-case
    /// spellings, password and all (the container's programs must log in too): for the process that starts, not
    /// for anything that is stored or shown. With `host_alias`, a proxy on
    /// this machine's loopback is named as a container reaches this machine. Empty when no proxy is in force.
    #[must_use]
    pub fn env(&self, host_alias: Option<&str>) -> Vec<(String, String)> {
        let written = |address: &Address| match host_alias {
            Some(alias) if address.is_loopback() => address.at(alias).whole(),
            _ => address.whole(),
        };
        let mut all = Vec::new();
        let mut put = |name: &str, value: String| {
            all.push((name.to_owned(), value.clone()));
            all.push((name.to_ascii_lowercase(), value));
        };
        if self.http.is_none() && self.https.is_none() {
            return all;
        }
        if let Some(http) = &self.http {
            put("HTTP_PROXY", written(http));
        }
        if let Some(https) = &self.https {
            put("HTTPS_PROXY", written(https));
        }
        let mut direct = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
        for entry in &self.direct {
            let entry = match entry.as_str() {
                system::SIMPLE => continue,
                other => other.strip_prefix('*').unwrap_or(other),
            };
            if !entry.is_empty() && !direct.iter().any(|d| d == entry) {
                direct.push(entry.to_owned());
            }
        }
        put("NO_PROXY", direct.join(","));
        all
    }
}

/// The proxy in force under `setting`, with `system` asked only when the setting says to.
#[must_use]
pub fn in_force(setting: &Proxy, system: impl FnOnce() -> InForce) -> InForce {
    let mut found = match setting.mode {
        ProxyMode::Off => return InForce::default(),
        ProxyMode::System => system(),
        ProxyMode::Manual => {
            let address =
                |text: &Option<String>| text.as_deref().and_then(|t| Address::parse(t).ok());
            let http = address(&setting.http);
            InForce {
                https: address(&setting.https).or_else(|| http.clone()),
                http,
                direct: Vec::new(),
            }
        }
    };
    for entry in &setting.no_proxy {
        if !found.direct.contains(entry) {
            found.direct.push(entry.clone());
        }
    }
    found
}

/// A proxy setting a person gave, as kept. An address given back as a view showed it (its password as
/// [`HIDDEN`]) keeps the password `kept` has for the same proxy and login.
///
/// # Errors
/// A sentence: which part is wrong. It never repeats an address.
pub fn checked(given: &Proxy, kept: &Proxy) -> Result<Proxy, String> {
    let address = |which: &str, text: &Option<String>, before: &Option<String>| {
        let Some(text) = text.as_deref().filter(|t| !t.trim().is_empty()) else {
            return Ok(None);
        };
        let mut read = Address::parse(text)
            .map_err(|why| format!("the proxy for {which} is not one: {why}"))?;
        if read.password.as_deref() == Some(HIDDEN) {
            let before = before.as_deref().and_then(|b| Address::parse(b).ok());
            match before.filter(|b| b.same_but_password(&read)) {
                Some(before) => read.password = before.password,
                None => {
                    return Err(format!(
                        "the proxy for {which} has {HIDDEN} for its password: give the password itself"
                    ));
                }
            }
        }
        Ok(Some(read.whole()))
    };
    let http = address("http", &given.http, &kept.http)?;
    let https = address(
        "https",
        &given.https,
        &kept.https.clone().or_else(|| kept.http.clone()),
    )?;
    if given.mode == ProxyMode::Manual && http.is_none() && https.is_none() {
        return Err(
            "a manual proxy needs an address, like http://proxy.example.com:3128".to_owned(),
        );
    }
    let mut no_proxy: Vec<String> = Vec::new();
    for entry in &given.no_proxy {
        let entry = entry.trim();
        if entry.is_empty()
            || entry.contains(|c: char| c.is_whitespace() || c.is_control() || c == ',')
        {
            return Err(format!(
                "{entry:?} cannot be reached directly: name a host, a domain like .example.com, or a range \
                 like 10.0.0.0/8"
            ));
        }
        if !no_proxy.iter().any(|e| e == entry) {
            no_proxy.push(entry.to_owned());
        }
    }
    if no_proxy.len() > MOST_DIRECT {
        return Err(format!(
            "{} hosts to reach directly are too many: at most {MOST_DIRECT}",
            no_proxy.len()
        ));
    }
    Ok(Proxy {
        mode: given.mode,
        http,
        https,
        no_proxy,
        containers: given.containers,
    })
}

/// A proxy setting as a view shows it: each address without its password.
#[must_use]
pub fn shown(kept: &Proxy) -> Proxy {
    Proxy {
        http: kept.http.as_deref().map(redact),
        https: kept.https.as_deref().map(redact),
        ..kept.clone()
    }
}

/// What the engine's way out asks before each request: its route past or through a proxy, and whether the
/// registry is one whose certificate is not checked.
pub trait Outward: Send + Sync {
    /// The proxy a request to `url` goes through, whole (with its login); `None`: directly.
    fn proxy_for(&self, url: &str) -> Option<String>;
    /// Whether `host` (with its port, as a URL has it) is reached without a certificate that checks out, and
    /// over plain http when it does not speak TLS.
    fn insecure(&self, host: &str) -> bool;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn corp() -> InForce {
        InForce {
            http: Address::parse("http://proxy.corp.test:3128").ok(),
            https: Address::parse("http://ana:pw@secure.corp.test:3129").ok(),
            direct: vec![".corp.test".into(), "10.0.0.0/8".into()],
        }
    }

    fn manual(http: Option<&str>, https: Option<&str>) -> Proxy {
        Proxy {
            mode: ProxyMode::Manual,
            http: http.map(str::to_owned),
            https: https.map(str::to_owned),
            ..Proxy::default()
        }
    }

    #[test]
    fn a_request_takes_the_proxy_of_its_scheme_unless_its_host_is_direct() {
        let p = corp();
        let through = |url| p.proxy_for(url).map(Address::shown);
        assert_eq!(
            through("https://registry-1.docker.io/v2/"),
            Some("http://ana:***@secure.corp.test:3129".into())
        );
        assert_eq!(
            through("http://mirror.test/v2/"),
            Some("http://proxy.corp.test:3128".into())
        );
        assert_eq!(through("https://git.corp.test/v2/"), None);
        assert_eq!(through("https://10.1.2.3:5000/v2/"), None);
        assert_eq!(through("http://localhost:5000/v2/"), None);
        assert_eq!(
            InForce::default().proxy_for("https://registry-1.docker.io/v2/"),
            None
        );
    }

    #[test]
    fn the_modes_are_the_system_the_setting_or_nothing() {
        let system: fn() -> InForce = corp;
        let mut setting = Proxy {
            no_proxy: vec!["reg.internal".into(), "10.0.0.0/8".into()],
            ..Proxy::default()
        };
        let found = in_force(&setting, system);
        assert_eq!(found.https, corp().https);
        assert_eq!(
            found.direct,
            [".corp.test", "10.0.0.0/8", "reg.internal"],
            "added once"
        );
        setting.mode = ProxyMode::Off;
        assert_eq!(in_force(&setting, system), InForce::default());
        let both = in_force(
            &manual(Some("http://a.test:1"), Some("http://b.test:2")),
            system,
        );
        assert_eq!(both.http.unwrap().whole(), "http://a.test:1");
        assert_eq!(both.https.unwrap().whole(), "http://b.test:2");
        let one = in_force(&manual(Some("http://a.test:1"), None), system);
        assert_eq!(
            one.https.unwrap().whole(),
            "http://a.test:1",
            "https goes through http's"
        );
        let secure = in_force(&manual(None, Some("http://b.test:2")), system);
        assert_eq!(secure.http, None);
        assert!(
            secure.direct.is_empty(),
            "the system's list is not a manual proxy's"
        );
    }

    #[test]
    fn a_container_gets_six_variables_and_this_machine_by_the_name_it_has_there() {
        let env = corp().env(Some("host.docker.internal"));
        let get = |name: &str| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
        assert_eq!(env.len(), 6);
        assert_eq!(get("HTTP_PROXY"), Some("http://proxy.corp.test:3128"));
        assert_eq!(get("http_proxy"), get("HTTP_PROXY"));
        assert_eq!(
            get("HTTPS_PROXY"),
            Some("http://ana:pw@secure.corp.test:3129")
        );
        assert_eq!(get("https_proxy"), get("HTTPS_PROXY"));
        assert_eq!(
            get("NO_PROXY"),
            Some("localhost,127.0.0.1,.corp.test,10.0.0.0/8")
        );
        assert_eq!(get("no_proxy"), get("NO_PROXY"));
        let local = InForce {
            http: Address::parse("http://127.0.0.1:3128").ok(),
            https: None,
            direct: vec!["*.local".into(), system::SIMPLE.into()],
        };
        let env = local.env(Some("host.docker.internal"));
        assert_eq!(env.len(), 4, "no https proxy, no HTTPS_PROXY");
        assert_eq!(
            env[0],
            (
                "HTTP_PROXY".into(),
                "http://host.docker.internal:3128".into()
            )
        );
        assert_eq!(env[2].1, "localhost,127.0.0.1,.local");
        assert_eq!(local.env(None)[0].1, "http://127.0.0.1:3128");
        assert!(InForce::default().env(None).is_empty());
    }

    #[test]
    fn a_setting_is_checked_and_never_repeats_an_address() {
        let kept = Proxy::default();
        let ok = checked(&manual(Some("ana:hunter2@Proxy.test:3128"), None), &kept).unwrap();
        assert_eq!(
            ok.http.as_deref(),
            Some("http://ana:hunter2@proxy.test:3128")
        );
        for (bad, why) in [
            (manual(None, None), "needs an address"),
            (manual(Some("  "), None), "needs an address"),
            (
                manual(Some("socks5://ana:hunter2@proxy:1"), None),
                "the proxy for http is not one",
            ),
            (
                manual(Some("http://p:1"), Some("http://ana:hunter2@p:x")),
                "the proxy for https is not one",
            ),
        ] {
            let said = checked(&bad, &kept).unwrap_err();
            assert!(said.contains(why), "{said}");
            assert!(!said.contains("hunter2"), "{said}");
        }
        let mut list = manual(Some("http://p:1"), None);
        list.no_proxy = vec![" .corp ".into(), ".corp".into(), "10.0.0.0/8".into()];
        assert_eq!(
            checked(&list, &kept).unwrap().no_proxy,
            [".corp", "10.0.0.0/8"]
        );
        list.no_proxy = vec!["a.test,b.test".into()];
        assert!(
            checked(&list, &kept)
                .unwrap_err()
                .contains("cannot be reached directly")
        );
        list.no_proxy = (0..257).map(|n| format!("h{n}.test")).collect();
        assert!(checked(&list, &kept).unwrap_err().contains("at most 256"));
        // Off and system keep an address that was given, for the day the mode is manual again.
        let off = Proxy {
            mode: ProxyMode::Off,
            ..manual(Some("http://p:1"), None)
        };
        assert_eq!(
            checked(&off, &kept).unwrap().http.as_deref(),
            Some("http://p:1")
        );
        assert_eq!(checked(&Proxy::default(), &kept).unwrap(), Proxy::default());
    }

    #[test]
    fn a_view_hides_the_password_and_giving_the_view_back_keeps_it() {
        let kept = checked(
            &manual(Some("http://ana:hunter2@proxy.test:3128"), None),
            &Proxy::default(),
        )
        .unwrap();
        let view = shown(&kept);
        assert_eq!(view.http.as_deref(), Some("http://ana:***@proxy.test:3128"));
        assert!(!format!("{view:?}").contains("hunter2"));
        let mut back = view.clone();
        back.containers = true;
        let again = checked(&back, &kept).unwrap();
        assert_eq!(again.http, kept.http, "the password is the kept one");
        assert!(again.containers);
        // Another proxy or login with *** is not a password anyone gave.
        let other = manual(Some("http://bob:***@proxy.test:3128"), None);
        assert!(
            checked(&other, &kept)
                .unwrap_err()
                .contains("give the password itself")
        );
    }
}
