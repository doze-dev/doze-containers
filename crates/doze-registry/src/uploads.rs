//! Pushing a blob: in one request, in chunks through an upload session, or by mounting it from another repository.

use doze_fs::fs::Fs;
use doze_oci::Digest;

use crate::blobs::digest_of;
use crate::error::{ApiError, ErrorCode};
use crate::http::Response;
use crate::range::{chunk_range, upload_range};
use crate::registry::{Ctx, Registry, Reply};
use crate::session::{AppendError, Held, Session, expired};

impl<F: Fs> Registry<F> {
    /// `POST /v2/<name>/blobs/uploads/`: a mount, a whole blob, or the start of a session.
    pub(crate) fn upload_start(&self, name: &str, ctx: &mut Ctx<'_>) -> Reply<F> {
        self.ensure_repo(name)?;
        if let Some(mount) = ctx.query.get("mount") {
            let digest = digest_of(mount)?;
            if self.mount(name, &digest, ctx.query.get("from"))? {
                return Ok(created(name, &digest));
            }
        } else if let Some(digest) = ctx.query.get("digest") {
            let digest = digest_of(digest)?;
            return self.upload_whole(name, &digest, ctx);
        }
        let _meta = self.lock();
        let now = self.now();
        self.sessions.purge(now, self.config.session_max_age_ms)?;
        if self.sessions.count()? >= self.config.max_sessions {
            let why = format!(
                "{} uploads are already in progress",
                self.config.max_sessions
            );
            return Err(ApiError::new(429, ErrorCode::TooManyRequests, why));
        }
        let session = self.sessions.create(name, now)?;
        Ok(progress(202, name, &session))
    }

    /// Links a blob that the repository `from` already serves; `false` if it does not. With no `from` nothing is
    /// mounted: the registry does not go looking through repositories for a blob (the conformance suite calls that
    /// "automatic content discovery", and expects a 202 from a registry that does not do it, even when the blob is
    /// already in the target repository).
    fn mount(&self, name: &str, digest: &Digest, from: Option<&str>) -> Result<bool, ApiError> {
        let Some(from) = from.filter(|from| doze_oci::Reference::is_valid_repository(from)) else {
            return Ok(false);
        };
        let _meta = self.lock();
        if self.linked_blob(from, digest)?.is_none() {
            return Ok(false);
        }
        self.repos.link_blob(name, digest, self.now())?;
        Ok(true)
    }

    /// A whole blob in the body of the `POST`, streamed into the store and checked against `?digest=` as it goes.
    fn upload_whole(&self, name: &str, digest: &Digest, ctx: &mut Ctx<'_>) -> Reply<F> {
        let max = self.config.max_upload_bytes;
        if ctx.content_length().is_some_and(|len| len > max) {
            return Err(ApiError::too_large("the blob", max));
        }
        match self.blobs.put_from(&mut *ctx.body, Some(digest), Some(max)) {
            Ok(_) => {}
            Err(doze_oci::Error::DigestMismatch { actual, .. }) => {
                return Err(mismatch(digest, &actual));
            }
            Err(doze_oci::Error::TooLarge { .. }) => {
                return Err(ApiError::too_large("the blob", max));
            }
            Err(e) => return Err(e.into()),
        }
        let _meta = self.lock();
        if self.blobs.size(digest)?.is_none() {
            let why = "the blob was collected as garbage while it was being stored; push it again";
            return Err(ApiError::new(500, ErrorCode::Unknown, why));
        }
        self.repos.link_blob(name, digest, self.now())?;
        Ok(created(name, digest))
    }

    /// Finds a session of this repository and holds it for the request.
    fn session(&self, name: &str, id: &str) -> Result<(Session, Held<'_>), ApiError> {
        let held = self.sessions.hold(id).ok_or_else(|| {
            ApiError::new(
                409,
                ErrorCode::BlobUploadInvalid,
                "another request is using this upload",
            )
        })?;
        let session = self.sessions.load(id)?.filter(|s| s.repo == name);
        let session = session.ok_or_else(ApiError::upload_unknown)?;
        if expired(&session, self.now(), self.config.session_max_age_ms) {
            self.sessions.remove(id)?;
            return Err(ApiError::upload_unknown());
        }
        Ok((session, held))
    }

