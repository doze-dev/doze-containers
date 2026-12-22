//! How one request leaves: through which proxy, and whether its registry's certificate is checked. Asked of the
//! engine's settings ([`Outward`]) for each request; an agent (and its pool of connections) is kept per route
//! while sessions are open.
//!
//! A registry a person listed as insecure (Docker's `insecure-registries`) is tried over HTTPS without checking
//! its certificate, and when it does not speak TLS at all, over plain HTTP at the same host and port.

use doze_dial::ureq;
use doze_oci::Error;

use crate::proxy::{Address, Outward, decoded};

/// See the module's note.
#[derive(Clone, PartialEq, Eq, Default)]
pub(super) struct Route {
    /// The proxy, whole, password and all: `Debug` shows it without.
    pub(super) proxy: Option<String>,
    /// The certificate is not checked.
    pub(super) unchecked: bool,
}

impl std::fmt::Debug for Route {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let proxy = self.proxy.as_deref().map(crate::proxy::redact);
        f.debug_struct("Route")
            .field("proxy", &proxy)
            .field("unchecked", &self.unchecked)
            .finish()
    }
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

/// How a request that got no answer failed, for what an insecure registry's request does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Unanswered {
    /// The TLS connection was not made: every address refused, or what listens is not a TLS server (it
    /// answered the hello with what is no TLS record, or with a TLS this engine cannot speak). Nothing of the
    /// request was sent.
    NoTls,
    /// The connection was closed, reset or broken in TLS's own terms before an answer's head: by a server that
    /// does not speak TLS and met a hello, or by one that had the request. Which, the error does not say.
    Closed,
    /// Anything else: a timeout, a name that does not resolve, the proxy's refusal, an answer that broke off.
    Otherwise,
}

/// Whether `error` is a certificate that did not check out (an unknown issuer, most often): what a trust store
/// read before a CA was installed says of a server that CA signed.
pub(super) fn certificate(error: &ureq::Error) -> bool {
    let tls = match error {
        ureq::Error::Rustls(e) => Some(e),
        ureq::Error::Io(e) => e
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<rustls::Error>()),
        _ => None,
    };
    matches!(tls, Some(rustls::Error::InvalidCertificate(_)))
}

impl Unanswered {
    /// What `error` (of a request sent with the certificate unchecked) was.
    pub(super) fn of(error: &ureq::Error) -> Self {
        use std::io::ErrorKind as Kind;
        // The race that opens a connection (`doze-dial`) says how each address ended: refused by all of them is
        // "nothing listens there"; one that did not answer is a timeout.
        if let Some(raced) = doze_dial::Raced::of(error) {
            let tried = &raced.tried.0;
            let refused = tried
                .iter()
                .all(|(_, ended)| *ended == doze_dial::Ended::Refused);
            return if refused && !tried.is_empty() {
                Self::NoTls
            } else {
                Self::Otherwise
            };
        }
        match error {
            ureq::Error::Rustls(e) => Self::of_tls(e),
            ureq::Error::Tls(_) | ureq::Error::ConnectionFailed => Self::NoTls,
            ureq::Error::Io(e) => {
                // rustls's own errors come through the connection's reads and writes as I/O errors.
                let tls = e
                    .get_ref()
                    .and_then(|inner| inner.downcast_ref::<rustls::Error>());
                match (tls, e.kind()) {
                    (Some(tls), _) => Self::of_tls(tls),
                    (None, Kind::ConnectionRefused) => Self::NoTls,
                    (
                        None,
                        Kind::UnexpectedEof
                        | Kind::ConnectionReset
                        | Kind::ConnectionAborted
                        | Kind::BrokenPipe,
                    ) => Self::Closed,
                    _ => Self::Otherwise,
                }
            }
            _ => Self::Otherwise,
        }
    }

    /// A TLS error: what a peer that is no TLS server (or none this engine can speak with) brings about is
    /// "no TLS"; any other could come after the request left.
    fn of_tls(error: &rustls::Error) -> Self {
        match error {
            rustls::Error::InvalidMessage(_) | rustls::Error::PeerIncompatible(_) => Self::NoTls,
            _ => Self::Closed,
        }
    }
}

