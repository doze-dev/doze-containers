//! A registry that asks for a login, without a socket: `doze-oci-registry` on the simulated disk behind its
//! test guard, as the engine's [`Wire`]. What the engine sends is what a real registry would be sent, and every
//! request is written down (never its `Authorization` value) for a test to count.

use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};

use doze_fs::sim::SimFs;
use doze_oci::{Digest, Error, HttpResponse};
use doze_oci_registry::testauth::{Account, Scheme, TestAuth};
use doze_oci_registry::{Config, Method, Registry, Request, SystemClock};

use crate::remote::{Body, Wire, WireRequest};

/// The registry's host, as a reference names it.
pub const HOST: &str = "guarded.test";
/// The account that may pull `team/app` and push to `team/own`.
pub const USER: &str = "ana";

/// The guarded registry. Cloning shares it.
#[derive(Clone)]
pub struct Guarded {
    pub registry: Arc<Registry<SimFs>>,
    pub auth: Arc<TestAuth>,
    /// `METHOD path -> status`, and ` +auth` when the request carried an `Authorization` header.
    pub requests: Arc<Mutex<Vec<String>>>,
}

impl Guarded {
    /// A registry asking with `scheme`, holding the test image as `team/app:1` (private) and `open/app:1`
    /// (public). `ana` (`password`) pulls `team/app` and pushes `team/own`; `bo` (`pw`) may do nothing.
    pub fn new(scheme: Scheme, password: &str) -> Self {
        let registry = Registry::open(
            SimFs::new(),
            Path::new("/guarded"),
            Config::default(),
            SystemClock,
        )
        .unwrap();
        let auth = TestAuth::new(scheme)
            .account(Account {
                username: USER.into(),
                password: password.into(),
                pull: vec!["team/app".into()],
                push: vec!["team/own".into()],
            })
            .account(Account {
                username: "bo".into(),
                password: "pw".into(),
                pull: Vec::new(),
                push: Vec::new(),
            })
            .public("open/app");
        let guarded = Self {
            registry: Arc::new(registry),
            auth: Arc::new(auth),
            requests: Arc::new(Mutex::new(Vec::new())),
        };
        let (manifest, config, layer) = super::registry::image("no");
        for repository in ["team/app", "open/app"] {
            for blob in [&config, &layer] {
                let target = format!(
                    "/v2/{repository}/blobs/uploads/?digest={}",
                    Digest::of(blob)
                );
                let put = Request::new(Method::Post, &target).body(&blob[..]);
                assert_eq!(guarded.registry.handle(put).status, 201);
            }
            let put = Request::new(Method::Put, &format!("/v2/{repository}/manifests/1"))
                .header("Content-Type", doze_oci::OCI_MANIFEST)
                .body(&manifest[..]);
            assert_eq!(guarded.registry.handle(put).status, 201);
        }
        guarded
    }

    /// How the engine reaches it.
    pub fn origin() -> String {
        format!("https://{HOST}")
    }

    /// What was asked so far, and forgets it.
    pub fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.requests.lock().unwrap())
    }
}

impl Wire for Guarded {
    fn send(&self, request: WireRequest<'_, '_>) -> Result<HttpResponse, Error> {
        let origin = Self::origin();
        let Some(target) = request.url.strip_prefix(&origin) else {
            let carried = request
                .headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("authorization"));
            let note = if carried { " +auth" } else { "" };
            self.requests.lock().unwrap().push(format!(
                "{} {} -> elsewhere{note}",
                request.method, request.url
            ));
            return Err(Error::Transport(format!("no route to {}", request.url)));
        };
        let mut body: Box<dyn Read + '_> = match request.body {
            None => Box::new(std::io::empty()),
            Some(Body::Bytes(bytes)) => Box::new(bytes),
            Some(Body::Source(source, _)) => source.open()?,
        };
        let mut asked = Request::new(Method::parse(request.method), target).body(&mut body);
        let mut authorised = "";
        for (name, value) in &request.headers {
            if name.eq_ignore_ascii_case("authorization") {
                authorised = " +auth";
            }
            asked = asked.header(name, value);
        }
        let response = self.auth.handle(&self.registry, &origin, asked);
        let path = target.split('?').next().unwrap_or_default();
        self.requests.lock().unwrap().push(format!(
            "{} {path} -> {}{authorised}",
            request.method, response.status
        ));
        let headers = response
            .headers
            .iter()
            .map(|(n, v)| (n.to_owned(), v.to_owned()))
            .collect();
        let mut bytes = Vec::new();
        response.body.into_reader().read_to_end(&mut bytes)?;
        Ok(HttpResponse {
            status: response.status,
            headers,
            body: Box::new(std::io::Cursor::new(bytes)),
        })
    }
}
