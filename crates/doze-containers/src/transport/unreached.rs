//! A request that found no way to where it was going: the name is not known, or there is no network. Told apart from
//! what a registry answered, since what the person does about it is another thing.

use doze_oci::Error;

/// Why nobody was there to ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "tls"), allow(dead_code))] // WHY: without a network there is no request that finds none
enum Why {
    /// No address is known for the name: a name that is not there, or a computer that is not online.
    NoName,
    /// This computer has no route to any of its addresses.
    NoRoute,
}

/// See the module's note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unreached {
    /// Who was looked for: the host, or the proxy that stands before it.
    host: String,
    proxy: bool,
    why: Why,
}

/// How the standard library begins the error of a name that did not resolve. The error has no kind of its own.
#[cfg(any(feature = "tls", test))]
const LOOKUP: &str = "failed to lookup address information";

impl Unreached {
    /// Whether `error`, of a request to `host` or through `proxy`, was this.
    #[cfg(feature = "tls")]
    pub(super) fn from(
        error: &doze_dial::ureq::Error,
        host: &str,
        proxy: Option<&str>,
    ) -> Option<Self> {
        use doze_dial::{Ended, Raced, ureq};
        let why = match (error, Raced::of(error)) {
            (_, Some(raced)) => {
                let tried = &raced.tried.0;
                let none = tried.iter().all(|(_, ended)| *ended == Ended::NoRoute);
                (none && !tried.is_empty()).then_some(Why::NoRoute)
            }
            (ureq::Error::HostNotFound, _) => Some(Why::NoName),
            (ureq::Error::Io(e), _) => e.to_string().starts_with(LOOKUP).then_some(Why::NoName),
            _ => None,
        }?;
        let address = proxy.and_then(|p| crate::proxy::Address::parse(p).ok());
        Some(Self {
            proxy: address.is_some(),
            host: address.map_or_else(|| host.to_owned(), |a| a.host),
            why,
        })
    }

    /// As the error that travels up. Of a kind that has a layer asked for again, as a connection that broke is: a
    /// laptop changes networks in the middle of a pull.
    #[cfg(feature = "tls")]
    pub(super) fn error(self) -> Error {
        Error::Io(std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            self,
        ))
    }

    /// Who was not reached, if that is what `error` says.
    pub(crate) fn of(error: &Error) -> Option<&Self> {
        match error {
            Error::Io(e) => e.get_ref()?.downcast_ref(),
            _ => None,
        }
    }

    /// What the person can look at.
    pub(crate) fn hint(&self) -> &'static str {
        let dockers = self.host.ends_with(".docker.io") || self.host.ends_with(".docker.com");
        match self.why {
            _ if self.proxy => {
                "check that this computer is on the proxy's network, or change the proxy in the engine's settings"
            }
            Why::NoName if !dockers => {
                "check that this computer is online and that the name is right"
            }
            _ => "check that this computer is online",
        }
    }
}

impl std::fmt::Display for Unreached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self.why {
            Why::NoName => "could not find ",
            Why::NoRoute => "this computer has no route to ",
        })?;
        if self.proxy {
            write!(f, "the proxy {}", self.host)
        } else if self.host == crate::settings::registries::HUB_HOST {
            write!(f, "Docker Hub ({})", self.host)
        } else {
            f.write_str(&self.host)
        }
    }
}

impl std::error::Error for Unreached {}

#[cfg(all(test, feature = "tls"))]
mod tests {
    use std::io::{Error as Io, ErrorKind};

    use doze_dial::ureq;

    use super::*;

    fn said(
        error: &ureq::Error,
        host: &str,
        proxy: Option<&str>,
    ) -> Option<(String, &'static str)> {
        let error = Unreached::from(error, host, proxy)?.error();
        let unreached = Unreached::of(&error)?;
        assert_eq!(error.to_string(), unreached.to_string());
        Some((unreached.to_string(), unreached.hint()))
    }

    #[test]
    fn a_name_that_does_not_resolve_is_said_to_be_not_found_and_by_whom_it_was_asked_for() {
        let lookup = ureq::Error::Io(Io::other(format!(
            "{LOOKUP}: nodename nor servname provided"
        )));
        let rows = [
            (
                ("registry.invalid", None),
                "could not find registry.invalid",
                "check that this computer is online and that the name is right",
            ),
            (
                ("registry-1.docker.io", None),
                "could not find Docker Hub (registry-1.docker.io)",
                "check that this computer is online",
            ),
            (
                ("auth.docker.io", None),
                "could not find auth.docker.io",
                "check that this computer is online",
            ),
            (
                ("ghcr.io", Some("http://ana:s3cret@proxy.corp:3128")),
                "could not find the proxy proxy.corp",
                "check that this computer is on the proxy's network, or change the proxy in the engine's settings",
            ),
        ];
        for ((host, proxy), message, hint) in rows {
            for error in [&lookup, &ureq::Error::HostNotFound] {
                let got = said(error, host, proxy);
                assert_eq!(got, Some((message.to_owned(), hint)), "{host}");
            }
        }
    }

    /// The words this looks for are the system's: a name under `.invalid` never resolves, and needs no network to be
    /// refused.
    #[test]
    fn the_systems_own_refusal_of_a_name_is_known() {
        use std::net::ToSocketAddrs;
        let real = "registry.invalid:443".to_socket_addrs().unwrap_err();
        assert!(said(&ureq::Error::Io(real), "registry.invalid", None).is_some());
    }

    #[test]
    fn a_connection_that_failed_otherwise_is_not_one_that_found_nobody() {
        for other in [
            ureq::Error::Io(Io::from(ErrorKind::ConnectionRefused)),
            ureq::Error::Timeout(ureq::Timeout::Connect),
            ureq::Error::ConnectProxyFailed("407".into()),
        ] {
            assert_eq!(said(&other, "r.test", None), None, "{other}");
        }
    }
}
