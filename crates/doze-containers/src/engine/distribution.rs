//! `GET /distribution/{name}/json`: what a registry holds under a name, asked without pulling. Compose and
//! `docker buildx imagetools`-style clients use it to learn an image's digest and platforms.
//!
//! As Docker (`daemon/server/router/distribution`): the manifest the name resolves to (an index or one image's
//! manifest) is fetched, its digest, size and media type are the descriptor, and its platforms are the index's
//! entries, or the platform the image's config names. Nothing is stored and the VM is not woken.

use std::io::Read;

use doze_containers_proto::{ErrorCode, Fault};
use doze_dockerapi::body::RegistryAuth;
use doze_fs::fs::Fs;
use doze_oci::{Digest, HttpResponse, Reference, Verifier};
use serde_json::{Map, Value, json};

use super::push::refused;
use super::{Engine, fault};
use crate::remote::Session;

/// The manifest kinds asked for, as a pull asks.
const ACCEPT: &str = "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, \
                      application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json";

/// The most redirects a blob is followed through.
const MAX_REDIRECTS: usize = 5;

/// The keys of an OCI platform, in Docker's order; all but the first two are left out when empty.
const PLATFORM_KEYS: [&str; 5] = ["architecture", "os", "os.version", "os.features", "variant"];

/// The digest of the manifest `bytes` a registry answered for `reference`: the pinned one, once the bytes are
/// found to match it, else their own. A pin is checked with its own algorithm, as a pull checks it: a `sha512`
/// pin is a pin too.
fn digest_of(reference: &Reference, bytes: &[u8], name: &str) -> Result<Digest, Fault> {
    let Some(pinned) = reference.digest() else {
        return Ok(Digest::of(bytes));
    };
    let mut hasher = Verifier::new(pinned.algorithm());
    hasher.update(bytes);
    if hasher.finish() != *pinned {
        return Err(fault(
            ErrorCode::Registry,
            format!("the registry's manifest for {name} does not match its digest"),
        ));
    }
    Ok(pinned.clone())
}

