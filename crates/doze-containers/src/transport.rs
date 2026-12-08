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

/// HTTPS and plain HTTP with `ureq`.
#[cfg(feature = "tls")]
#[derive(Debug)]
pub struct Https {
    agent: std::sync::OnceLock<ureq::Agent>,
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
            agent: std::sync::OnceLock::new(),
        }
    }

    fn agent(&self) -> &ureq::Agent {
        use ureq::tls::{Certificate, RootCerts, TlsConfig};
        self.agent.get_or_init(|| {
            let roots: Vec<Certificate<'static>> = rustls_native_certs::load_native_certs()
                .certs
                .iter()
                .map(|c| Certificate::from_der(c.as_ref()).to_owned())
                .collect();
            let tls = TlsConfig::builder()
                .unversioned_rustls_crypto_provider(std::sync::Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .root_certs(RootCerts::new_with_certs(&roots))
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
                .build();
            // The system's resolver and its order; the race (bounded by `timeout_connect` above) opens the
            // connection.
            ureq::Agent::with_parts(
                config,
                doze_dial::connector(CONNECT),
                ureq::unversioned::resolver::DefaultResolver::default(),
            )
        })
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
#[derive(Debug)]
pub struct StallGuard {
    chunks: std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>,
    pending: Vec<u8>,
    stall: std::time::Duration,
    ended: bool,
}

impl StallGuard {
    /// Starts reading `body`.
    pub fn new(mut body: impl std::io::Read + Send + 'static, stall: std::time::Duration) -> Self {
        let (tx, chunks) = std::sync::mpsc::sync_channel(4);
        let _ = std::thread::Builder::new()
            .name("body".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let mut buf = vec![0u8; 256 * 1024];
                loop {
                    let chunk = match body.read(&mut buf) {
                        Ok(0) => Ok(Vec::new()),
                        Ok(n) => Ok(buf.get(..n).unwrap_or_default().to_vec()),
                        Err(e) => Err(e),
                    };
                    let last = !matches!(&chunk, Ok(c) if !c.is_empty());
                    if tx.send(chunk).is_err() || last {
                        return;
                    }
                }
            });
        Self {
            chunks,
            pending: Vec::new(),
            stall,
            ended: false,
        }
    }
}

impl std::io::Read for StallGuard {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pending.is_empty() && !self.ended {
            match self.chunks.recv_timeout(self.stall) {
                Ok(Ok(chunk)) if chunk.is_empty() => self.ended = true,
                Ok(Ok(chunk)) => self.pending = chunk,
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
        let n = buf.len().min(self.pending.len());
        if let (Some(to), Some(from)) = (buf.get_mut(..n), self.pending.get(..n)) {
            to.copy_from_slice(from);
        }
        self.pending.drain(..n);
        Ok(n)
    }
}
