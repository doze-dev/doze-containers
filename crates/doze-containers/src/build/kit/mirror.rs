//! `FROM` an image the engine has: the engine's registry, as the builder's mirror of every registry host a local
//! image names (`buildkitd.toml`, written at each start of the builder), answers from the engine's own images.
//!
//! BuildKit asks a mirror first and the registry itself when the mirror says 404, with the registry's host in the
//! query (`?ns=docker.io`). So a reference the engine holds (`myapp:latest`, built here, or `alpine:3.20`, pulled
//! here) resolves to the engine's copy, as the classic builder resolves it, and any other goes on to its registry.
//! What is answered is the image's manifest for this platform and its blobs, read from the engine's store: no
//! repository of the registry is made for it, so nothing keeps the blobs after the image is removed.
//!
//! **`--pull` means a fresh check against the real registry.** While a build that asked for it is in flight
//! (`image-resolve-mode=pull`, read from its Solve), the mirror answers 404 to every manifest, so that build
//! resolves at the registry. Not scoped per build: a build without `--pull` that runs at the same moment
//! resolves at the registry too (it gets what the registry has now, never something wrong).
//!
//! **Other platforms.** By name the mirror answers what the registry named: a pulled image's index, whose other
//! platforms' manifests are not here and are fetched from the registry, so `--platform linux/amd64` FROM a pulled
//! image gets amd64. An image built here has one platform, and a build for another FROM it gets that one, as with
//! the classic builder.

use std::io::Read;

use doze_fs::fs::Fs;
use doze_oci::{Digest, Reference};

use crate::engine::Engine;

/// The mirror's answer to one request: a status, headers, and the body.
pub type Answer = (u16, Vec<(&'static str, String)>, Box<dyn Read + Send>);

/// The registry host a mirror request is for (`ns=`), Docker Hub when none is said.
fn host(query: &str) -> &str {
    query
        .split('&')
        .find_map(|pair| pair.strip_prefix("ns="))
        .filter(|h| !h.is_empty())
        .unwrap_or("docker.io")
}

/// The full reference a request names: `host/name:tag`, as the engine records an image's names.
#[must_use]
pub fn full(query: &str, name: &str, tag: &str) -> Option<String> {
    let parsed: Reference = format!("{}/{name}:{tag}", host(query)).parse().ok()?;
    Some(parsed.to_string())
}

/// A blob of the store read from its start.
struct At<T> {
    file: T,
    pos: u64,
}

impl<T: doze_fs::fs::FsFile> Read for At<T> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.file.read_at(buffer, self.pos)?;
        self.pos = self.pos.saturating_add(read as u64);
        Ok(read)
    }
}

fn not_found() -> Answer {
    let body =
        br#"{"errors":[{"code":"MANIFEST_UNKNOWN","message":"not here; ask the registry"}]}"#;
    let headers = vec![
        ("Content-Type", "application/json".to_owned()),
        ("Content-Length", body.len().to_string()),
    ];
    (404, headers, Box::new(std::io::Cursor::new(body.to_vec())))
}

impl<F: Fs> Engine<F> {
    /// The mirror's answer to `GET` or `HEAD` of `/v2/<name>/<kind>/<last>?<query>`, or `None` for the registry
    /// to answer (a blob the engine's images do not name, a request of the builder's own repositories).
    pub(crate) fn builder_mirror(
        &self,
        name: &str,
        kind: &str,
        last: &str,
        query: &str,
    ) -> Option<Answer> {
        if name.starts_with(super::PUSHED_REPOSITORY) {
            return None;
        }
        let pulling = !self.kit.lock().pulling.is_empty();
        let images = self.images();
        let wanted = |digest: &Digest| digest.to_string() == last;
        let blob = match kind {
            "manifests" if pulling => return Some(not_found()),
            "manifests" => {
                let by_digest = images.iter().find(|i| wanted(&i.digest) || wanted(&i.top));
                let by_name = || {
                    let full = full(query, name, last)?;
                    images.iter().find(|i| i.references.contains(&full))
                };
                let Some(image) = by_digest.or_else(by_name) else {
                    return Some(not_found());
                };
                // By name, what the registry named: the index when the image came from one, so that a build for
                // another platform picks its own manifest from it. That manifest is not here, so the mirror says
                // 404 for it and BuildKit fetches it from the registry. An image made here is its manifest.
                let top_here = matches!(self.blobs().size(&image.top), Ok(Some(_)));
                if wanted(&image.digest) || !top_here {
                    image.digest.clone()
                } else {
                    image.top.clone()
                }
            }
            "blobs" => {
                let named = images.iter().any(|i| {
                    wanted(&i.config)
                        || wanted(&i.digest)
                        || i.layers.iter().any(|l| wanted(&l.blob))
                });
                if !named {
                    return None;
                }
                last.parse().ok()?
            }
            _ => return None,
        };
        self.blob_answer(&blob, kind == "manifests")
    }

    fn blob_answer(&self, digest: &Digest, manifest: bool) -> Option<Answer> {
        let size = self.blobs().size(digest).ok().flatten()?;
        let media = if manifest {
            let bytes = self
                .blobs()
                .read(digest, doze_oci::MAX_MANIFEST_BYTES)
                .ok()?;
            serde_json::from_slice::<serde_json::Value>(&bytes)
                .ok()
                .and_then(|v| v.get("mediaType")?.as_str().map(str::to_owned))
                .unwrap_or_else(|| "application/vnd.oci.image.manifest.v1+json".to_owned())
        } else {
            "application/octet-stream".to_owned()
        };
        let file = self.blobs().open_blob(digest).ok()?;
        let headers = vec![
            ("Content-Type", media),
            ("Content-Length", size.to_string()),
            ("Docker-Content-Digest", digest.to_string()),
        ];
        Some((200, headers, Box::new(At { file, pos: 0 })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mirror_request_names_its_registry_in_the_query_and_docker_hub_by_default() {
        assert_eq!(
            full("ns=docker.io", "library/alpine", "3.20").as_deref(),
            Some("docker.io/library/alpine:3.20")
        );
        assert_eq!(
            full("", "myapp", "latest").as_deref(),
            Some("docker.io/library/myapp:latest")
        );
        assert_eq!(
            full("x=1&ns=ghcr.io", "me/app", "v1").as_deref(),
            Some("ghcr.io/me/app:v1")
        );
    }
}
