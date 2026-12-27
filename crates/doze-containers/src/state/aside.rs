//! Records that do not read. One container's is set aside, so that the others start: moved, never deleted, to
//! `<state>/damaged/`, where no engine looks for records (an engine before this one deletes what it does not know in
//! `containers/`). A document that names everything of its kind (`volumes.json`, `images.json`) is not: without it the
//! engine would run as if there were none, so it does not start, and says what to do.

use std::io;
use std::path::{Path, PathBuf};

use doze_fs::fs::{Fs, create_dirs_durably, read_file, write_durably};
use serde::de::DeserializeOwned;

use super::load;

/// Where the records set aside are, in the state directory.
pub(super) const DIR: &str = "damaged";

/// The file that says the containers' records may be lost ([`super::Store::doubt_records`]).
pub(super) const DOUBT: &str = "no-records";

pub(super) fn is_doubted<F: Fs>(fs: &F, root: &Path) -> io::Result<bool> {
    read_file(fs, &root.join(DOUBT)).map(|it| it.is_some())
}

pub(super) fn doubt<F: Fs>(fs: &F, root: &Path) -> io::Result<()> {
    keep_from_older(fs, root)?;
    write_durably(fs, &root.join(DOUBT), b"")
}

/// Before anything is kept that an engine before this one would take for a removed container's: that engine does not open the
/// data any more (`dataformat.rs`). `root` is DATA's `state`.
fn keep_from_older<F: Fs>(fs: &F, root: &Path) -> io::Result<()> {
    let data = root.parent().unwrap_or(root);
    crate::dataformat::raise(fs, data).map_err(io::Error::other)
}

/// A container whose record did not read, or is gone while its files are there. Its writable layer, its log and its volumes are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Aside {
    /// The container's id.
    pub id: String,
    /// The record, as it was found: empty for one that is gone.
    pub path: PathBuf,
}

/// The records set aside at this start and before: while a file is there, its container's things are kept.
pub(super) fn known<F: Fs>(fs: &F, root: &Path) -> io::Result<Vec<Aside>> {
    let dir = root.join(DIR);
    let entries = match fs.list_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let aside = |name: &str| {
        name.strip_suffix(".json").map(|id| Aside {
            id: id.to_owned(),
            path: dir.join(name),
        })
    };
    Ok(entries.iter().filter_map(|e| aside(&e.name)).collect())
}

/// Moves the record `<id>.json` of `containers`, and the unflushed one beside it, out of the way.
pub(super) fn set_aside<F: Fs>(fs: &F, root: &Path, id: &str) -> io::Result<()> {
    keep_from_older(fs, root)?;
    let (from, to) = (root.join("containers"), root.join(DIR));
    create_dirs_durably(fs, &to)?;
    let soft = format!("{id}.run");
    match fs.rename(&from.join(&soft), &to.join(&soft)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let name = format!("{id}.json");
    fs.rename(&from.join(&name), &to.join(&name))?;
    fs.sync_dir(&to)?;
    fs.sync_dir(&from)
}

/// Takes away what is left of the record of `id`.
pub(super) fn over<F: Fs>(fs: &F, root: &Path, id: &str) -> io::Result<()> {
    let dir = root.join(DIR);
    fs.remove_file(&dir.join(format!("{id}.run")))?;
    fs.remove_file(&dir.join(format!("{id}.json")))?;
    fs.sync_dir(&dir)
}

/// Notes containers whose files are there and whose records are not, as [`known`] reads them: an empty file each.
pub(super) fn note_lost<F: Fs>(fs: &F, root: &Path, ids: &[String]) -> io::Result<()> {
    keep_from_older(fs, root)?;
    let dir = root.join(DIR);
    create_dirs_durably(fs, &dir)?;
    for id in ids {
        write_durably(fs, &dir.join(format!("{id}.json")), b"")?;
    }
    Ok(())
}

/// Reads a document of everything of its kind; `without` says what a start without it does.
///
/// # Errors
/// The disk refuses, or the document is damaged: in words, with what a person can do.
pub(super) fn whole<F: Fs, T: DeserializeOwned + Default>(
    fs: &F,
    path: &Path,
    without: &str,
) -> io::Result<T> {
    load(fs, path).map_err(|e| {
        if e.kind() != io::ErrorKind::Other {
            return e;
        }
        io::Error::other(format!(
            "{e}. The file is damaged and nothing was changed: the containers' data is still on the engine's disk. Put \
             the file back from a backup if you have one, or move it aside and start again: {without}"
        ))
    })
}
