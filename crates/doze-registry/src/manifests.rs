//! Manifests: push with validation, pull by tag or digest, and removal.

use std::io::Read;

use doze_fs::fs::Fs;
use doze_oci::{Digest, MAX_MANIFEST_BYTES, Verifier};
use serde_json::json;

use crate::blobs::digest_of;
use crate::doc::{self, OCI_INDEX, OCI_MANIFEST, Refs};
use crate::error::{ApiError, ErrorCode};
use crate::http::{Headers, Method, Response};
use crate::layout::ManifestLink;
use crate::name::valid_tag;
use crate::registry::{Ctx, Registry, Reply};

/// What comes after `/manifests/`.
enum Reference {
    Tag(String),
    Digest(Digest),
}

/// Reads a reference: anything with a colon must be a digest, anything else a tag.
fn reference(text: &str) -> Result<Reference, ApiError> {
    if text.contains(':') {
        return digest_of(text).map(Reference::Digest);
    }
    if !valid_tag(text) {
        let detail = json!({"reference": crate::error::clip(text)});
        return Err(ApiError::manifest_invalid("not a valid tag or digest").detail(detail));
    }
    Ok(Reference::Tag(text.to_owned()))
}

/// Reads a manifest's body, refusing one that is over the limit without reading the rest of it.
fn read_manifest(body: &mut dyn Read) -> Result<Vec<u8>, ApiError> {
    let mut bytes = Vec::new();
    let read = body.take(MAX_MANIFEST_BYTES + 1).read_to_end(&mut bytes);
    if let Err(e) = read {
        let why = format!("the body could not be read: {e}");
        return Err(ApiError::manifest_invalid(why));
    }
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        let why = format!("a manifest is at most {MAX_MANIFEST_BYTES} bytes");
        return Err(ApiError::new(413, ErrorCode::ManifestInvalid, why));
    }
    Ok(bytes)
}

/// Whether the request's `Accept` lets `media_type` be served. No `Accept` at all accepts anything.
fn accepts(headers: &Headers, media_type: &str) -> bool {
    let mut any = false;
    for value in headers.get_all("Accept") {
        for item in value.split(',') {
            any = true;
            let item = item.split(';').next().unwrap_or_default().trim();
            let family = item.strip_suffix("/*");
            if item == media_type
                || item == "*/*"
                || family.is_some_and(|f| media_type.split('/').next() == Some(f))
            {
                return true;
            }
        }
    }
    !any
}

impl<F: Fs> Registry<F> {
    /// `PUT /v2/<name>/manifests/<reference>`.
    pub(crate) fn manifest_put(&self, name: &str, text: &str, ctx: &mut Ctx<'_>) -> Reply<F> {
        let reference = reference(text)?;
        self.ensure_repo(name)?;
        let bytes = read_manifest(ctx.body)?;
        let refs = doc::check(&bytes, ctx.headers.get("Content-Type"))
            .map_err(ApiError::manifest_invalid)?;
        let digest = match &reference {
            Reference::Tag(_) => Digest::of(&bytes),
            Reference::Digest(claimed) => {
                let mut verifier = Verifier::new(claimed.algorithm());
                verifier.update(&bytes);
                let actual = verifier.finish();
                if actual != *claimed {
                    let detail =
                        json!({"expected": claimed.to_string(), "actual": actual.to_string()});
                    return Err(
                        ApiError::digest_invalid("the manifest does not match the digest")
                            .detail(detail),
                    );
                }
                actual
            }
        };
        let _meta = self.lock();
        self.check_references(name, &refs)?;
        self.blobs.put_from(bytes.as_slice(), Some(&digest), None)?;
        let link = ManifestLink {
            media_type: refs.media_type,
            pushed_ms: self.now(),
            subject: refs.subject.clone(),
            artifact_type: refs.artifact_type,
        };
        self.repos.link_manifest(name, &digest, &link)?;
        if let Reference::Tag(tag) = &reference {
            self.repos.set_tag(name, tag, &digest)?;
        }
        let mut response = Response::empty(201)
            .with("Location", format!("/v2/{name}/manifests/{digest}"))
            .with("Docker-Content-Digest", digest.to_string());
        if let Some(subject) = refs.subject {
            response = response.with("OCI-Subject", subject.to_string());
        }
        Ok(response)
    }

