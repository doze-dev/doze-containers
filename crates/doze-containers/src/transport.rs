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
            ureq::Agent::config_builder()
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
                .build()
                .into()
        })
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
            body: Box::new(response.into_body().into_reader()),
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
