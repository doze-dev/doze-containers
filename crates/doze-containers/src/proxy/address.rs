//! A proxy's address: `http://[user[:password]@]host[:port]`. Parsed to check it when it is set, and to show it
//! without its password ([`Address::shown`]) everywhere but on the wire.

/// What stands where a password was.
pub const HIDDEN: &str = "***";

/// A proxy's address, taken apart.
#[derive(Clone, PartialEq, Eq)]
pub struct Address {
    /// `http` or `https` (how the proxy itself is spoken to).
    pub scheme: String,
    /// The user name, as written (percent-encoded if it was).
    pub user: Option<String>,
    /// The password, as written.
    pub password: Option<String>,
    /// The host: a name, an IPv4 address, or an IPv6 address in brackets.
    pub host: String,
    /// The port, when one is written.
    pub port: Option<u16>,
}

impl std::fmt::Debug for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.shown())
    }
}

impl Address {
    /// Reads an address. A bare `host:port` is an http proxy, as curl and Docker read it.
    ///
    /// # Errors
    /// A sentence: what a proxy's address is. It never repeats what was given (it may hold a password).
    pub fn parse(text: &str) -> Result<Self, String> {
        let bad = || {
            "a proxy's address is http://host:port, with user:password@ before the host if it asks for a login"
                .to_owned()
        };
        let text = text.trim().trim_end_matches('/');
        let (scheme, rest) = match text.split_once("://") {
            Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest),
            None => ("http".to_owned(), text),
        };
        if !matches!(scheme.as_str(), "http" | "https") {
            // What stands before `://` is not said back: in an address written wrong it may be the login.
            let socks = if scheme.starts_with("socks") {
                " (a SOCKS proxy is not one the engine can use)"
            } else {
                ""
            };
            return Err(format!(
                "a proxy is spoken to over http or https{socks}: {}",
                bad()
            ));
        }
        let (login, host) = match rest.rsplit_once('@') {
            Some((login, host)) => (Some(login), host),
            None => (None, rest),
        };
        let (user, password) = match login.map(|l| l.split_once(':').unwrap_or((l, ""))) {
            Some((user, password)) => (
                Some(user.to_owned()),
                (!password.is_empty()).then(|| password.to_owned()),
            ),
            None => (None, None),
        };
        let (name, port) = match host.rsplit_once(':') {
            Some((name, port)) if !port.contains(']') => {
                (name, Some(port.parse::<u16>().map_err(|_| bad())?))
            }
            _ => (host, None),
        };
        let plain = |s: &str| {
            !s.is_empty() && !s.contains(|c: char| c.is_whitespace() || c.is_control() || c == '/')
        };
        let name_ok = match name.strip_prefix('[').and_then(|n| n.strip_suffix(']')) {
            Some(v6) => v6.parse::<std::net::Ipv6Addr>().is_ok(),
            None => plain(name) && !name.contains(['?', '#', '@', '[', ']']),
        };
        let login_ok = user.as_deref().is_none_or(plain) && password.as_deref().is_none_or(plain);
        if !name_ok || !login_ok || port == Some(0) {
            return Err(bad());
        }
        Ok(Self {
            scheme,
            user,
            password,
            host: name.to_ascii_lowercase(),
            port,
        })
    }

    fn written(&self, password: Option<&str>) -> String {
        let login = match (&self.user, password) {
            (Some(user), Some(password)) => format!("{user}:{password}@"),
            (Some(user), None) => format!("{user}@"),
            (None, _) => String::new(),
        };
        let port = self.port.map(|p| format!(":{p}")).unwrap_or_default();
        format!("{}://{login}{}{port}", self.scheme, self.host)
    }

    /// The address whole, password and all: for the connection, and for the settings file.
    #[must_use]
    pub fn whole(&self) -> String {
        self.written(self.password.as_deref())
    }

    /// The address as it may be shown: `http://user:***@host:port`.
    #[must_use]
    pub fn shown(&self) -> String {
        self.written(self.password.as_ref().map(|_| HIDDEN))
    }

    /// Whether the proxy is on this machine's loopback.
    #[must_use]
    pub fn is_loopback(&self) -> bool {
        self.host == "localhost"
            || self.host == "[::1]"
            || self
                .host
                .parse::<std::net::Ipv4Addr>()
                .is_ok_and(|a| a.is_loopback())
    }

    /// The same proxy at another host (what a container calls this machine).
    #[must_use]
    pub fn at(&self, host: &str) -> Self {
        Self {
            host: host.to_owned(),
            ..self.clone()
        }
    }

    /// Whether `other` is this proxy and this login, whatever the password.
    #[must_use]
    pub fn same_but_password(&self, other: &Self) -> bool {
        (&self.scheme, &self.user, &self.host, self.port)
            == (&other.scheme, &other.user, &other.host, other.port)
    }
}

/// An address as it may be shown. One that does not read as an address is not shown at all: it may hold a
/// password this cannot find.
#[must_use]
pub fn redact(text: &str) -> String {
    Address::parse(text).map_or_else(|_| HIDDEN.to_owned(), |a| a.shown())
}

