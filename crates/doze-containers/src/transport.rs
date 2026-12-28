//! HTTP to registries. `doze-oci` asks for one thing, a GET that does not follow redirects, and gets it here from
//! `ureq` over `rustls` (ring, this machine's trust store): the same stack and versions `doze-fetch` uses, so the
//! workspace has one TLS stack and nothing new to audit.
//!
//! Each connection is opened by `doze-dial` (the SDK's), which races a host's IPv6 and IPv4 addresses as RFC 8305
//! says, a quarter of a second apart: on a network whose IPv6 goes nowhere, a registry that lists IPv6 addresses
//! first costs 250 ms a connection, not the 10 s or more ureq's own connector spent on a dead address before trying
//! the next. ureq is doze-dial's (`doze_dial::ureq`), so its version is the SDK's pin and not written here.

#[cfg(feature = "tls")]
use doze_dial::ureq;
use doze_oci::{Error, HttpRequest, HttpResponse, Transport};

#[cfg(feature = "tls")]
pub mod roots;
#[cfg(feature = "tls")]
mod route;
mod unreached;
pub(crate) use unreached::Unreached;

/// HTTPS and plain HTTP with `ureq`.
///
/// The trust store is loaded at the first request and kept until a request fails on a certificate: it is then
/// read again for the next agent, so a CA the person installs after a failed pull (a proxy that re-signs TLS, a
/// private registry's) is seen by the next pull and not only by the next daemon. The agents, and with them their pools of idle
/// connections, live only while a registry session is open ([`crate::remote::Wire::begin`]): ureq lets an idle
/// connection go only when the pool is next used, so an agent kept for the daemon's life held every connection of
/// the last pull (up to ten, each with 256 KiB of buffers and its TLS state) until the next one.
///
/// Each request is routed by the engine's settings of that moment (`route`): through the proxy in force or past
/// it, and for a registry listed as insecure without checking its certificate, or over plain HTTP when it does not
/// speak TLS. There is one agent per route in use, almost always one.
#[cfg(feature = "tls")]
pub struct Https {
    /// The program that reads the trust store for this one (`roots`), if any.
    roots_from: Option<std::path::PathBuf>,
    roots: std::sync::Mutex<Option<ureq::tls::RootCerts>>,
    /// The agents while sessions are open, each with its route, and how many sessions are.
    live: std::sync::Mutex<(Vec<(route::Route, ureq::Agent)>, usize)>,
    /// The engine's settings, once it has given them.
    outward: std::sync::OnceLock<std::sync::Arc<dyn crate::proxy::Outward>>,
    /// The insecure registries that answered over plain HTTP and not over TLS: asked in plain HTTP from then on.
    plain: std::sync::Mutex<std::collections::BTreeSet<String>>,
}

#[cfg(feature = "tls")]
impl std::fmt::Debug for Https {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Https").finish_non_exhaustive()
    }
}

#[cfg(feature = "tls")]
impl Default for Https {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "tls")]
type Live<'a> = std::sync::MutexGuard<'a, (Vec<(route::Route, ureq::Agent)>, usize)>;

#[cfg(feature = "tls")]
impl Https {
    /// A transport whose agent (and the trust store it loads, the slow part) is built at the first request.
    #[must_use]
    pub fn new() -> Self {
        Self {
            roots_from: None,
            roots: std::sync::Mutex::new(None),
            live: std::sync::Mutex::new((Vec::new(), 0)),
            outward: std::sync::OnceLock::new(),
            plain: std::sync::Mutex::new(std::collections::BTreeSet::new()),
        }
    }

    /// The same, with the trust store read by `program` (the daemon itself; `roots::FLAG`), and here if it cannot.
    #[must_use]
    pub fn with_roots_from(program: std::path::PathBuf) -> Self {
        Self {
            roots_from: Some(program),
            ..Self::new()
        }
    }

    /// Whether an agent (and its pool of connections) is kept.
    #[cfg(test)]
    pub(crate) fn holds_agent(&self) -> bool {
        !self.live().0.is_empty()
    }

    fn live(&self) -> Live<'_> {
        self.live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn outward(&self) -> Option<&dyn crate::proxy::Outward> {
        self.outward.get().map(|o| &**o)
    }

    /// The open sessions' agent for `route`, or one for a request outside any session (it is not kept).
    fn agent(&self, route: &route::Route) -> Result<ureq::Agent, Error> {
        // The trust store is read (a child program, up to 20 s the first time) before the lock over the agents
        // is taken: every other worker, and the begin and end of every session, wait on that lock.
        let _ = self.roots();
        let mut live = self.live();
        if let Some((_, agent)) = live.0.iter().find(|(r, _)| r == route) {
            return Ok(agent.clone());
        }
        let agent = self.build(route)?;
        if live.1 > 0 {
            live.0.push((route.clone(), agent.clone()));
        }
        Ok(agent)
    }

