//! Upload sessions: blobs on their way in, kept on disk so that a client can carry on after the registry restarts.
//!
//! ```text
//! <root>/uploads/<uuid>/data   the bytes received so far
//! <root>/uploads/<uuid>/meta   {"repo","touchedMs","offset","finishing"?}, written whole and renamed into place
//! ```
//!
//! A chunk is appended to `data`, `data` is flushed, and only then is `meta` rewritten with the new offset; the chunk is
//! acknowledged after that. So `offset` never says more than is on disk. Opening the registry cuts `data` back to
//! `offset` (a chunk that was arriving when the process died was never acknowledged) and removes a session whose
//! `data` is shorter than its `offset` or whose `meta` is missing. A client that asks for the upload's status after
//! any crash gets an offset whose bytes are all there.
//!
//! **Finishing.** A finished upload is not copied into the blob store: its `data` file is hashed where it lies and
//! renamed into the store. Between that rename and the repository's link there is a moment when the session has no
//! data and the repository has no blob, so the intent is written down first: `meta` gains `"finishing": <digest>`
//! before the file moves. A session with `finishing` set is then settled by whoever meets it next. A repeated `PUT`
//! whose data is gone finds the blob in the store and links it. Opening the registry does the same; or, if the file
//! never moved, clears `finishing` and leaves the session to be carried on; or, if neither the blob nor the data is
//! there, drops it. Garbage collection counts the `finishing` digest of every session as referenced.
//!
//! Sessions are bounded in number by the registry and in age here: one that has not been touched for longer than the
//! age limit is removed when the registry opens, when a session is started, and by garbage collection.

use std::collections::BTreeSet;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use doze_fs::fs::{Fs, FsFile, create_dirs_durably, read_file, write_durably};
use doze_oci::Digest;
use serde::{Deserialize, Serialize};

const CHUNK: usize = 64 * 1024;
const META: &str = "meta";
const DATA: &str = "data";

/// One upload in progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Session {
    /// Its id, in the shape of a UUID.
    pub(crate) id: String,
    /// The repository it was started in; it is not reachable through another.
    pub(crate) repo: String,
    /// When it was last written to.
    pub(crate) touched_ms: i64,
    /// How many bytes have been received and acknowledged.
    pub(crate) offset: u64,
    /// The digest the upload is being taken into the blob store as, from just before its file moves there until the
    /// session is removed.
    pub(crate) finishing: Option<Digest>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    repo: String,
    touched_ms: i64,
    offset: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    finishing: Option<Digest>,
}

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

/// The upload sessions under one directory.
#[derive(Debug)]
pub(crate) struct Sessions<F: Fs> {
    fs: F,
    root: PathBuf,
    next: AtomicU64,
    busy: Mutex<BTreeSet<String>>,
    /// Told whenever a session is let go, for a request waiting its turn on one.
    freed: Condvar,
}

/// Holds a session for one request; another request for the same session is refused until this is dropped.
#[derive(Debug)]
pub(crate) struct Held<'a> {
    busy: &'a Mutex<BTreeSet<String>>,
    freed: &'a Condvar,
    id: String,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
        self.freed.notify_all();
    }
}

/// Whether `id` has the shape of an id made here. Anything else is never joined to a path.
fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || b == b'-')
}

impl<F: Fs> Sessions<F> {
    /// Opens the sessions under `root` and puts right what a crash left: see the module's note.
    pub(crate) fn open(fs: F, root: &Path) -> io::Result<Self> {
        create_dirs_durably(&fs, root)?;
        let sessions = Self {
            fs,
            root: root.to_owned(),
            next: AtomicU64::new(0),
            busy: Mutex::new(BTreeSet::new()),
            freed: Condvar::new(),
        };
        for entry in sessions.fs.list_dir(root)? {
            if !entry.is_dir {
                sessions.fs.remove_file(&root.join(&entry.name))?;
            } else if valid_id(&entry.name) && !sessions.recover(&entry.name)? {
                sessions.remove(&entry.name)?;
            }
        }
        Ok(sessions)
    }

