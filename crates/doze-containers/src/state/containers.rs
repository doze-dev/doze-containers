//! The containers' records at the start: a file each, so that one that is damaged takes none of the others with it.
//!
//! | what a file holds | |
//! |---|---|
//! | a record | it is the container |
//! | no JSON (cut short, zeros) | it is damaged: set aside (`aside.rs`), and the others start |
//! | JSON that is no record of ours | an engine after this one wrote it: this one does not start |
//!
//! It does not start either when there are several and all are damaged: that is a disk with a fault, or a folder of
//! something else, and to start would be to go on as if there were no containers. Nothing is changed before all are read.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;

use doze_fs::fs::{Fs, read_file};

use super::{ContainerRecord, aside};

enum Found {
    Record(Box<ContainerRecord>),
    /// Not there, or not JSON.
    Damaged,
}

/// What `name` in `dir` holds of the container `id`.
fn read<F: Fs>(fs: &F, dir: &Path, name: &str, id: &str) -> io::Result<Found> {
    let path = dir.join(name);
    let Some(bytes) = read_file(fs, &path)? else {
        return Ok(Found::Damaged);
    };
    let why = match serde_json::from_slice::<ContainerRecord>(&bytes) {
        Ok(record) if record.id == id => return Ok(Found::Record(Box::new(record))),
        Ok(_) => return Ok(Found::Damaged),
        Err(why) => why,
    };
    if serde_json::from_slice::<serde::de::IgnoredAny>(&bytes).is_err() {
        return Ok(Found::Damaged);
    }
    Err(io::Error::other(format!(
        "{}: {why}. The record is whole and this engine does not understand it: a newer one wrote it. Nothing was changed: \
         start the newer engine again",
        path.display()
    )))
}

/// The records in `containers/` by id, and which of them were never written durably. One that is damaged is set aside.
///
/// # Errors
/// The disk refuses; or a record is a newer engine's, or all of several are damaged: in words, with nothing changed.
pub(super) fn load<F: Fs>(
    fs: &F,
    root: &Path,
) -> io::Result<(BTreeMap<String, ContainerRecord>, BTreeSet<String>)> {
    let dir = root.join("containers");
    let names: BTreeSet<String> = fs.list_dir(&dir)?.into_iter().map(|e| e.name).collect();
    let mut containers = BTreeMap::new();
    let mut soft_only = BTreeSet::new();
    let (mut damaged, mut leftovers) = (Vec::new(), Vec::new());
    for name in &names {
        if let Some(id) = name.strip_suffix(".json") {
            let flushed = read(fs, &dir, name, id)?;
            // What was written since the last flush, if it survived whole: it was never flushed, so after a
            // power cut it may be missing, short or zeros, and then the flushed record is the truth.
            match (read(fs, &dir, &format!("{id}.run"), id)?, flushed) {
                (Found::Record(record), _) | (_, Found::Record(record)) => {
                    containers.insert(id.to_owned(), *record);
                }
                _ => damaged.push(id),
            }
        } else if let Some(id) = name.strip_suffix(".run") {
            if names.contains(&format!("{id}.json")) {
                continue;
            }
            // A `--rm` container's only record: kept if it survived whole, else it is gone (never half-made).
            match read(fs, &dir, name, id)? {
                Found::Record(record) if record.auto_remove => {
                    soft_only.insert(id.to_owned());
                    containers.insert(id.to_owned(), *record);
                }
                _ => leftovers.push(name),
            }
        } else {
            leftovers.push(name);
        }
    }
    if damaged.len() > 1 && containers.is_empty() {
        return Err(io::Error::other(format!(
            "{}: all {} containers' records are damaged, so nothing is started and nothing was changed: the containers' data \
             is still on the engine's disk. Put the files back from a backup if you have one. To start without them, move them \
             to {}: what they belong to is then kept",
            dir.display(),
            damaged.len(),
            root.join(aside::DIR).display()
        )));
    }
    for id in damaged {
        aside::set_aside(fs, root, id)?;
    }
    for name in leftovers {
        fs.remove_file(&dir.join(name))?;
    }
    Ok((containers, soft_only))
}
