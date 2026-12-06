//! HTTP to registries. `doze-oci` asks for one thing, a GET that does not follow redirects, and gets it here from
//! `ureq` over `rustls` (ring, this machine's trust store): the same stack and versions `doze-fetch` uses, so the
//! workspace has one TLS stack and nothing new to audit.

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
                .timeout_connect(Some(std::time::Duration::from_secs(20)))
                // A registry or CDN connection that stops sending must not hold a pull for ever (seen: a stalled
                // IPv6 connection to a CDN, no bytes for minutes). ureq has no per-read timeout, so the bound is on
                // the whole: the head within a minute, a body within half an hour (a 1 GiB layer at 0.6 MB/s).
                // What was fetched whole before stays in the store, and the pull asked again starts from there.
                .timeout_recv_response(Some(std::time::Duration::from_secs(60)))
                .timeout_recv_body(Some(std::time::Duration::from_secs(1800)))
                .user_agent(concat!("doze-containers/", env!("CARGO_PKG_VERSION")))
                .build();
            ureq::Agent::with_parts(
                config,
                ureq::unversioned::transport::DefaultConnector::default(),
                FamiliesInTurn::default(),
            )
        })
    }
}

/// The system's resolver, with its answers put in turn by family: IPv6, IPv4, IPv6, IPv4.
///
/// `ureq` tries a host's addresses one after another and gives each half the time of the one before. A registry
/// with eight IPv6 addresses listed first, on a network whose IPv6 goes nowhere (seen on this project's own Mac:
/// Docker Hub, 7 Dec 2026), then spends the whole 20 s on addresses that never answer and reaches no IPv4 one:
/// every pull fails with "timeout: connect" while `curl` works. In turn, the second address tried is of the
/// other family and has a quarter of the time (5 s).
#[cfg(feature = "tls")]
#[derive(Debug, Default)]
struct FamiliesInTurn(ureq::unversioned::resolver::DefaultResolver);

/// `addrs` with the families taking turns, the first address's family first, each family in its own order.
pub(crate) fn in_turn(addrs: &[std::net::SocketAddr]) -> Vec<std::net::SocketAddr> {
    let first_is_v6 = addrs.first().is_some_and(std::net::SocketAddr::is_ipv6);
    let (mut first, mut second): (Vec<_>, Vec<_>) = addrs
        .iter()
        .copied()
        .partition(|a| a.is_ipv6() == first_is_v6);
    first.reverse();
    second.reverse();
    let mut out = Vec::with_capacity(addrs.len());
    while !(first.is_empty() && second.is_empty()) {
        out.extend(first.pop());
        out.extend(second.pop());
    }
    out
}

#[cfg(feature = "tls")]
impl ureq::unversioned::resolver::Resolver for FamiliesInTurn {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let found = self.0.resolve(uri, config, timeout)?;
        let mut out = self.empty();
        for addr in in_turn(&found) {
            out.push(addr);
        }
        Ok(out)
    }
}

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
            Some(Body::Source(open, _)) => {
                let mut reader = open()?;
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

/// What a push needs of HTTP beyond a GET: is a blob there, begin an upload, send bytes.
pub trait Upload {
    /// `HEAD url`: the status.
    ///
    /// # Errors
    /// The connection failing.
    fn head(&self, url: &str) -> Result<u16, Error>;
    /// `POST url` with no body: the status and the `Location` header.
    ///
    /// # Errors
    /// The connection failing.
    fn post(&self, url: &str) -> Result<(u16, Option<String>), Error>;
    /// `PUT url` with `body` of `len` bytes: the status and what the server said.
    ///
    /// # Errors
    /// The connection failing.
    fn put(
        &self,
        url: &str,
        content_type: &str,
        body: &mut dyn std::io::Read,
        len: u64,
    ) -> Result<(u16, String), Error>;
}

#[cfg(feature = "tls")]
impl Upload for Https {
    fn head(&self, url: &str) -> Result<u16, Error> {
        let response = self
            .agent()
            .head(url)
            .call()
            .map_err(|e| Error::Transport(e.to_string()))?;
        Ok(response.status().as_u16())
    }

    fn post(&self, url: &str) -> Result<(u16, Option<String>), Error> {
        let response = self
            .agent()
            .post(url)
            .header("Content-Length", "0")
            .send_empty()
            .map_err(|e| Error::Transport(e.to_string()))?;
        let location = response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        Ok((response.status().as_u16(), location))
    }

    fn put(
        &self,
        url: &str,
        content_type: &str,
        body: &mut dyn std::io::Read,
        len: u64,
    ) -> Result<(u16, String), Error> {
        let request = self
            .agent()
            .put(url)
            .header("Content-Type", content_type)
            .header("Content-Length", len.to_string());
        let mut response = request
            .send(ureq::SendBody::from_reader(body))
            .map_err(|e| Error::Transport(e.to_string()))?;
        let status = response.status().as_u16();
        let said = response.body_mut().read_to_string().unwrap_or_default();
        Ok((status, said.chars().take(300).collect()))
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