/// Whether `response` is what a registry answers: a success, or the 401 that asks for a login (with the
/// header that says how, or the one that names the API). An error page of something else at that port is not.
pub(super) fn is_a_registrys(response: &doze_oci::HttpResponse) -> bool {
    let has = |name: &str| {
        response
            .headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case(name))
    };
    (200..300).contains(&response.status)
        || (response.status == 401
            && (has("WWW-Authenticate") || has("Docker-Distribution-Api-Version")))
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

    /// A certificate that does not check out is what makes the transport read the trust store again; a
    /// connection that was refused, or a TLS that broke otherwise, is not.
    #[test]
    fn only_a_certificate_that_did_not_check_out_is_a_reason_to_read_the_trust_store_again() {
        let unknown = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        assert!(certificate(&ureq::Error::Rustls(unknown.clone())));
        let through_io = std::io::Error::other(unknown);
        assert!(certificate(&ureq::Error::Io(through_io)));
        assert!(!certificate(&ureq::Error::ConnectionFailed));
        let alert = rustls::Error::AlertReceived(rustls::AlertDescription::HandshakeFailure);
        assert!(!certificate(&ureq::Error::Rustls(alert)));
        let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
        assert!(!certificate(&ureq::Error::Io(refused)));
    }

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
    fn only_a_connection_that_was_not_made_or_was_closed_unanswered_may_go_plain() {
        use std::io::{Error as Io, ErrorKind as Kind};
        let io = |kind| Unanswered::of(&ureq::Error::Io(Io::from(kind)));
        assert_eq!(io(Kind::ConnectionRefused), Unanswered::NoTls);
        let tls =
            |e: rustls::Error| Unanswered::of(&ureq::Error::Io(Io::new(Kind::InvalidData, e)));
        assert_eq!(
            tls(rustls::Error::InvalidMessage(
                rustls::InvalidMessage::InvalidContentType
            )),
            Unanswered::NoTls,
            "what answered the hello is no TLS record"
        );
        assert_eq!(tls(rustls::Error::DecryptError), Unanswered::Closed);
        assert_eq!(
            Unanswered::of(&ureq::Error::Rustls(rustls::Error::AlertReceived(
                rustls::AlertDescription::InternalError
            ))),
            Unanswered::Closed
        );
        assert_eq!(
            Unanswered::of(&ureq::Error::ConnectionFailed),
            Unanswered::NoTls
        );
        assert_eq!(Unanswered::of(&ureq::Error::Tls("no")), Unanswered::NoTls);
        for kind in [Kind::UnexpectedEof, Kind::ConnectionReset, Kind::BrokenPipe] {
            assert_eq!(io(kind), Unanswered::Closed);
        }
        // A timeout is not a registry that speaks no TLS, nor is a name that is not there or a proxy's refusal.
        assert_eq!(io(Kind::TimedOut), Unanswered::Otherwise);
        for other in [
            ureq::Error::Timeout(ureq::Timeout::Connect),
            ureq::Error::Timeout(ureq::Timeout::RecvResponse),
            ureq::Error::Timeout(ureq::Timeout::RecvBody),
            ureq::Error::HostNotFound,
            ureq::Error::ConnectProxyFailed("407".into()),
        ] {
            assert_eq!(Unanswered::of(&other), Unanswered::Otherwise, "{other}");
        }
    }

    #[test]
    fn a_registrys_answer_is_a_success_or_its_call_for_a_login() {
        let answer = |status, headers: &[&str]| doze_oci::HttpResponse {
            status,
            headers: headers
                .iter()
                .map(|h| ((*h).to_owned(), String::new()))
                .collect(),
            body: Box::new(std::io::empty()),
        };
        assert!(is_a_registrys(&answer(200, &[])) && is_a_registrys(&answer(202, &[])));
        assert!(is_a_registrys(&answer(401, &["www-authenticate"])));
        assert!(is_a_registrys(&answer(
            401,
            &["Docker-Distribution-Api-Version"]
        )));
        for (status, headers) in [
            (401, &[][..]),
            (404, &[]),
            (400, &[]),
            (502, &["WWW-Authenticate"]),
            (307, &[]),
        ] {
            assert!(!is_a_registrys(&answer(status, headers)), "{status}");
        }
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
        let why = proxy("http://ana:hunter2@bad host")
            .unwrap_err()
            .to_string();
        assert!(!why.contains("hunter2"), "{why}");
    }
}