impl<F: Fs> Engine<F> {
    /// Docker's `DistributionInspect` of `name` at its registry, asked with `login`.
    ///
    /// # Errors
    /// `invalid` for a name that is not a reference, `not-found` for a manifest the registry does not have,
    /// `registry` for any other refusal, in the registry's or the session's words.
    pub fn distribution(&self, name: &str, login: &RegistryAuth) -> Result<Value, Fault> {
        if is_image_id(name) {
            // Docker's words: an image id names no repository to ask
            return Err(fault(
                ErrorCode::Internal,
                "no manifest found for full image ID",
            ));
        }
        let reference: Reference = name
            .parse()
            .map_err(|_| fault(ErrorCode::Invalid, "invalid reference format"))?;
        let session = Session::new(self.wire(), reference.endpoint_host(), login.clone());
        let base = format!("{}/v2/{}", session.origin(), reference.repository());
        let url = format!("{base}/manifests/{}", reference.manifest_id());
        let headers = [("Accept".to_owned(), ACCEPT.to_owned())];
        let mut response = session
            .send("GET", &url, &headers, None)
            .map_err(|e| session.fault(&e))?;
        match response.status {
            200 => {}
            404 => {
                return Err(fault(
                    ErrorCode::NotFound,
                    format!("no such manifest: {}", reference.familiar()),
                ));
            }
            _ => return Err(refused("the manifest", &mut response)),
        }
        let media_type = content_type(&response);
        let bytes = read_capped(&mut response, doze_oci::MAX_MANIFEST_BYTES)?;
        let digest = digest_of(&reference, &bytes, name)?;
        let manifest: Value = serde_json::from_slice(&bytes).map_err(|e| {
            fault(
                ErrorCode::Registry,
                format!("the registry's manifest is not JSON: {e}"),
            )
        })?;
        let media_type = media_type.or_else(|| {
            manifest
                .get("mediaType")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        let platforms = if let Some(entries) = manifest.get("manifests").and_then(Value::as_array) {
            entries
                .iter()
                .map(|m| platform(m.get("platform").unwrap_or(&Value::Null)))
                .collect()
        } else {
            self.config_platform(&session, &base, &manifest)
                .into_iter()
                .collect::<Vec<_>>()
        };
        Ok(json!({
            "Descriptor": {
                "mediaType": media_type.unwrap_or_default(),
                "digest": digest.to_string(),
                "size": bytes.len(),
            },
            // Go writes a list it never filled as null
            "Platforms": if platforms.is_empty() { Value::Null } else { Value::Array(platforms) },
        }))
    }

    /// The platform one image's config names, if it can be fetched and names one (Docker leaves it out otherwise).
    fn config_platform(
        &self,
        session: &Session<'_>,
        base: &str,
        manifest: &Value,
    ) -> Option<Value> {
        let digest = manifest.pointer("/config/digest")?.as_str()?;
        let mut url = format!("{base}/blobs/{digest}");
        for _ in 0..=MAX_REDIRECTS {
            let mut response = session.send("GET", &url, &[], None).ok()?;
            if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
                url = redirected(&url, response.header("location")?)?;
                continue;
            }
            if response.status != 200 {
                return None;
            }
            let bytes = read_capped(&mut response, doze_oci::MAX_CONFIG_BYTES).ok()?;
            let config: Value = serde_json::from_slice(&bytes).ok()?;
            let os = config.get("os").and_then(Value::as_str).unwrap_or_default();
            let arch = config
                .get("architecture")
                .and_then(Value::as_str)
                .unwrap_or_default();
            return (!os.is_empty() || !arch.is_empty()).then(|| platform(&config));
        }
        None
    }
}

/// An OCI platform out of an index entry's `platform` or an image config, with Docker's keys only.
fn platform(from: &Value) -> Value {
    let mut out = Map::new();
    for (i, key) in PLATFORM_KEYS.iter().enumerate() {
        let value = from.get(*key).cloned().unwrap_or(Value::Null);
        let empty = match &value {
            Value::Null => true,
            Value::String(s) => s.is_empty(),
            Value::Array(a) => a.is_empty(),
            _ => false,
        };
        if i < 2 {
            out.insert(
                (*key).to_owned(),
                if value.is_null() { json!("") } else { value },
            );
        } else if !empty {
            out.insert((*key).to_owned(), value);
        }
    }
    Value::Object(out)
}

/// A 64-digit hex id, with or without `sha256:`: an image id, not a name.
fn is_image_id(name: &str) -> bool {
    let hex = name.strip_prefix("sha256:").unwrap_or(name);
    hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The response's media type, without parameters.
fn content_type(response: &HttpResponse) -> Option<String> {
    response
        .header("content-type")
        .map(|c| c.split(';').next().unwrap_or(c).trim().to_owned())
        .filter(|c| !c.is_empty() && c != "application/json" && c != "application/octet-stream")
}

fn read_capped(response: &mut HttpResponse, max: u64) -> Result<Vec<u8>, Fault> {
    let mut bytes = Vec::new();
    (&mut response.body)
        .take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| {
            fault(
                ErrorCode::Registry,
                format!("reading from the registry: {e}"),
            )
        })?;
    if bytes.len() as u64 > max {
        return Err(fault(
            ErrorCode::Registry,
            format!("the registry's answer is larger than {max} bytes"),
        ));
    }
    Ok(bytes)
}

/// Where a redirect from `url` goes; never from HTTPS to plain HTTP.
fn redirected(url: &str, location: &str) -> Option<String> {
    let next = if location.starts_with("https://") || location.starts_with("http://") {
        location.to_owned()
    } else if location.starts_with('/') && !location.starts_with("//") {
        format!("{}{location}", crate::remote::origin(url))
    } else {
        return None;
    };
    (!(url.starts_with("https://") && next.starts_with("http://"))).then_some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platforms_keep_dockers_keys_only() {
        let p = platform(
            &json!({"architecture":"arm64","os":"linux","variant":"v8","os.features":[],"x":1}),
        );
        assert_eq!(
            p,
            json!({"architecture":"arm64","os":"linux","variant":"v8"})
        );
        assert_eq!(platform(&Value::Null), json!({"architecture":"","os":""}));
    }

    #[test]
    fn ids_and_redirects() {
        assert!(is_image_id(&"a".repeat(64)));
        assert!(is_image_id(&format!("sha256:{}", "0".repeat(64))));
        assert!(!is_image_id("alpine"));
        assert_eq!(
            redirected("https://r.test/v2/a/blobs/x", "/b").as_deref(),
            Some("https://r.test/b")
        );
        assert_eq!(redirected("https://r.test/v2/a", "http://cdn.test/b"), None);
        assert_eq!(redirected("https://r.test/v2/a", "b"), None);
    }
}