    /// Puts one session right after a crash; `false` if it cannot be carried on. One that was being finished is left
    /// for the registry to settle, since that takes the blob store and the repositories.
    fn recover(&self, id: &str) -> io::Result<bool> {
        match self.load(id)? {
            Some(session) if session.finishing.is_some() => Ok(true),
            Some(session) => self.trim(&session),
            None => Ok(false),
        }
    }

    /// Cuts a session's data back to what was acknowledged, so that the file is exactly the upload; `false` if the
    /// file is gone or holds less than that.
    pub(crate) fn trim(&self, session: &Session) -> io::Result<bool> {
        let file = match self.fs.open_existing(&self.data_path(session)) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        let size = file.size()?;
        if size > session.offset {
            file.set_len(session.offset)?;
            file.sync_data()?;
        }
        Ok(size >= session.offset)
    }

    /// Whether the session's bytes are still in its own file (they are not once the blob store has taken it).
    pub(crate) fn has_data(&self, session: &Session) -> io::Result<bool> {
        match self.fs.stat(&self.data_path(session)) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Writes down, durably, what the session is about to be taken into the blob store as (or that it no longer is).
    pub(crate) fn set_finishing(
        &self,
        session: &mut Session,
        digest: Option<Digest>,
    ) -> io::Result<()> {
        let marked = Session {
            finishing: digest,
            ..session.clone()
        };
        self.write_meta(&marked)?;
        *session = marked;
        Ok(())
    }

    /// Every session on disk.
    pub(crate) fn all(&self) -> io::Result<Vec<Session>> {
        let mut out = Vec::new();
        for id in self.ids()? {
            out.extend(self.load(&id)?);
        }
        Ok(out)
    }

    fn write_meta(&self, session: &Session) -> io::Result<()> {
        let meta = Meta {
            repo: session.repo.clone(),
            touched_ms: session.touched_ms,
            offset: session.offset,
            finishing: session.finishing.clone(),
        };
        let bytes = serde_json::to_vec(&meta).map_err(io::Error::other)?;
        write_durably(&self.fs, &self.root.join(&session.id).join(META), &bytes)
    }

    fn new_id(&self, now_ms: i64) -> String {
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        let salt = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish();
        let seed = format!("{now_ms}-{}-{n}-{salt}", std::process::id());
        let hex = Digest::of(seed.as_bytes()).hex().to_owned();
        let part = |from: usize, to: usize| hex.get(from..to).unwrap_or_default();
        format!(
            "{}-{}-{}-{}-{}",
            part(0, 8),
            part(8, 12),
            part(12, 16),
            part(16, 20),
            part(20, 32)
        )
    }

    /// Starts a session for `repo`.
    pub(crate) fn create(&self, repo: &str, now_ms: i64) -> io::Result<Session> {
        let session = Session {
            id: self.new_id(now_ms),
            repo: repo.to_owned(),
            touched_ms: now_ms,
            offset: 0,
            finishing: None,
        };
        let dir = self.root.join(&session.id);
        create_dirs_durably(&self.fs, &dir)?;
        self.fs.open_or_create(&dir.join(DATA))?;
        self.write_meta(&session)?;
        Ok(session)
    }

    /// The session `id`, if there is one.
    pub(crate) fn load(&self, id: &str) -> io::Result<Option<Session>> {
        if !valid_id(id) {
            return Ok(None);
        }
        let meta = read_file(&self.fs, &self.root.join(id).join(META))?;
        let meta: Option<Meta> = meta.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        Ok(meta.map(|meta| Session {
            id: id.to_owned(),
            repo: meta.repo,
            touched_ms: meta.touched_ms,
            offset: meta.offset,
            finishing: meta.finishing,
        }))
    }

    /// Takes a session for one request, or `None` if another request has it.
    pub(crate) fn hold(&self, id: &str) -> Option<Held<'_>> {
        self.hold_within(id, Duration::ZERO)
    }

