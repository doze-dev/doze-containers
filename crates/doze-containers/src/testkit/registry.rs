//! The fake registry: one image of one layer, from three byte strings.

use std::collections::BTreeMap;
use std::sync::Mutex;

use doze_oci::{Digest, Error, HttpRequest, HttpResponse, Transport};

/// One file in a plain tar: the smallest layer there is.
fn tar(name: &str, contents: &[u8]) -> Vec<u8> {
    let mut header = [0u8; 512];
    header[..name.len()].copy_from_slice(name.as_bytes());
    header[100..108].copy_from_slice(b"0000644\0");
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    header[124..136].copy_from_slice(format!("{:011o}\0", contents.len()).as_bytes());
    header[136..148].copy_from_slice(b"00000000000\0");
    header[148..156].copy_from_slice(b"        ");
    header[156] = b'0';
    header[257..265].copy_from_slice(b"ustar\x0000");
    let sum: u32 = header.iter().map(|b| u32::from(*b)).sum();
    header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    let mut out = header.to_vec();
    out.extend_from_slice(contents);
    out.resize(out.len().div_ceil(512) * 512 + 1024, 0);
    out
}

/// A registry that serves one image, [`IMAGE`], of one layer; and counts what it is asked.
pub struct Registry {
    documents: BTreeMap<String, (String, Vec<u8>)>,
    pub requests: Mutex<Vec<String>>,
}

/// The one image: its manifest, its config and its layer.
pub fn image(restart: &str) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let layer = tar("hello.txt", b"hello from a layer\n");
    let diff = Digest::of(&layer);
    let config = format!(
        r#"{{"architecture":"arm64","os":"linux","config":{{"Cmd":["/bin/true"],"Env":["PATH=/bin"],"Labels":{{"restart":"{restart}"}}}},"rootfs":{{"type":"layers","diff_ids":["{diff}"]}}}}"#
    )
    .into_bytes();
    let manifest = format!(
        r#"{{"schemaVersion":2,"mediaType":"application/vnd.oci.image.manifest.v1+json","config":{{"mediaType":"application/vnd.oci.image.config.v1+json","digest":"{}","size":{}}},"layers":[{{"mediaType":"application/vnd.oci.image.layer.v1.tar","digest":"{diff}","size":{}}}]}}"#,
        Digest::of(&config),
        config.len(),
        layer.len()
    )
    .into_bytes();
    (manifest, config, layer)
}

impl Registry {
    pub fn new(restart: &str) -> Self {
        let (manifest, config, layer) = image(restart);
        let diff = Digest::of(&layer);
        let base = "https://registry.test/v2/app";
        let mut documents = BTreeMap::new();
        documents.insert(
            format!("{base}/manifests/1"),
            (
                "application/vnd.oci.image.manifest.v1+json".to_owned(),
                manifest,
            ),
        );
        documents.insert(
            format!("{base}/blobs/{}", Digest::of(&config)),
            ("application/octet-stream".to_owned(), config),
        );
        documents.insert(
            format!("{base}/blobs/{diff}"),
            ("application/octet-stream".to_owned(), layer),
        );
        Self {
            documents,
            requests: Mutex::new(Vec::new()),
        }
    }
}

impl Transport for Registry {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, Error> {
        self.requests.lock().unwrap().push(request.url.clone());
        if request.url.contains("/v2/private/") {
            // A repository that wants a login, and does not say how.
            return Ok(HttpResponse {
                status: 401,
                headers: Vec::new(),
                body: Box::new(std::io::empty()),
            });
        }
        Ok(match self.documents.get(&request.url) {
            Some((kind, bytes)) => HttpResponse {
                status: 200,
                headers: vec![
                    ("Content-Type".into(), kind.clone()),
                    ("Content-Length".into(), bytes.len().to_string()),
                ],
                body: Box::new(std::io::Cursor::new(bytes.clone())),
            },
            None => HttpResponse {
                status: 404,
                headers: Vec::new(),
                body: Box::new(std::io::empty()),
            },
        })
    }
}