/// A login's part as it is sent: `%40` as `@`. What is not an escape, or does not decode to text, is as written.
#[must_use]
pub fn decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(byte) = bytes.get(at) {
        let hex = bytes
            .get(at + 1..at + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (byte, hex) {
            (b'%', Some(value)) => {
                out.push(value);
                at += 3;
            }
            _ => {
                out.push(*byte);
                at += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// `text` without the password of any of `addresses`, should an error of the HTTP client's ever quote one: as it
/// is written in the address, and as it is sent (percent-decoded).
#[must_use]
pub fn scrub(text: &str, addresses: &[&str]) -> String {
    let mut out = text.to_owned();
    for address in addresses {
        if let Ok(Address {
            password: Some(password),
            ..
        }) = Address::parse(address)
        {
            out = out.replace(&password, HIDDEN);
            out = out.replace(&decoded(&password), HIDDEN);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_read_with_or_without_a_scheme_a_login_and_a_port() {
        let a = Address::parse("http://proxy.Example.com:3128/").unwrap();
        assert_eq!(
            (a.scheme.as_str(), a.host.as_str(), a.port),
            ("http", "proxy.example.com", Some(3128))
        );
        assert_eq!((a.user, a.password), (None, None));
        let b = Address::parse("ana:s3cr@t@10.0.0.9:8080").unwrap();
        assert_eq!(b.scheme, "http");
        assert_eq!(b.user.as_deref(), Some("ana"));
        assert_eq!(
            b.password.as_deref(),
            Some("s3cr@t"),
            "the last @ ends the login"
        );
        assert_eq!(b.host, "10.0.0.9");
        let c = Address::parse("https://[fd00::1]:8443").unwrap();
        assert_eq!((c.host.as_str(), c.port), ("[fd00::1]", Some(8443)));
        assert_eq!(Address::parse("http://proxy").unwrap().port, None);
        assert_eq!(Address::parse("http://ana@proxy").unwrap().password, None);
    }

    #[test]
    fn what_is_not_an_address_is_refused_without_being_repeated() {
        for bad in [
            "",
            "http://",
            "socks5://proxy:1080",
            "http://proxy:port",
            "http://proxy:0",
            "http://proxy/path",
            "http://pro xy:3128",
            "http://ana:hunter2@",
            "http://ana:hunter2@proxy:99999",
        ] {
            let why = Address::parse(bad).unwrap_err();
            assert!(why.contains("a proxy"), "{bad}: {why}");
            assert!(!why.contains("hunter2"), "{why}");
        }
    }

    #[test]
    fn a_password_is_shown_nowhere_but_whole() {
        let a = Address::parse("http://ana:hunter2@proxy.test:3128").unwrap();
        assert_eq!(a.shown(), "http://ana:***@proxy.test:3128");
        assert_eq!(format!("{a:?}"), "http://ana:***@proxy.test:3128");
        assert_eq!(a.whole(), "http://ana:hunter2@proxy.test:3128");
        assert_eq!(
            redact("http://ana:hunter2@proxy.test:3128"),
            "http://ana:***@proxy.test:3128"
        );
        assert_eq!(redact("http://ana@proxy.test"), "http://ana@proxy.test");
        assert_eq!(redact("http://proxy.test:3128"), "http://proxy.test:3128");
        assert_eq!(
            redact("ana:hunter2@bad host"),
            "***",
            "unreadable: nothing of it is shown"
        );
        assert_eq!(
            scrub(
                "proxy said no to ana:hunter2",
                &["http://ana:hunter2@proxy.test:3128"]
            ),
            "proxy said no to ana:***"
        );
        // As it is sent, too: the password written `p%40ss` goes out as `p@ss`.
        let written = ["http://ana:p%40ss%3Aword@proxy.test:3128"];
        assert_eq!(
            scrub("407 for ana:p@ss:word (p%40ss%3Aword)", &written),
            "407 for ana:*** (***)"
        );
        assert_eq!(decoded("100%"), "100%");
    }

    #[test]
    fn a_scheme_that_is_not_one_is_not_said_back() {
        // A login written where the scheme goes.
        let why = Address::parse("ana:hunter2://proxy.test:3128").unwrap_err();
        assert!(!why.contains("hunter2") && !why.contains("ana"), "{why}");
        let socks = Address::parse("socks5://proxy.test:1080").unwrap_err();
        assert!(socks.contains("SOCKS"), "{socks}");
    }

    #[test]
    fn a_shown_address_given_back_is_the_same_proxy() {
        let kept = Address::parse("http://ana:hunter2@proxy.test:3128").unwrap();
        let back = Address::parse(&kept.shown()).unwrap();
        assert_eq!(back.password.as_deref(), Some(HIDDEN));
        assert!(kept.same_but_password(&back));
        assert!(
            !kept.same_but_password(&Address::parse("http://bob:***@proxy.test:3128").unwrap())
        );
        assert!(
            Address::parse("http://127.0.0.1:3128")
                .unwrap()
                .is_loopback()
        );
        assert!(Address::parse("localhost:3128").unwrap().is_loopback());
        assert!(!kept.is_loopback());
        assert_eq!(
            Address::parse("http://localhost:3128")
                .unwrap()
                .at("host.docker.internal")
                .whole(),
            "http://host.docker.internal:3128"
        );
    }
}