    /// Takes a session for one request, waiting up to `wait` for a request that has it to let go.
    ///
    /// The wait is for a client that gave a chunk up half-sent and sends it again at once (regclient does): the
    /// first request still has the session until the server sees its connection close, a few milliseconds later.
    /// Refusing the second at once makes the client ask where the upload stands and fail on the answer.
    pub(crate) fn hold_within(&self, id: &str, wait: Duration) -> Option<Held<'_>> {
        let deadline = Instant::now() + wait;
        let mut busy = self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        while busy.contains(id) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            busy = self
                .freed
                .wait_timeout(busy, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        busy.insert(id.to_owned());
        Some(Held {
            busy: &self.busy,
            freed: &self.freed,
            id: id.to_owned(),
        })
    }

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

    /// Where a session's bytes are, for the blob store to take the file itself in.
    pub(crate) fn data_path(&self, session: &Session) -> PathBuf {
        self.root.join(&session.id).join(DATA)
    }

    /// Removes a session and everything in it. Its `meta` goes first, so a half-removed session is not a session.
    pub(crate) fn remove(&self, id: &str) -> io::Result<()> {
        if !valid_id(id) {
            return Ok(());
        }
        let dir = self.root.join(id);
        self.fs.remove_file(&dir.join(META))?;
        let entries = match self.fs.list_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        for entry in entries {
            self.fs.remove_file(&dir.join(&entry.name))?;
        }
        self.fs.remove_dir(&dir)?;
        self.fs.sync_dir(&self.root)
    }

    /// The ids of every session on disk.
    fn ids(&self) -> io::Result<Vec<String>> {
        let entries = self.fs.list_dir(&self.root)?;
        Ok(entries
            .into_iter()
            .filter(|e| e.is_dir && valid_id(&e.name))
            .map(|e| e.name)
            .collect())
    }

    /// How many sessions there are.
    pub(crate) fn count(&self) -> io::Result<usize> {
        Ok(self.ids()?.len())
    }

    /// Removes every session not touched for `max_age_ms` that no request holds; says how many.
    pub(crate) fn purge(&self, now_ms: i64, max_age_ms: i64) -> io::Result<usize> {
        let mut removed = 0;
        for id in self.ids()? {
            let Some(_held) = self.hold(&id) else {
                continue;
            };
            let stale = self
                .load(&id)?
                .is_none_or(|s| expired(&s, now_ms, max_age_ms));
            if stale {
                self.remove(&id)?;
                removed += 1;
            }
        }
        Ok(removed)
    }
}

/// Whether a session has gone untouched for too long.
pub(crate) fn expired(session: &Session, now_ms: i64, max_age_ms: i64) -> bool {
    now_ms.saturating_sub(session.touched_ms) >= max_age_ms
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

#[cfg(test)]
mod tests {
    use super::*;
    use doze_fs::sim::SimFs;

    #[test]
    fn a_held_session_is_waited_for_but_not_for_ever() {
        let sessions = Sessions::open(SimFs::new(), Path::new("/uploads")).unwrap();
        let id = "00000000-0000-0000-0000-000000000000";
        let held = sessions.hold(id).unwrap();
        assert!(
            sessions.hold(id).is_none(),
            "taken, and no waiting asked for"
        );
        assert!(
            sessions
                .hold_within(id, Duration::from_millis(30))
                .is_none(),
            "taken for longer than the wait"
        );
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(50));
                drop(held);
            });
            let started = Instant::now();
            assert!(
                sessions.hold_within(id, Duration::from_secs(10)).is_some(),
                "let go while we waited"
            );
            assert!(started.elapsed() < Duration::from_secs(5));
        });
        assert!(sessions.hold(id).is_some(), "and free again after");
    }
}