    /// Appends the request's body to a session. A `Content-Range` must start where the upload stands; it and a
    /// `Content-Length` say how long the body must be.
    fn append(&self, name: &str, session: &mut Session, ctx: &mut Ctx<'_>) -> Result<(), ApiError> {
        let mut expect = ctx.content_length();
        if let Some(header) = ctx.headers.get("Content-Range") {
            let (start, end) = chunk_range(header).ok_or_else(|| {
                ApiError::new(
                    400,
                    ErrorCode::BlobUploadInvalid,
                    "Content-Range is not <start>-<end>",
                )
            })?;
            if start != session.offset {
                let why = format!(
                    "the upload stands at {} and the chunk starts at {start}",
                    session.offset
                );
                return Err(ApiError::new(416, ErrorCode::RangeInvalid, why)
                    .header("Location", location(name, session))
                    .header("Range", upload_range(session.offset))
                    .header("Docker-Upload-UUID", session.id.clone()));
            }
            let len = end - start + 1;
            if expect.is_some_and(|e| e != len) {
                let why = "Content-Length and Content-Range disagree";
                return Err(ApiError::new(400, ErrorCode::SizeInvalid, why));
            }
            expect = Some(len);
        }
        let max = self.config.max_upload_bytes;
        if expect.is_some_and(|e| e > max.saturating_sub(session.offset)) {
            return Err(ApiError::too_large("the upload", max));
        }
        let taken = self
            .sessions
            .append(session, ctx.body, expect, (max, self.now()));
        match taken {
            Ok(_) => Ok(()),
            Err(AppendError::TooLarge) => Err(ApiError::too_large("the upload", max)),
            Err(AppendError::WrongLength) => {
                let why = "the body is not as long as the request said";
                Err(ApiError::new(400, ErrorCode::SizeInvalid, why))
            }
            Err(AppendError::Body(e)) => {
                let why = format!("the body could not be read: {e}");
                Err(ApiError::new(400, ErrorCode::BlobUploadInvalid, why))
            }
            Err(AppendError::Disk(e)) => Err(e.into()),
        }
    }

    /// `PATCH /v2/<name>/blobs/uploads/<id>`: one more chunk.
    pub(crate) fn upload_chunk(&self, name: &str, id: &str, ctx: &mut Ctx<'_>) -> Reply<F> {
        let (mut session, _held) = self.session(name, id)?;
        self.append(name, &mut session, ctx)?;
        Ok(progress(202, name, &session))
    }

    /// `PUT /v2/<name>/blobs/uploads/<id>?digest=`: an optional last chunk, then the blob is checked and kept.
    pub(crate) fn upload_finish(&self, name: &str, id: &str, ctx: &mut Ctx<'_>) -> Reply<F> {
        let digest = ctx
            .query
            .get("digest")
            .ok_or_else(|| ApiError::digest_invalid("the digest parameter is missing"));
        let digest = digest_of(digest?)?;
        let (mut session, _held) = self.session(name, id)?;
        self.append(name, &mut session, ctx)?;
        match self
            .blobs
            .put_from(self.sessions.reader(&session)?, Some(&digest), None)
        {
            Ok(_) => {}
            Err(doze_oci::Error::DigestMismatch { actual, .. }) => {
                self.sessions.remove(id)?;
                return Err(mismatch(&digest, &actual));
            }
            Err(e) => return Err(e.into()),
        }
        {
            let _meta = self.lock();
            if self.blobs.size(&digest)?.is_none() {
                // A garbage collection ran between the store taking the blob and this repository linking it.
                self.blobs
                    .put_from(self.sessions.reader(&session)?, Some(&digest), None)?;
            }
            self.repos.link_blob(name, &digest, self.now())?;
        }
        // The blob is kept and linked; a session that cannot be removed now ages out.
        let _ = self.sessions.remove(id);
        Ok(created(name, &digest))
    }

    /// `GET /v2/<name>/blobs/uploads/<id>`: how far the upload has got.
    pub(crate) fn upload_status(&self, name: &str, id: &str) -> Reply<F> {
        let (session, _held) = self.session(name, id)?;
        Ok(progress(204, name, &session))
    }

    /// `DELETE /v2/<name>/blobs/uploads/<id>`: gives the upload up.
    pub(crate) fn upload_cancel(&self, name: &str, id: &str) -> Reply<F> {
        let (_session, _held) = self.session(name, id)?;
        self.sessions.remove(id)?;
        Ok(Response::empty(204))
    }
}

fn location(name: &str, session: &Session) -> String {
    format!("/v2/{name}/blobs/uploads/{}", session.id)
}

/// The answer to every step of a session: where to send the next one and what has arrived.
fn progress<B: doze_fs::fs::FsFile>(status: u16, name: &str, session: &Session) -> Response<B> {
    Response::empty(status)
        .with("Location", location(name, session))
        .with("Range", upload_range(session.offset))
        .with("Docker-Upload-UUID", session.id.clone())
}

/// The answer to a blob that is now in the repository.
fn created<B: doze_fs::fs::FsFile>(name: &str, digest: &Digest) -> Response<B> {
    Response::empty(201)
        .with("Location", format!("/v2/{name}/blobs/{digest}"))
        .with("Docker-Content-Digest", digest.to_string())
}

fn mismatch(expected: &Digest, actual: &Digest) -> ApiError {
    ApiError::digest_invalid("the content does not match the digest")
        .detail(serde_json::json!({"expected": expected.to_string(), "actual": actual.to_string()}))
}
