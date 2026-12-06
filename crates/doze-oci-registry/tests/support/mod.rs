//! Shared by the conversation tests: a registry on the simulated disk with a clock that moves by hand, and a client
//! that speaks to it one request at a time, as docker, containerd and oras do.
#![allow(
    dead_code,
    unreachable_pub,
    missing_debug_implementations,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use doze_fs::sim::SimFs;
use doze_oci::Digest;
use doze_oci_registry::{Clock, Config, Headers, Method, Registry, Request};
use serde_json::{Value, json};

pub const ROOT: &str = "/registry";
pub const OCI_MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
pub const OCI_INDEX: &str = "application/vnd.oci.image.index.v1+json";
pub const DOCKER_MANIFEST: &str = "application/vnd.docker.distribution.manifest.v2+json";
pub const OCI_CONFIG: &str = "application/vnd.oci.image.config.v1+json";
pub const OCI_LAYER: &str = "application/vnd.oci.image.layer.v1.tar+gzip";
pub const HOUR: i64 = 60 * 60 * 1000;

/// A clock a test moves.
#[derive(Debug, Default)]
pub struct TestClock(AtomicI64);

impl TestClock {
    pub fn advance(&self, ms: i64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// A registry, the disk under it and its clock.
pub struct World {
    pub fs: SimFs,
    pub clock: Arc<TestClock>,
    pub config: Config,
    pub reg: Registry<SimFs>,
}

impl World {
    pub fn new() -> Self {
        Self::with(Config::default())
    }

    pub fn with(config: Config) -> Self {
        let clock = Arc::new(TestClock::default());
        clock.advance(1_000_000);
        Self::on(SimFs::new(), clock, config)
    }

    /// Opens a registry on a disk that may already hold one.
    pub fn on(fs: SimFs, clock: Arc<TestClock>, config: Config) -> Self {
        let reg =
            Registry::open(fs.clone(), Path::new(ROOT), config.clone(), clock.clone()).unwrap();
        Self {
            fs,
            clock,
            config,
            reg,
        }
    }

    /// The registry after its process was killed and started again.
    pub fn restarted(&self) -> Self {
        Self::on(
            self.fs.process_restart(),
            self.clock.clone(),
            self.config.clone(),
        )
    }

    pub fn send(&self, method: &str, target: &str, headers: &[(&str, &str)], body: &[u8]) -> Reply {
        send(&self.reg, method, target, headers, body)
    }

    pub fn get(&self, target: &str) -> Reply {
        self.send("GET", target, &[], b"")
    }

    /// Pushes a blob the way docker does: start a session, send it in chunks, finish with the digest.
    pub fn push_blob(&self, repo: &str, bytes: &[u8], chunk: usize) -> Digest {
        let digest = Digest::of(bytes);
        let started = self.send("POST", &format!("/v2/{repo}/blobs/uploads/"), &[], b"");
        assert_eq!(started.status, 202, "{started:?}");
        let mut location = started.header("Location").to_owned();
        let mut sent = 0;
        for piece in bytes.chunks(chunk.max(1)) {
            let range = format!("{}-{}", sent, sent + piece.len() - 1);
            let reply = self.send("PATCH", &location, &[("Content-Range", &range)], piece);
            assert_eq!(reply.status, 202, "{reply:?}");
            sent += piece.len();
            assert_eq!(reply.header("Range"), format!("0-{}", sent - 1));
            location = reply.header("Location").to_owned();
        }
        let done = self.send("PUT", &format!("{location}?digest={digest}"), &[], b"");
        assert_eq!(done.status, 201, "{done:?}");
        assert_eq!(done.header("Docker-Content-Digest"), digest.to_string());
        assert_eq!(
            done.header("Location"),
            format!("/v2/{repo}/blobs/{digest}")
        );
        digest
    }

    /// Pushes a manifest and returns its digest.
    pub fn push_manifest(
        &self,
        repo: &str,
        reference: &str,
        media_type: &str,
        body: &[u8],
    ) -> Digest {
        let target = format!("/v2/{repo}/manifests/{reference}");
        let reply = self.send("PUT", &target, &[("Content-Type", media_type)], body);
        assert_eq!(reply.status, 201, "{reply:?}");
        let digest = Digest::of(body);
        assert_eq!(reply.header("Docker-Content-Digest"), digest.to_string());
        assert_eq!(
            reply.header("Location"),
            format!("/v2/{repo}/manifests/{digest}")
        );
        digest
    }

    /// Pushes a whole image: a config, its layers, and a manifest under `tag`. Returns the manifest and its digest.
    pub fn push_image(&self, repo: &str, tag: &str, salt: u8) -> (Vec<u8>, Digest) {
        let config =
            format!(r#"{{"architecture":"arm64","os":"linux","salt":{salt}}}"#).into_bytes();
        let layers = [body(70_000, salt), body(1_000, salt.wrapping_add(1))];
        self.push_blob(repo, &config, usize::MAX);
        for layer in &layers {
            self.push_blob(repo, layer, 32_000);
        }
        let manifest = image_manifest(
            &config,
            &[layers[0].as_slice(), layers[1].as_slice()],
            &json!({}),
        );
        let digest = self.push_manifest(repo, tag, OCI_MANIFEST, &manifest);
        (manifest, digest)
    }

    /// The tags of a repository.
    pub fn tags(&self, repo: &str) -> Vec<String> {
        let reply = self.get(&format!("/v2/{repo}/tags/list"));
        assert_eq!(reply.status, 200, "{reply:?}");
        strings(&reply.json()["tags"])
    }
}

/// What came back.
#[derive(Debug)]
pub struct Reply {
    pub status: u16,
    pub headers: Headers,
    pub body: Vec<u8>,
}

impl Reply {
    /// A header that must be there.
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .unwrap_or_else(|| panic!("no {name} header in {self:?}"))
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| panic!("{e}: {self:?}"))
    }

    /// The code of the one error in an error response.
    pub fn code(&self) -> String {
        let doc = self.json();
        let errors = doc["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 1);
        assert!(errors[0]["message"].is_string());
        errors[0]["code"].as_str().unwrap().to_owned()
    }
}

pub fn send(
    reg: &Registry<SimFs>,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Reply {
    let mut request = Request::new(Method::parse(method), target).body(body);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let response = reg.handle(request);
    let length: u64 = response.header("Content-Length").unwrap().parse().unwrap();
    let mut out = Vec::new();
    let sent = response.body.len();
    response.body.into_reader().read_to_end(&mut out).unwrap();
    assert_eq!(out.len() as u64, sent);
    if method != "HEAD" {
        assert_eq!(length, sent, "Content-Length is the body's length");
    }
    assert_eq!(
        response.headers.get("Docker-Distribution-API-Version"),
        Some("registry/2.0")
    );
    Reply {
        status: response.status,
        headers: response.headers,
        body: out,
    }
}

/// `len` bytes that differ with `salt`.
pub fn body(len: usize, salt: u8) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8 ^ salt).collect()
}

pub fn descriptor(media_type: &str, bytes: &[u8]) -> Value {
    json!({"mediaType": media_type, "digest": Digest::of(bytes).to_string(), "size": bytes.len()})
}

/// An OCI image manifest for a config and layers, with `extra` fields merged in (a subject, an artifact type).
pub fn image_manifest(config: &[u8], layers: &[&[u8]], extra: &Value) -> Vec<u8> {
    let layers: Vec<Value> = layers.iter().map(|l| descriptor(OCI_LAYER, l)).collect();
    let mut doc = json!({
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST,
        "config": descriptor(OCI_CONFIG, config),
        "layers": layers,
    });
    for (key, value) in extra.as_object().unwrap() {
        doc[key] = value.clone();
    }
    serde_json::to_vec_pretty(&doc).unwrap()
}

pub fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}