    /// The trust roots: read if they are not held, and held from then on.
    fn roots(&self) -> ureq::tls::RootCerts {
        let mut held = self
            .roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        held.get_or_insert_with(|| {
            ureq::tls::RootCerts::new_with_certs(&roots::load(self.roots_from.as_deref()))
        })
        .clone()
    }

    /// A request failed on a certificate: the roots held may be older than the trust store. They are read again
    /// for the next agent, and the agents made from them are not handed out again.
    fn forget_roots(&self) {
        *self
            .roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.live().0.clear();
    }

    fn build(&self, route: &route::Route) -> Result<ureq::Agent, Error> {
        use ureq::tls::TlsConfig;
        let roots = self.roots();
        let tls = TlsConfig::builder()
            .unversioned_rustls_crypto_provider(std::sync::Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .root_certs(roots)
            .disable_verification(route.unchecked)
            .build();
        // The proxy is the route's or none: ureq's own reading of the environment is not used (the engine's
        // settings read it, `proxy::system`), so `off` is off whatever the environment says.
        let proxy = route.proxy.as_deref().map(route::proxy).transpose()?;
        let config = ureq::Agent::config_builder()
            .tls_config(tls)
            .proxy(proxy)
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_connect(Some(CONNECT))
            // A registry or CDN connection that stops sending must not hold a pull for ever (seen: a stalled
            // IPv6 connection to a CDN, no bytes for minutes). The bound is on silence, never on the whole of a
            // layer, however slow the line: an answer's head within a minute, and a body's next bytes within
            // the stall guard's minute. The bound on a read ends the guard's thread after that.
            // What was fetched whole before stays in the store, and the pull asked again starts from there.
            .timeout_recv_response(Some(STALL))
            .timeout_per_read(Some(STALL + std::time::Duration::from_secs(10)))
            .user_agent(concat!("doze-containers/", env!("CARGO_PKG_VERSION")))
            // What goes out is a request's head (a token is a few KiB) and a push's body in TLS records of 16 KiB:
            // ureq's 128 KiB output buffer per connection was 0.9 MB of a pull's peak across its seven
            // connections. The input buffer stays at 128 KiB: a layer's bytes come in through it.
            .output_buffer_size(32 * 1024)
            .build();
        // The system's resolver and its order; the race (bounded by `timeout_connect` above) opens the
        // connection, to the registry or to the proxy.
        Ok(ureq::Agent::with_parts(
            config,
            doze_dial::connector(CONNECT),
            ureq::unversioned::resolver::DefaultResolver::default(),
        ))
    }

    /// Sends `request` to `url` (its own, or its plain-HTTP twin) on the route the settings give it.
    fn send_to(
        &self,
        request: &crate::remote::WireRequest<'_, '_>,
        url: &str,
        unchecked: bool,
    ) -> Result<HttpResponse, Error> {
        self.try_to(request, url, unchecked).map_err(|(e, _)| e)
    }

    /// [`Https::send_to`], which also says how a request that got no answer failed ([`route::Unanswered`]).
    fn try_to(
        &self,
        request: &crate::remote::WireRequest<'_, '_>,
        url: &str,
        unchecked: bool,
    ) -> Result<HttpResponse, (Error, route::Unanswered)> {
        use crate::remote::Body;
        let other = |e: Error| (e, route::Unanswered::Otherwise);
        let route = route::of(self.outward(), url, unchecked);
        // Should the client ever quote the proxy it was given, its password is not repeated.
        let proxies: Vec<&str> = route.proxy.as_deref().into_iter().collect();
        let wire = |e: ureq::Error| {
            let how = route::Unanswered::of(&e);
            // It took the connection and then said nothing for the whole wait. Not asked again by this pull.
            if let ureq::Error::Timeout(what) = &e {
                let waited = match what {
                    ureq::Timeout::Connect | ureq::Timeout::Resolve => CONNECT,
                    _ => STALL,
                };
                let silent = Silent::new(route::host_of(url), waited);
                return (Error::Io(std::io::Error::other(silent)), how);
            }
            if let Some(nobody) = Unreached::from(&e, route::host_of(url), route.proxy.as_deref()) {
                return (nobody.error(), how);
            }
            let said = crate::proxy::scrub(&e.to_string(), &proxies);
            (Error::Transport(said), how)
        };
        let agent = self.agent(&route).map_err(other)?;
        let mut builder = ureq::http::Request::builder()
            .method(request.method)
            .uri(url);
        for (name, value) in &request.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        let len = match request.body {
            None => 0,
            Some(Body::Bytes(bytes)) => bytes.len() as u64,
            Some(Body::Source(_, len)) => len,
        };
        if request.body.is_some() || matches!(request.method, "POST" | "PUT" | "PATCH") {
            builder = builder.header("Content-Length", len.to_string());
        }
        let bad = |e: ureq::http::Error| other(Error::Transport(e.to_string()));
        let response = match request.body {
            None => agent.run(builder.body(ureq::SendBody::none()).map_err(bad)?),
            Some(Body::Bytes(mut bytes)) => agent.run(
                builder
                    .body(ureq::SendBody::from_reader(&mut bytes))
                    .map_err(bad)?,
            ),
            Some(Body::Source(source, _)) => {
                let mut reader = source.open().map_err(|e| other(e.into()))?;
                agent.run(
                    builder
                        .body(ureq::SendBody::from_reader(&mut reader))
                        .map_err(bad)?,
                )
            }
        }
        .map_err(|e| {
            if !unchecked && route::certificate(&e) {
                self.forget_roots();
            }
            wire(e)
        })?;
        Ok(answer(response, route::host_of(url)))
    }

    /// A request to an insecure registry: over TLS without checking the certificate, and when the registry does
    /// not speak TLS, over plain HTTP. Plain HTTP is tried only when the TLS connection could not be made (it
    /// was refused, or the handshake failed: the request never left), or, for a request that may be asked twice
    /// (`GET`, `HEAD`), when the connection was closed before any answer, which is how a plain-HTTP server meets
    /// a TLS hello. Never after a timeout, and never after an answer began. A registry is remembered as plain
    /// (while this daemon runs) only once it has answered over plain HTTP as a registry does.
    fn send_insecure(
        &self,
        request: &crate::remote::WireRequest<'_, '_>,
    ) -> Result<HttpResponse, Error> {
        let host = route::host_of(request.url).to_owned();
        let Some(plain) = route::as_plain(request.url) else {
            return self.send_to(request, request.url, true);
        };
        let known_plain = || {
            self.plain
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        if known_plain().contains(&host) {
            return self.send_to(request, &plain, false);
        }
        use route::Unanswered;
        let again = matches!(request.method, "GET" | "HEAD");
        let over_tls = match self.try_to(request, request.url, true) {
            Err((e, Unanswered::NoTls)) => e,
            Err((e, Unanswered::Closed)) if again => e,
            other => return other.map_err(|(e, _)| e),
        };
        match self.send_to(request, &plain, false) {
            Ok(response) => {
                if route::is_a_registrys(&response) {
                    known_plain().insert(host);
                }
                Ok(response)
            }
            Err(e) => Err(Error::Transport(format!(
                "{over_tls}; and over plain HTTP: {e}"
            ))),
        }
    }
}

/// ureq's response as the engine's: its status, its headers and its body behind the stall guard.
#[cfg(feature = "tls")]
fn answer(response: ureq::http::Response<ureq::Body>, host: &str) -> HttpResponse {
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_owned(),
                value.to_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    HttpResponse {
        status,
        headers,
        body: Box::new(StallGuard::new(
            response.into_body().into_reader(),
            host,
            STALL,
        )),
    }
}

/// The longest a connection may take to open across all of a host's addresses: the race's ceiling, and the agent's
/// `timeout_connect` (which bounds the race whenever ureq hands it on).
#[cfg(feature = "tls")]
const CONNECT: std::time::Duration = std::time::Duration::from_secs(20);

#[cfg(feature = "tls")]
impl Transport for Https {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, Error> {
        crate::remote::Wire::send(
            self,
            crate::remote::WireRequest {
                method: "GET",
                url: &request.url,
                headers: request.headers.clone(),
                body: None,
            },
        )
    }
}

#[cfg(feature = "tls")]
impl crate::remote::Wire for Https {
    fn outward(&self, settings: std::sync::Arc<dyn crate::proxy::Outward>) {
        let _ = self.outward.set(settings);
    }

    fn begin(&self) {
        self.live().1 += 1;
    }

    fn end(&self) {
        let mut live = self.live();
        live.1 = live.1.saturating_sub(1);
        if live.1 == 0 {
            // Each agent's last clone is this one or a response body still being read: its pool goes with it.
            live.0.clear();
        }
    }

    fn send(&self, request: crate::remote::WireRequest<'_, '_>) -> Result<HttpResponse, Error> {
        if route::insecure(self.outward(), request.url) {
            self.send_insecure(&request)
        } else {
            self.send_to(&request, request.url, false)
        }
    }
}

/// A transport that refuses: for an engine built without `tls`, and for tests that must not touch a network.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoNetwork;

impl Transport for NoNetwork {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, Error> {
        Err(Error::Transport(format!(
            "this engine was built without a network transport ({})",
            request.url
        )))
    }
}

/// Why a request was given up: the other side sent no byte for the whole of the wait.
#[derive(Debug)]
pub(crate) struct Silent {
    host: String,
    waited: std::time::Duration,
}

impl Silent {
    fn new(host: &str, waited: std::time::Duration) -> Self {
        Self {
            host: host.to_owned(),
            waited,
        }
    }

    /// Who was silent, if that is what `error` says.
    pub(crate) fn of(error: &Error) -> Option<&Self> {
        match error {
            Error::Io(e) => e.get_ref()?.downcast_ref(),
            _ => None,
        }
    }

    pub(crate) fn host(&self) -> &str {
        &self.host
    }
}

impl std::fmt::Display for Silent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let waited = self.waited.as_secs();
        write!(f, "{} sent nothing for {waited} seconds", self.host)
    }
}