    /// Everything a manifest needs must be in this repository already: its config and layers as blobs, an index's
    /// entries as manifests. A `subject` is the exception; it may be pushed later.
    fn check_references(&self, name: &str, refs: &Refs) -> Result<(), ApiError> {
        let mut missing = Vec::new();
        for blob in &refs.blobs {
            if self.linked_blob(name, blob)?.is_none() {
                missing.push(blob.to_string());
            }
        }
        for child in &refs.children {
            if self.repos.manifest_link(name, child)?.is_none() {
                missing.push(child.to_string());
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        let why = "the manifest refers to content this repository does not hold";
        Err(ApiError::new(400, ErrorCode::ManifestBlobUnknown, why)
            .detail(json!({"missing": missing})))
    }

    /// The digest a reference names in this repository and the link that says the repository holds it.
    fn resolve(&self, name: &str, text: &str) -> Result<(Digest, ManifestLink, bool), ApiError> {
        let unknown = || ApiError::manifest_unknown(text);
        let (digest, by_digest) =
            match reference(text).map_err(|e| if text.contains(':') { e } else { unknown() })? {
                Reference::Digest(digest) => (digest, true),
                Reference::Tag(tag) => match self.repos.tag(name, &tag)? {
                    Some(digest) => (digest, false),
                    None if self.repos.exists(name)? => return Err(unknown()),
                    None => return Err(ApiError::name_unknown(name)),
                },
            };
        let link = self
            .repos
            .manifest_link(name, &digest)?
            .ok_or_else(unknown)?;
        Ok((digest, link, by_digest))
    }

    /// `GET` and `HEAD /v2/<name>/manifests/<reference>`.
    pub(crate) fn manifest_get(&self, name: &str, text: &str, ctx: &Ctx<'_>) -> Reply<F> {
        let (digest, link, by_digest) = self.resolve(name, text)?;
        if !accepts(ctx.headers, &link.media_type) {
            return Err(not_acceptable(text, &link.media_type));
        }
        let bytes = match self.blobs.read(&digest, MAX_MANIFEST_BYTES) {
            Ok(bytes) => bytes,
            Err(doze_oci::Error::NotFound(_)) => return Err(ApiError::manifest_unknown(text)),
            Err(e) => return Err(e.into()),
        };
        if ctx.method == Method::Head && by_digest {
            self.renew_manifest(name, &digest, &link);
        }
        Ok(Response::bytes(200, &link.media_type, bytes)
            .with("Docker-Content-Digest", digest.to_string()))
    }

    /// As for a blob: a client that asks after a manifest by digest is about to push an index that names it.
    fn renew_manifest(&self, name: &str, digest: &Digest, link: &ManifestLink) {
        let now = self.now();
        if now.saturating_sub(link.pushed_ms) >= self.config.gc_grace_ms / 2 {
            let _meta = self.lock();
            if let Ok(Some(mut current)) = self.repos.manifest_link(name, digest) {
                current.pushed_ms = now;
                let _ = self.repos.link_manifest(name, digest, &current);
            }
        }
    }

    /// `DELETE /v2/<name>/manifests/<reference>`. By tag, the tag goes and the manifest stays. By digest, the manifest
    /// goes and so does every tag that pointed at it (first, so that no tag is ever left pointing at nothing). The
    /// blobs stay until garbage collection.
    pub(crate) fn manifest_delete(&self, name: &str, text: &str) -> Reply<F> {
        let unknown = || ApiError::manifest_unknown(text);
        let _meta = self.lock();
        match reference(text).map_err(|e| if text.contains(':') { e } else { unknown() })? {
            Reference::Tag(tag) => {
                if !self.repos.remove_tag(name, &tag)? {
                    return Err(unknown());
                }
            }
            Reference::Digest(digest) => {
                if self.repos.manifest_link(name, &digest)?.is_none() {
                    return Err(unknown());
                }
                for (tag, target) in self.repos.tags(name)? {
                    if target == digest {
                        self.repos.remove_tag(name, &tag)?;
                    }
                }
                self.repos.unlink_manifest(name, &digest)?;
            }
        }
        Ok(Response::empty(202))
    }
}

/// The refusal when the stored manifest is of a type the client did not ask for. The reference registry answers 404
/// `MANIFEST_UNKNOWN` for an OCI manifest a client cannot take, and this registry does the same; for the Docker types
/// it would convert to the old schema 1, which this registry does not have, so that is a plain 406.
fn not_acceptable(reference: &str, media_type: &str) -> ApiError {
    let why = format!("the manifest is {media_type}, which the Accept header does not allow");
    let status = if matches!(media_type, OCI_MANIFEST | OCI_INDEX) {
        404
    } else {
        406
    };
    ApiError::new(status, ErrorCode::ManifestUnknown, why)
        .detail(json!({"reference": crate::error::clip(reference)}))
}
