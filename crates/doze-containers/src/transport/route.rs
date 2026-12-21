//! How one request leaves: through which proxy, and whether its registry's certificate is checked. Asked of the
//! engine's settings ([`Outward`]) for each request; an agent (and its pool of connections) is kept per route
//! while sessions are open.
//!
//! A registry a person listed as insecure (Docker's `insecure-registries`) is tried over HTTPS without checking
//! its certificate, and when it does not speak TLS at all, over plain HTTP at the same host and port.

use doze_dial::ureq;
use doze_oci::Error;

use crate::proxy::{Address, Outward};

/// See the module's note.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Route {
    /// The proxy, whole. Its `Debug` is never printed: a route is only compared.
    pub(super) proxy: Option<String>,
    /// The certificate is not checked.
    pub(super) unchecked: bool,
}

/// `host[:port]` of a URL.
pub(super) fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split(['/', '?', '#']).next().unwrap_or_default()
}

/// An `https://` URL as the same place over plain HTTP; `None` for any other URL.
pub(super) fn as_plain(url: &str) -> Option<String> {
    url.strip_prefix("https://")
        .map(|rest| format!("http://{rest}"))
}

/// Whether `url` is to a registry that is reached without a certificate that checks out.
pub(super) fn insecure(outward: Option<&dyn Outward>, url: &str) -> bool {
    url.starts_with("https://") && outward.is_some_and(|o| o.insecure(host_of(url)))
}

/// The route of a request to `url`.
pub(super) fn of(outward: Option<&dyn Outward>, url: &str, unchecked: bool) -> Route {
    Route {
        proxy: outward.and_then(|o| o.proxy_for(url)),
        unchecked,
    }
}

fn decoded(text: &str) -> String {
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

/// A proxy's address as ureq's proxy: HTTP `CONNECT` to it (over TLS for an `https://` proxy), with its login as
/// Basic `Proxy-Authorization`. A login written percent-encoded (`p%40ss`) is sent decoded.
///
/// # Errors
/// The address is not one; the error does not repeat it.
pub(super) fn proxy(whole: &str) -> Result<ureq::Proxy, Error> {
    let bad = |_| Error::Transport("the proxy's address is not one".to_owned());
    let address = Address::parse(whole).map_err(bad)?;
    let protocol = if address.scheme == "https" {
        ureq::ProxyProtocol::Https
    } else {
        ureq::ProxyProtocol::Http
    };
    let mut builder = ureq::Proxy::builder(protocol).host(&address.host);
    if let Some(port) = address.port {
        builder = builder.port(port);
    }
    if let Some(user) = &address.user {
        builder = builder.username(&decoded(user));
        if let Some(password) = &address.password {
            builder = builder.password(&decoded(password));
        }
    }
    builder
        .build()
        .map_err(|_| Error::Transport("the proxy's address is not one".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_gives_its_host_and_its_plain_twin() {
        assert_eq!(
            host_of("https://reg.test:5000/v2/a/manifests/1?x=1"),
            "reg.test:5000"
        );
        assert_eq!(host_of("http://[::1]:5000/v2/"), "[::1]:5000");
        assert_eq!(host_of("https://reg.test"), "reg.test");
        assert_eq!(
            as_plain("https://reg.test:5000/v2/").as_deref(),
            Some("http://reg.test:5000/v2/")
        );
        assert_eq!(as_plain("http://reg.test/v2/"), None);
    }

    #[test]
    fn a_proxys_login_is_sent_decoded() {
        let p = proxy("http://ana:p%40ss%3Aword@proxy.test:3128").unwrap();
        assert_eq!((p.host(), p.port()), ("proxy.test", 3128));
        assert_eq!(
            (p.username(), p.password()),
            (Some("ana"), Some("p@ss:word"))
        );
        let raw = proxy("http://ana:s3cr@t@proxy.test").unwrap();
        assert_eq!(raw.password(), Some("s3cr@t"));
        assert_eq!(raw.port(), 80);
        assert_eq!(decoded("100%"), "100%");
        let why = proxy("http://ana:hunter2@bad host")
            .unwrap_err()
            .to_string();
        assert!(!why.contains("hunter2"), "{why}");
    }
}