impl std::error::Error for Silent {}

/// How long a registry may send nothing, an answer's head or a body's next bytes, before it is given up (a layer
/// whose bytes stopped is asked for again).
#[cfg(feature = "tls")]
const STALL: std::time::Duration = std::time::Duration::from_secs(60);

/// A body read on a thread of its own, so that a read that waits longer than the stall gives up with `TimedOut`
/// and the name of who went silent. The thread ends when the body does or when the transport's own bound on a read,
/// a little longer, ends it; nothing waits on it after a stall.
///
/// The thread fills buffers that the reader hands back once it has read them, so a body of any size is read
/// through at most `BUFFERS` buffers of `BUFFER` bytes. A new buffer for every read (as it was) made a pull's
/// gigabyte tens of thousands of allocations, and the allocator kept their pages dirty in the daemon for minutes.
#[derive(Debug)]
pub struct StallGuard {
    chunks: std::sync::mpsc::Receiver<std::io::Result<(Vec<u8>, usize)>>,
    /// Read buffers going back to the thread.
    spent: std::sync::mpsc::SyncSender<Vec<u8>>,
    /// The buffer being read, how much of it holds the body, and how much of that was read.
    pending: (Vec<u8>, usize, usize),
    /// Who sends the body.
    host: String,
    stall: std::time::Duration,
    ended: bool,
}

