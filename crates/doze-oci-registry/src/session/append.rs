//! Taking a chunk of an upload: appended to `data`, flushed, and only then acknowledged in `meta`.

use std::io::{self, Read};

use doze_fs::fs::{Fs, FsFile};

use super::{Session, Sessions};

const CHUNK: usize = 64 * 1024;

/// Why a chunk was not taken.
#[derive(Debug)]
pub(crate) enum AppendError {
    /// The upload would be larger than the limit.
    TooLarge,
    /// The body was not as long as the request said.
    WrongLength,
    /// The body could not be read to its end.
    Body(io::Error),
    /// The disk refused.
    Disk(io::Error),
}

impl<F: Fs> Sessions<F> {
    /// Appends all of `body` to the session and acknowledges it by moving `offset`; returns how many bytes that was.
    /// With `expect`, a body of any other length is refused. When the body is refused the session is as it was; when
    /// the disk refuses, the session stands where its `meta` on disk says, which a status request reports.
    pub(crate) fn append(
        &self,
        session: &mut Session,
        body: &mut dyn Read,
        expect: Option<u64>,
        limits: (u64, i64),
    ) -> Result<u64, AppendError> {
        let (max_total, now_ms) = limits;
        let file = self
            .fs
            .open_existing(&self.data_path(session))
            .map_err(AppendError::Disk)?;
        let room = max_total.saturating_sub(session.offset);
        let written = copy(body, &file, session.offset, room)
            .and_then(|n| {
                if expect.is_some_and(|e| e != n) {
                    Err(AppendError::WrongLength)
                } else {
                    Ok(n)
                }
            })
            .and_then(|n| {
                if n > 0 {
                    file.sync_data().map_err(AppendError::Disk)?;
                }
                Ok(n)
            });
        let n = match written {
            Ok(0) => return Ok(0),
            Ok(n) => n,
            Err(e) => {
                let _ = file.set_len(session.offset);
                return Err(e);
            }
        };
        // From here the bytes are on disk and are left there. If `meta` cannot be written, the disk holds the old
        // offset or the new one (the rename may have happened before the failure), and either is true of `data`:
        // bytes past the offset are never read and are written over by the next chunk.
        let moved = Session {
            offset: session.offset.saturating_add(n),
            touched_ms: now_ms,
            ..session.clone()
        };
        self.write_meta(&moved).map_err(AppendError::Disk)?;
        *session = moved;
        Ok(n)
    }
}

/// Copies `body` to `file` from `pos`, refusing as soon as it is longer than `room`.
fn copy(body: &mut dyn Read, file: &impl FsFile, pos: u64, room: u64) -> Result<u64, AppendError> {
    let mut buf = vec![0; CHUNK];
    let mut written = 0u64;
    loop {
        let got = match body.read(&mut buf) {
            Ok(0) => return Ok(written),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(AppendError::Body(e)),
        };
        let end = written.saturating_add(got as u64);
        if end > room {
            return Err(AppendError::TooLarge);
        }
        let chunk = buf.get(..got).unwrap_or_default();
        file.write_all_at(chunk, pos.saturating_add(written))
            .map_err(AppendError::Disk)?;
        written = end;
    }
}
