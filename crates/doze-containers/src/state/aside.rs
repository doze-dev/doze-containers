//! Records that do not read. One container's is set aside, so that the others start: moved, never deleted, to
//! `<state>/damaged/`, where no engine looks for records (an engine before this one deletes what it does not know in
//! `containers/`). A document that names everything of its kind (`volumes.json`, `images.json`) is not: without it the
//! engine would run as if there were none, so it does not start, and says what to do.

use std::io;
use std::path::{Path, PathBuf};

use doze_fs::fs::{Fs, create_dirs_durably};
use serde::de::DeserializeOwned;

use super::load;

/// Where the records set aside are, in the state directory.
const DIR: &str = "damaged";

/// A container whose record did not read. Its writable layer, its log and its volumes are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Aside {
    /// The container's id.
    pub id: String,
    /// The record, as it was found.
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