/// The size of each buffer of a [`StallGuard`]: ureq's own reads are at most its 128 KiB input buffer, and a TLS
/// record is 16 KiB.
const BUFFER: usize = 64 * 1024;
/// How many buffers a [`StallGuard`] has: the ones waiting for the reader, one being filled, one being read.
const BUFFERS: usize = 6;

impl StallGuard {
    /// Starts reading `body`.
    pub fn new(
        mut body: impl std::io::Read + Send + 'static,
        host: &str,
        stall: std::time::Duration,
    ) -> Self {
        let (tx, chunks) = std::sync::mpsc::sync_channel(BUFFERS - 2);
        let (spent, returned) = std::sync::mpsc::sync_channel::<Vec<u8>>(BUFFERS);
        let _ = std::thread::Builder::new()
            .name("body".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                loop {
                    let mut buf = returned.try_recv().unwrap_or_else(|_| vec![0u8; BUFFER]);
                    let chunk = match body.read(&mut buf) {
                        Ok(n) => Ok((buf, n)),
                        Err(e) => Err(e),
                    };
                    let last = !matches!(&chunk, Ok((_, n)) if *n > 0);
                    if tx.send(chunk).is_err() || last {
                        return;
                    }
                }
            });
        Self {
            chunks,
            spent,
            pending: (Vec::new(), 0, 0),
            host: host.to_owned(),
            stall,
            ended: false,
        }
    }
}

impl std::io::Read for StallGuard {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pending.2 >= self.pending.1 && !self.ended {
            match self.chunks.recv_timeout(self.stall) {
                Ok(Ok((_, 0))) => self.ended = true,
                Ok(Ok((chunk, n))) => {
                    let (read, _, _) = std::mem::replace(&mut self.pending, (chunk, n, 0));
                    // Full or gone, the thread allocates or has ended: either way the buffer is not needed.
                    if read.capacity() > 0 {
                        let _ = self.spent.try_send(read);
                    }
                }
                Ok(Err(e)) => return Err(e),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        Silent::new(&self.host, self.stall),
                    ));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => self.ended = true,
            }
        }
        let (chunk, len, at) = &mut self.pending;
        let rest = chunk.get(*at..*len).unwrap_or_default();
        let n = buf.len().min(rest.len());
        if let (Some(to), Some(from)) = (buf.get_mut(..n), rest.get(..n)) {
            to.copy_from_slice(from);
        }
        *at += n;
        Ok(n)
    }
}
