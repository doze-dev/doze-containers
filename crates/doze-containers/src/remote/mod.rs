//! Talking to a registry that asks who is calling: one [`Session`] for one request of a client.
//!
//! The engine keeps no credentials. A Docker client keeps them itself (its `config.json`, or a credential helper)
//! and sends them with each request that may need them (`X-Registry-Auth`, `X-Registry-Config`); `POST /auth`
//! only checks them. So a session is made from what one request carried, lives as long as that request, and
//! everything it learns (a token, when it expires) dies with it. Nothing here is written to disk, to the log or
//! into an error.
//!
//! The session sits between the engine and the wire. `doze-oci`'s puller sends its `GET`s through it and sees no
//! 401 from the registry (it may see one from a host the registry redirected to, where the session sends no
//! login): the session answers a registry's challenge itself (Basic, or Bearer with a token from the realm
//! the challenge names), sends the request again once, and turns what is left (the registry wants a login, the
//! login is wrong, the login may not do this, the registry is limiting requests) into a [`Refusal`] in words.
//! Pushes and `POST /auth` use the same session.
//!
//! Nothing is tried in a loop: a request is sent at most twice (bare or with what is held, then once with a
//! fresh answer to the challenge), and a 429 is told, with the registry's `Retry-After` if it gave one, never
//! waited out.

mod refusal;
mod session;
mod tokens;

use std::io::Read;

use doze_oci::{Error, HttpRequest, HttpResponse, Transport};

pub use refusal::Refusal;
pub use session::Session;

/// A request body that can be sent again (a challenge may come back in place of an answer).
#[derive(Clone, Copy)]
pub enum Body<'a> {
    /// Bytes in memory: a manifest, a form.
    Bytes(&'a [u8]),
    /// A reader opened afresh for each sending, and how many bytes it gives.
    Source(&'a dyn Reopen, u64),
}

/// Bytes that can be read from their start again: a blob of the store, or a part of one.
pub trait Reopen: Sync {
    /// A reader at the first byte.
    ///
    /// # Errors
    /// The disk refusing.
    fn open(&self) -> std::io::Result<Box<dyn Read + '_>>;
}

impl std::fmt::Debug for Body<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bytes(bytes) => write!(f, "Bytes({} bytes)", bytes.len()),
            Self::Source(_, len) => write!(f, "Source({len} bytes)"),
        }
    }
}

/// One request for the wire. Its headers may hold an `Authorization` value: its `Debug` names them and shows no
/// value.
pub struct WireRequest<'a, 'b> {
    /// `GET`, `HEAD`, `POST`, `PUT` or `PATCH`.
    pub method: &'static str,
    /// The absolute URL.
    pub url: &'a str,
    /// Header names and values.
    pub headers: Vec<(String, String)>,
    /// The body, if the request has one.
    pub body: Option<Body<'b>>,
}

impl std::fmt::Debug for WireRequest<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("WireRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("headers", &names)
            .field("body", &self.body)
            .finish()
    }
}

/// Sends one request and returns its response, following no redirect (as [`Transport`], and for its reason:
/// what authorises a request to a registry must not travel to where the registry redirects).
pub trait Wire: Send + Sync {
    /// Sends `request`.
    ///
    /// # Errors
    /// The connection failing; an HTTP error status is a response, not an error.
    fn send(&self, request: WireRequest<'_, '_>) -> Result<HttpResponse, Error>;

    /// What says, before each request, which proxy it goes through and whether its registry's certificate is
    /// checked (the engine's settings). A wire that is not a network's has no use for it.
    fn outward(&self, settings: std::sync::Arc<dyn crate::proxy::Outward>) {
        let _ = settings;
    }

    /// A [`Session`] began: until the last one ends, what it sends may reuse the connections earlier requests
    /// opened.
    fn begin(&self) {}

    /// A [`Session`] ended: once no other is open, idle connections (and the buffers each holds) are let go, so a
    /// pull leaves nothing of its network behind in the daemon.
    fn end(&self) {}
}

/// A [`Transport`] as a [`Wire`] that can only `GET`: what an engine opened with nothing more has (its tests'
/// registries, a build without `tls`). Enough to pull with a user name and a password; an identity token is
/// exchanged with a `POST`, and a push sends bodies.
pub struct GetOnly(pub Box<dyn Transport + Send + Sync>);

impl std::fmt::Debug for GetOnly {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GetOnly")
    }
}

impl Wire for GetOnly {
    fn send(&self, request: WireRequest<'_, '_>) -> Result<HttpResponse, Error> {
        if request.method != "GET" || request.body.is_some() {
            return Err(Error::Transport(format!(
                "this engine was given no way to send a {} to a registry",
                request.method
            )));
        }
        self.0.send(&HttpRequest {
            url: request.url.to_owned(),
            headers: request.headers,
        })
    }
}

/// `scheme://host[:port]` of a URL.
pub(crate) fn origin(url: &str) -> &str {
    let after_scheme = url.find("://").map_or(0, |i| i + 3);
    let end = url
        .get(after_scheme..)
        .and_then(|rest| rest.find(['/', '?', '#']))
        .map_or(url.len(), |i| after_scheme + i);
    url.get(..end).unwrap_or(url)
}

/// Whether `host` (with or without a port) is this machine by one of its own names: the only registries the
/// engine speaks plain HTTP to, as Docker does by default.
#[must_use]
pub fn is_loopback(host: &str) -> bool {
    let name = host.rsplit_once(':').map_or(
        host,
        |(name, port)| if port.contains(']') { host } else { name },
    );
    matches!(name, "localhost" | "127.0.0.1" | "[::1]")
}

/// `http://host` for this machine's own names, `https://host` for every other registry.
#[must_use]
pub fn registry_origin(host: &str) -> String {
    let scheme = if is_loopback(host) { "http" } else { "https" };
    format!("{scheme}://{host}")
}
