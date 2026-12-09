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

/// HTTPS and plain HTTP with `ureq`.
///
/// The trust store is loaded once, at the first request, and kept. The agent, and with it its pool of idle
/// connections, lives only while a registry session is open ([`crate::remote::Wire::begin`]): ureq lets an idle
/// connection go only when the pool is next used, so an agent kept for the daemon's life held every connection of
/// the last pull (up to ten, each with 256 KiB of buffers and its TLS state) until the next one.
#[cfg(feature = "tls")]
#[derive(Debug)]
pub struct Https {
    /// The program that reads the trust store for this one (`roots`), if any.
    roots_from: Option<std::path::PathBuf>,
    roots: std::sync::OnceLock<ureq::tls::RootCerts>,
    /// The agent while sessions are open, and how many are.
    live: std::sync::Mutex<(Option<ureq::Agent>, usize)>,
}

#[cfg(feature = "tls")]
impl Default for Https {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "tls")]
impl Https {
    /// A transport whose agent (and the trust store it loads, the slow part) is built at the first request.
    #[must_use]
    pub fn new() -> Self {
        Self {
            roots_from: None,
            roots: std::sync::OnceLock::new(),
            live: std::sync::Mutex::new((None, 0)),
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
        self.live().0.is_some()
    }

    fn live(&self) -> std::sync::MutexGuard<'_, (Option<ureq::Agent>, usize)> {
        self.live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The open sessions' agent, or one for a request outside any session (it is not kept).
    fn agent(&self) -> ureq::Agent {
        let mut live = self.live();
        if let Some(agent) = &live.0 {
            return agent.clone();
        }
        let agent = self.build();
        if live.1 > 0 {
            live.0 = Some(agent.clone());
        }
        agent
    }

    fn build(&self) -> ureq::Agent {
        use ureq::tls::{RootCerts, TlsConfig};
        let roots = self
            .roots
            .get_or_init(|| RootCerts::new_with_certs(&roots::load(self.roots_from.as_deref())));
        let tls = TlsConfig::builder()
            .unversioned_rustls_crypto_provider(std::sync::Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .root_certs(roots.clone())
            .build();
        let config = ureq::Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_connect(Some(CONNECT))
            // A registry or CDN connection that stops sending must not hold a pull for ever (seen: a stalled
            // IPv6 connection to a CDN, no bytes for minutes). ureq has no per-read timeout, so the bound is on
            // the whole: the head within a minute, a body within half an hour (a 1 GiB layer at 0.6 MB/s).
            // What was fetched whole before stays in the store, and the pull asked again starts from there.
            .timeout_recv_response(Some(std::time::Duration::from_secs(60)))
            .timeout_recv_body(Some(std::time::Duration::from_secs(1800)))
            .user_agent(concat!("doze-containers/", env!("CARGO_PKG_VERSION")))
            // What goes out is a request's head (a token is a few KiB) and a push's body in TLS records of 16 KiB:
            // ureq's 128 KiB output buffer per connection was 0.9 MB of a pull's peak across its seven
            // connections. The input buffer stays at 128 KiB: a layer's bytes come in through it.
            .output_buffer_size(32 * 1024)
            .build();
        // The system's resolver and its order; the race (bounded by `timeout_connect` above) opens the
        // connection.
        ureq::Agent::with_parts(
            config,
            doze_dial::connector(CONNECT),
            ureq::unversioned::resolver::DefaultResolver::default(),
        )
    }
}

/// The longest a connection may take to open across all of a host's addresses: the race's ceiling, and the agent's
/// `timeout_connect` (which bounds the race whenever ureq hands it on).
#[cfg(feature = "tls")]
const CONNECT: std::time::Duration = std::time::Duration::from_secs(20);

#[cfg(feature = "tls")]
impl Transport for Https {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, Error> {
        let mut builder = self.agent().get(&request.url);
        for (name, value) in &request.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        let response = builder
            .call()
            .map_err(|e| Error::Transport(e.to_string()))?;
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
        Ok(HttpResponse {
            status,
            headers,
            body: Box::new(StallGuard::new(response.into_body().into_reader(), STALL)),
        })
    }
}

#[cfg(feature = "tls")]
impl crate::remote::Wire for Https {
    fn begin(&self) {
        self.live().1 += 1;
    }

    fn end(&self) {
        let mut live = self.live();
        live.1 = live.1.saturating_sub(1);
        if live.1 == 0 {
            // The agent's last clone is this one or a response body still being read: its pool goes with it.
            live.0 = None;
        }
    }

    fn send(&self, request: crate::remote::WireRequest<'_, '_>) -> Result<HttpResponse, Error> {
        use crate::remote::Body;
        let wire = |e: ureq::Error| Error::Transport(e.to_string());
        let mut builder = ureq::http::Request::builder()
            .method(request.method)
            .uri(request.url);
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
        let bad = |e: ureq::http::Error| Error::Transport(e.to_string());
        let response = match request.body {
            None => self
                .agent()
                .run(builder.body(ureq::SendBody::none()).map_err(bad)?),
            Some(Body::Bytes(mut bytes)) => self.agent().run(
                builder
                    .body(ureq::SendBody::from_reader(&mut bytes))
                    .map_err(bad)?,
            ),
            Some(Body::Source(source, _)) => {
                let mut reader = source.open()?;
                self.agent().run(
                    builder
                        .body(ureq::SendBody::from_reader(&mut reader))
                        .map_err(bad)?,
                )
            }
        }
        .map_err(wire)?;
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
        Ok(HttpResponse {
            status,
            headers,
            body: Box::new(StallGuard::new(response.into_body().into_reader(), STALL)),
        })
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

/// How long a response body may send nothing before it is given up (the pull asks for the blob again).
#[cfg(feature = "tls")]
const STALL: std::time::Duration = std::time::Duration::from_secs(60);

/// A body read on a thread of its own, so that a read that waits longer than the stall gives up with `TimedOut`
/// (ureq has no per-read timeout). The thread ends when the body does or when the transport's bound on the whole
/// body (30 min) ends it; nothing waits on it after a stall.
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
    pub fn new(mut body: impl std::io::Read + Send + 'static, stall: std::time::Duration) -> Self {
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
                        "the registry sent nothing for a minute",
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
