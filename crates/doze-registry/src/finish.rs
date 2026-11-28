//! Finishing an upload: the session's own file becomes the blob, with no second write of its bytes.
//!
//! The file is hashed where it lies (outside the metadata lock: it may be gigabytes), then, under the lock, the
//! session's `meta` records the digest it is `finishing` as, the blob store renames the file into itself, and the
//! repository links the blob. The record comes first because the rename and the link are two steps: a crash or a disk
//! error between them leaves a session with no data and a blob with no link, and `finishing` is what lets the next
//! `PUT`, or the next opening of the registry, see that the upload is in the store and only wants linking. Garbage
//! collection runs under the same lock, so it never sees the middle of this, and it keeps the `finishing` digest of
//! every session, so it does not sweep a blob that a failed finish left for a retry.

use doze_fs::fs::Fs;
use doze_oci::Digest;

use crate::blobs::digest_of;
use crate::error::{ApiError, Error, ErrorCode};
use crate::registry::{Ctx, Registry, Reply};
use crate::session::Session;
use crate::uploads::{created, mismatch};

impl<F: Fs> Registry<F> {
    /// `PUT /v2/<name>/blobs/uploads/<id>?digest=`: an optional last chunk, then the blob is checked and kept.
    pub(crate) fn upload_finish(&self, name: &str, id: &str, ctx: &mut Ctx<'_>) -> Reply<F> {
        let digest = ctx
            .query
            .get("digest")
            .ok_or_else(|| ApiError::digest_invalid("the digest parameter is missing"));
        let digest = digest_of(digest?)?;
        let (mut session, _held) = self.session(name, id)?;
        if !self.sessions.has_data(&session)? {
            return self.finish_again(name, &session, &digest);
        }
        self.append(name, &mut session, ctx)?;
        // A chunk that failed may have left bytes past the acknowledged offset; the blob is exactly the upload.
        if !self.sessions.trim(&session)? {
            let why = "the upload's file is shorter than what was acknowledged";
            return Err(ApiError::new(500, ErrorCode::Unknown, why));
        }
        let path = self.sessions.data_path(&session);
        let staged = match self.blobs.check_staged(&path, Some(&digest)) {
            Ok(staged) => staged,
            Err(doze_oci::Error::DigestMismatch { actual, .. }) => {
                self.sessions.remove(id)?;
                return Err(mismatch(&digest, &actual));
            }
            Err(e) => return Err(e.into()),
        };
        {
            let _meta = self.lock();
            self.sessions
                .set_finishing(&mut session, Some(digest.clone()))?;
            self.blobs.adopt(staged)?;
            self.repos.link_blob(name, &digest, self.now())?;
        }
        // The blob is kept and linked; a session that cannot be removed now ages out.
        let _ = self.sessions.remove(id);
        Ok(created(name, &digest))
    }

    /// A finish of a session whose file is gone: an earlier finish moved it into the store and then failed. If the
    /// store has what the session was finishing as, the upload is linked now; the request's body is not needed.
    fn finish_again(&self, name: &str, session: &Session, digest: &Digest) -> Reply<F> {
        let finished = {
            let _meta = self.lock();
            let stored = match &session.finishing {
                Some(finishing) if self.blobs.size(finishing)? == Some(session.offset) => {
                    Some(finishing)
                }
                _ => None,
            };
            if let Some(finishing) = stored.filter(|finishing| *finishing == digest) {
                self.settle(name, finishing)?;
            }
            stored
        };
        self.sessions.remove(&session.id)?;
        match finished {
            Some(finishing) if finishing == digest => Ok(created(name, digest)),
            Some(finishing) => Err(mismatch(digest, finishing)),
            None => Err(ApiError::upload_unknown()),
        }
    }

    /// Links a blob that a finish moved into the store. The store's directory is flushed first: the finish that moved
    /// the file may have failed before it could, and a link must not outlive its blob.
    fn settle(&self, name: &str, digest: &Digest) -> Result<(), ApiError> {
        if let Some(dir) = self.blobs.path(digest).parent() {
            self.fs.sync_dir(dir)?;
        }
        Ok(self.repos.link_blob(name, digest, self.now())?)
    }

    /// Settles, when the registry opens, every session a crash caught in the middle of a finish: the blob is in the
    /// store, so it is linked and the session removed; or the file never moved, so the session is an upload in
    /// progress again; or neither is there, and the session is dropped.
    pub(crate) fn settle_finishing(&self) -> Result<(), Error> {
        for mut session in self.sessions.all()? {
            let Some(finishing) = session.finishing.clone() else {
                continue;
            };
            if self.blobs.size(&finishing)? == Some(session.offset) {
                self.repos.create(&session.repo)?;
                if let Some(dir) = self.blobs.path(&finishing).parent() {
                    self.fs.sync_dir(dir)?;
                }
                self.repos
                    .link_blob(&session.repo, &finishing, self.now())?;
                self.sessions.remove(&session.id)?;
            } else if self.sessions.trim(&session)? {
                self.sessions.set_finishing(&mut session, None)?;
            } else {
                self.sessions.remove(&session.id)?;
            }
        }
        Ok(())
    }
}
