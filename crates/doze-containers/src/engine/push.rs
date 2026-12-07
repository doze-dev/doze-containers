//! `docker push`: an image the engine has, sent to a registry, with the login the client sent for it.
//!
//! What is sent is what the store holds, byte for byte. A pulled layer goes back as the blob the registry
//! served (the store keeps it beside its EROFS image, so its digest is the one the manifest names); a layer a
//! build or a commit made goes as the tar it was made as, uncompressed, which the manifest says and a registry
//! takes. Nothing is compressed again: that would change digests. The manifest pushed is this platform's, under
//! the tag: the engine holds one platform of an image, and never pushes an index naming manifests it lacks.
//!
//! For each blob, in order: asked after (`HEAD`), mounted from another repository of the same registry that the
//! engine knows has it (`POST ?mount=&from=`), or uploaded: in one `PUT` after a `POST`, or, when the engine
//! was told a chunk size (`--push-chunk-mb`), in `PATCH`es of that size and a closing `PUT`. Chunks are off by
//! default: without a resume they buy nothing, and some registries take only one.

mod blob;

use doze_containers_proto::{ErrorCode, Fault};
use doze_dockerapi::body::RegistryAuth;
use doze_fs::fs::Fs;
use doze_oci::{Digest, HttpResponse, Reference};
use serde::Deserialize;

use super::{Engine, fault};
use crate::remote::{Body, Session};

/// A step of a push, for the client's progress lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushEvent {
    /// The registry had the blob already.
    Exists(Digest),
    /// The registry linked the blob from another of its repositories; nothing was sent.
    Mounted(Digest, String),
    /// The blob was sent.
    Pushed(Digest),
    /// The manifest was accepted under this digest, with this many bytes.
    Manifest(Digest, u64),
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    errors: Vec<ErrorItem>,
}

#[derive(Deserialize)]
struct ErrorItem {
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
}

/// A registry's answer that is not the one wanted, in the registry's own words where it gave any.
pub(super) fn refused(what: &str, response: &mut HttpResponse) -> Fault {
    use std::io::Read;
    let mut body = Vec::new();
    let _ = (&mut response.body).take(64 * 1024).read_to_end(&mut body);
    let said = serde_json::from_slice::<ErrorBody>(&body)
        .ok()
        .and_then(|b| b.errors.into_iter().next())
        .map(|e| {
            format!(
                " {}: {}",
                e.code,
                e.message.chars().take(200).collect::<String>()
            )
        })
        .unwrap_or_default();
    fault(
        ErrorCode::Registry,
        format!("the registry refused {what}: {}{said}", response.status),
    )
}

/// One push: where it goes and through what.
pub(super) struct Push<'a> {
    pub(super) session: Session<'a>,
    /// `scheme://host/v2/<repository>`.
    pub(super) base: String,
    /// Other repositories of the same registry that hold this image's blobs, as far as the engine knows.
    pub(super) elsewhere: Vec<String>,
}

impl Push<'_> {
    /// Sends a request of this push; a refusal or a failed connection is a fault in words.
    pub(super) fn send(
        &self,
        method: &'static str,
        url: &str,
        headers: &[(String, String)],
        body: Option<Body<'_>>,
    ) -> Result<HttpResponse, Fault> {
        self.session
            .send(method, url, headers, body)
            .map_err(|e| self.session.fault(&e))
    }
}

impl<F: Fs> Engine<F> {
    /// Pushes the image `name` (a reference whose registry is where it goes) for this platform, as nobody.
    ///
    /// # Errors
    /// As [`Engine::push_as`].
    pub fn push(&self, name: &str, progress: &mut dyn FnMut(PushEvent)) -> Result<Digest, Fault> {
        self.push_as(name, &RegistryAuth::Anonymous, progress)
    }

    /// Pushes the image `name` with the login the client sent for this one push (`X-Registry-Auth`); it is
    /// used and forgotten.
    ///
    /// # Errors
    /// `not-found` for an image that is not here; `registry` for whatever the registry refuses, a login among
    /// it, in words.
    pub fn push_as(
        &self,
        name: &str,
        login: &RegistryAuth,
        progress: &mut dyn FnMut(PushEvent),
    ) -> Result<Digest, Fault> {
        let image = self.image(name)?;
        let reference: Reference = name
            .parse()
            .map_err(|_| fault(ErrorCode::Invalid, "invalid reference format"))?;
        let session = Session::new(self.wire(), reference.endpoint_host(), login.clone());
        // Where else at this registry the blobs are: the names this image has there.
        let mut elsewhere: Vec<String> = image
            .references
            .iter()
            .filter_map(|r| r.parse::<Reference>().ok())
            .filter(|r| {
                r.registry() == reference.registry() && r.repository() != reference.repository()
            })
            .map(|r| r.repository().to_owned())
            .collect();
        elsewhere.dedup();
        let push = Push {
            base: format!("{}/v2/{}", session.origin(), reference.repository()),
            session,
            elsewhere,
        };
        let mut sent: Vec<&Digest> = Vec::new();
        for blob in image.layers.iter().map(|l| &l.blob).chain([&image.config]) {
            // a layer an image has twice is sent once
            if !sent.contains(&blob) {
                progress(self.push_blob(&push, blob)?);
                sent.push(blob);
            }
        }
        let manifest = self.blob(&image.digest)?;
        let kind = serde_json::from_slice::<serde_json::Value>(&manifest)
            .ok()
            .and_then(|m| {
                m.get("mediaType")
                    .and_then(|t| t.as_str().map(str::to_owned))
            });
        let kind = kind.unwrap_or_else(|| doze_oci::OCI_MANIFEST.to_owned());
        let under = match (reference.tag(), reference.digest()) {
            (Some(tag), _) => tag.to_owned(),
            (None, Some(digest)) => digest.to_string(),
            (None, None) => "latest".to_owned(),
        };
        let mut response = push.send(
            "PUT",
            &format!("{}/manifests/{under}", push.base),
            &[("Content-Type".to_owned(), kind)],
            Some(Body::Bytes(&manifest)),
        )?;
        if response.status != 201 {
            return Err(refused("the manifest", &mut response));
        }
        progress(PushEvent::Manifest(
            image.digest.clone(),
            manifest.len() as u64,
        ));
        Ok(image.digest)
    }
}
