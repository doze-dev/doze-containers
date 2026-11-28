//! Blobs: download (whole or a range), existence, and removal from a repository.

use doze_fs::fs::{Fs, FsFile};
use doze_oci::Digest;

use crate::error::{ApiError, ErrorCode};
use crate::http::{BlobReader, Body, Method, Response};
use crate::range::{ByteRange, byte_range};
use crate::registry::{Ctx, Registry, Reply};

/// Reads the digest of a path or a query, or refuses with `DIGEST_INVALID`.
pub(crate) fn digest_of(text: &str) -> Result<Digest, ApiError> {
    text.parse().map_err(|_| {
        ApiError::digest_invalid("not a valid digest")
            .detail(serde_json::json!({"digest": crate::error::clip(text)}))
    })
}

impl<F: Fs> Registry<F> {
    /// Whether the repository links the blob and the store has it; its size if so.
    pub(crate) fn linked_blob(&self, name: &str, digest: &Digest) -> Result<Option<u64>, ApiError> {
        if self.repos.blob_link(name, digest)?.is_none() {
            return Ok(None);
        }
        Ok(self.blobs.size(digest)?)
    }

    /// `GET` and `HEAD /v2/<name>/blobs/<digest>`.
    pub(crate) fn blob_get(&self, name: &str, digest: &str, ctx: &Ctx<'_>) -> Reply<F> {
        let digest = digest_of(digest)?;
        let unknown = || ApiError::blob_unknown(&digest.to_string());
        let link = self.repos.blob_link(name, &digest)?.ok_or_else(unknown)?;
        let file = match self.blobs.open_blob(&digest) {
            Ok(file) => file,
            Err(doze_oci::Error::NotFound(_)) => return Err(unknown()),
            Err(e) => return Err(e.into()),
        };
        let size = file.size()?;
        if ctx.method == Method::Head {
            self.renew_blob(name, &digest, link.linked_ms);
        }
        let range = match ctx.method {
            Method::Get => byte_range(ctx.headers.get("Range"), size),
            _ => ByteRange::Full,
        };
        let (status, start, len) = match range {
            ByteRange::Full => (200, 0, size),
            ByteRange::Partial { start, len } => (206, start, len),
            ByteRange::Unsatisfiable => {
                let why = format!("the blob is {size} bytes");
                let refused = ApiError::new(416, ErrorCode::RangeInvalid, why);
                return Err(refused.header("Content-Range", format!("bytes */{size}")));
            }
        };
        let mut response = Response::empty(status)
            .with("Content-Type", "application/octet-stream")
            .with("Content-Length", len.to_string())
            .with("Docker-Content-Digest", digest.to_string())
            .with("Accept-Ranges", "bytes");
        if status == 206 {
            let last = start.saturating_add(len).saturating_sub(1);
            response = response.with("Content-Range", format!("bytes {start}-{last}/{size}"));
        }
        response.body = Body::Blob(BlobReader::new(file, start, len));
        Ok(response)
    }

    /// A client that asks whether a blob is here is about to push a manifest that names it, so a link that is past
    /// half its grace is made young again and garbage collection leaves the blob alone for at least that long.
    fn renew_blob(&self, name: &str, digest: &Digest, linked_ms: i64) {
        let now = self.now();
        if now.saturating_sub(linked_ms) >= self.config.gc_grace_ms / 2 {
            let _meta = self.lock();
            if let Ok(Some(_)) = self.repos.blob_link(name, digest) {
                let _ = self.repos.link_blob(name, digest, now);
            }
        }
    }

    /// `DELETE /v2/<name>/blobs/<digest>`: the repository stops serving the blob. The bytes stay until garbage
    /// collection finds that no repository links them.
    pub(crate) fn blob_delete(&self, name: &str, digest: &str) -> Reply<F> {
        let digest = digest_of(digest)?;
        let _meta = self.lock();
        if !self.repos.unlink_blob(name, &digest)? {
            return Err(ApiError::blob_unknown(&digest.to_string()));
        }
        Ok(Response::empty(202))
    }
}
