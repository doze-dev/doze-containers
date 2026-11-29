//! `docker push`: an image the engine has, sent to a registry. No credentials: this is for registries on this
//! machine (the engine's own, a `registry` container on a published port). A blob the registry says it has is not
//! sent, which is all of them when the registry is the engine's own.

use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_oci::{Digest, Reference};

use super::convert::FromStart;
use super::{Engine, fault, host};
use crate::transport::Upload;

/// A step of a push, for the client's progress lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushEvent {
    /// The registry had the blob already.
    Exists(Digest),
    /// The blob was sent.
    Pushed(Digest),
    /// The manifest was accepted under this digest, with this many bytes.
    Manifest(Digest, u64),
}

fn refused(what: &str, status: u16, said: &str) -> Fault {
    fault(
        ErrorCode::Registry,
        format!("the registry refused {what}: {status} {said}"),
    )
}

impl<F: Fs> Engine<F> {
    /// The daemon's way out for pushes.
    pub fn set_upload(&self, upload: Box<dyn Upload + Send + Sync>) {
        let _ = self.upload.set(upload);
    }

    /// Pushes the image `name` (a reference whose registry is where it goes) for this platform.
    ///
    /// # Errors
    /// `not-found` for an image that is not here; `registry` for whatever the registry refuses; `unsupported`
    /// when the engine was given no way to send.
    pub fn push(&self, name: &str, progress: &mut dyn FnMut(PushEvent)) -> Result<Digest, Fault> {
        let image = self.image(name)?;
        let reference: Reference = name
            .parse()
            .map_err(|_| fault(ErrorCode::Invalid, "invalid reference format"))?;
        let upload = self.upload.get().ok_or_else(|| {
            fault(
                ErrorCode::Unsupported,
                "this engine was built without a way to push",
            )
        })?;
        let registry = reference.endpoint_host();
        let local = registry
            .split(':')
            .next()
            .is_some_and(|h| matches!(h, "localhost" | "127.0.0.1"));
        let base = format!(
            "{}://{registry}/v2/{}",
            if local { "http" } else { "https" },
            reference.repository()
        );
        let transport = |e: doze_oci::Error| fault(ErrorCode::Registry, e.to_string());
        let scheme = if local { "http" } else { "https" };
        for blob in image.layers.iter().map(|l| &l.blob).chain([&image.config]) {
            progress(self.push_blob(
                upload.as_ref(),
                &base,
                &format!("{scheme}://{registry}"),
                blob,
            )?);
        }
        let manifest = self.blob(&image.digest)?;
        let kind = serde_json::from_slice::<serde_json::Value>(&manifest)
            .ok()
            .and_then(|m| {
                m.get("mediaType")
                    .and_then(|t| t.as_str().map(str::to_owned))
            });
        let kind = kind.unwrap_or_else(|| doze_oci::OCI_MANIFEST.to_owned());
        let tag = reference.tag().unwrap_or("latest");
        let (status, said) = upload
            .put(
                &format!("{base}/manifests/{tag}"),
                &kind,
                &mut manifest.as_slice(),
                manifest.len() as u64,
            )
            .map_err(transport)?;
        if status != 201 {
            return Err(refused("the manifest", status, &said));
        }
        progress(PushEvent::Manifest(
            image.digest.clone(),
            manifest.len() as u64,
        ));
        Ok(image.digest)
    }

    /// One blob: asked after, and sent only if the registry does not have it.
    fn push_blob(
        &self,
        upload: &(dyn Upload + Send + Sync),
        base: &str,
        origin: &str,
        blob: &Digest,
    ) -> Result<PushEvent, Fault> {
        let transport = |e: doze_oci::Error| fault(ErrorCode::Registry, e.to_string());
        if upload
            .head(&format!("{base}/blobs/{blob}"))
            .map_err(transport)?
            == 200
        {
            return Ok(PushEvent::Exists(blob.clone()));
        }
        let (status, location) = upload
            .post(&format!("{base}/blobs/uploads/"))
            .map_err(transport)?;
        let location = location
            .filter(|_| status == 202)
            .ok_or_else(|| refused("an upload", status, ""))?;
        let to = if location.starts_with("http") {
            location
        } else {
            format!("{origin}{location}")
        };
        let to = format!(
            "{to}{}digest={blob}",
            if to.contains('?') { '&' } else { '?' }
        );
        let file = self.blobs().open_blob(blob).map_err(host)?;
        let len = self.blobs().size(blob).map_err(host)?.unwrap_or(0);
        let (status, said) = upload
            .put(
                &to,
                "application/octet-stream",
                &mut FromStart { file, at: 0 },
                len,
            )
            .map_err(transport)?;
        if status != 201 {
            return Err(refused("a blob", status, &said));
        }
        Ok(PushEvent::Pushed(blob.clone()))
    }
}
