//! A volume's directory: whether there is one, and when what is under its name may be cleared. Everything here answers an
//! error of the disk as an error: "it cannot be looked at" is not "it is not there", for what is not there is made anew.
//! The layout and the reasons are in `linux/volume.rs`.

use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The directory a container sees, in the volume's own.
pub const DATA: &str = "_data";
/// The mark of a volume that is being filled from an image.
pub const COPYING: &str = ".copying";
/// What the mark holds since every start settles a volume before a container writes to it ([`settle`]): beside this mark
/// there is nothing but half a copy. An agent from before that made an empty file, and let a start that fills nothing pass it.
const TAG: &[u8] = b"settled before every mount\n";
/// In the volumes' directory: what was found in a volume beside an empty mark. No volume can have this name, and it is not
/// one of those that the agent clears.
pub const ASIDE: &str = "_aside";
/// The mark of a volume nobody named (Docker's label `com.docker.volume.anonymous`).
pub const ANONYMOUS: &str = ".anonymous";

fn sync(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

/// Whether `volume` is a volume: a directory with [`DATA`] in it.
///
/// # Errors
/// The disk does not say, or what is there under the name is no directory.
pub fn exists(volume: &Path) -> io::Result<bool> {
    match fs::metadata(volume.join(DATA)) {
        Ok(data) if data.is_dir() => Ok(true),
        Ok(_) => Err(io::Error::other(format!("{DATA} is not a directory"))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// The names of the volumes in `store`, sorted; one that cannot be looked at is there.
///
/// # Errors
/// The disk refuses: a list with some missing would be read as those having gone.
pub fn names(store: &Path) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(store)? {
        let Ok(name) = entry?.file_name().into_string() else {
            continue;
        };
        if !name.starts_with('.') && exists(&store.join(&name)).unwrap_or(true) {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// Before a volume is made: the name must be free. A directory of the name with nothing in it but the agent's marks is
/// cleared away; one that holds anything else is somebody's files, and stays.
///
/// # Errors
/// The disk refuses, or there are files there.
pub fn make_way(volume: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(volume) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let name = entry?.file_name();
        if name != COPYING && name != ANONYMOUS {
            return Err(io::Error::other(format!(
                "{} is no volume and holds {}, so nothing is made in its place",
                volume.display(),
                name.display()
            )));
        }
    }
    fs::remove_dir_all(volume)
}

/// Marks `volume` as being filled, on the disk before the first file is.
///
/// # Errors
/// The disk refuses.
pub fn mark(volume: &Path) -> io::Result<()> {
    let mut mark = File::create(volume.join(COPYING))?;
    mark.write_all(TAG)?;
    mark.sync_all()?;
    sync(volume)
}

/// Moves what is in `data` to a directory of its own under [`ASIDE`], entry by entry, each with one rename. A cut in
/// between is gone on with by the next start: the directory is named after the volume and the time of its mark.
fn set_aside(volume: &Path, data: &Path, marked: &fs::Metadata) -> io::Result<PathBuf> {
    let store = volume.parent().unwrap_or(volume);
    let name = volume.file_name().unwrap_or_default().display();
    let all = store.join(ASIDE);
    let nanos = i128::from(marked.mtime()) * 1_000_000_000 + i128::from(marked.mtime_nsec());
    let aside = all.join(format!("{name}.{nanos}"));
    fs::create_dir_all(&aside)?;
    // As private as a volume is, and the files' directory as it was.
    fs::set_permissions(&all, fs::Permissions::from_mode(0o700))?;
    let was = fs::metadata(data)?;
    std::os::unix::fs::chown(&aside, Some(was.uid()), Some(was.gid()))?;
    fs::set_permissions(&aside, fs::Permissions::from_mode(was.mode() & 0o7777))?;
    sync(&all)?;
    sync(store)?;
    for entry in fs::read_dir(data)? {
        let entry = entry?;
        let to = aside.join(entry.file_name());
        // A rename would replace it.
        if fs::symlink_metadata(&to).is_ok() {
            return Err(io::Error::other(format!(
                "{} is there already",
                to.display()
            )));
        }
        fs::rename(entry.path(), to)?;
    }
    sync(&aside)?;
    Ok(aside)
}

/// Before a volume is mounted: one whose first filling was cut off is emptied, and its mark taken away. By every start that
/// mounts it, whether it will fill it or not: a container that wrote its data beside the mark lost it to the next start that
/// did fill, which took it for half of a copy. That was an older agent, and its mark is another ([`TAG`]): beside that one
/// what is there may be a container's, so it is moved and not deleted. Answers where to, if anything was.
///
/// # Errors
/// The disk refuses; the mark then stays.
pub fn settle(volume: &Path) -> io::Result<Option<PathBuf>> {
    let mark = volume.join(COPYING);
    if !mark.try_exists()? {
        return Ok(None);
    }
    let data = volume.join(DATA);
    let mut aside = None;
    if fs::read(&mark)? == TAG {
        for entry in fs::read_dir(&data)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                fs::remove_dir_all(entry.path())?;
            } else {
                fs::remove_file(entry.path())?;
            }
        }
    } else if fs::read_dir(&data)?.next().is_some() {
        aside = Some(set_aside(volume, &data, &fs::metadata(&mark)?)?);
    }
    // Empty on the disk before the mark goes: without the mark, what is in it is the containers'.
    sync(&data)?;
    fs::remove_file(&mark)?;
    sync(volume)?;
    Ok(aside)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn volume(top: &tempfile::TempDir) -> std::path::PathBuf {
        let volume = top.path().join("pgdata");
        fs::create_dir_all(&volume).unwrap();
        volume
    }

    /// What a disk error or a damaged directory gave: "no such volume", and then an empty one in its place.
    #[test]
    fn a_volume_that_cannot_be_looked_at_is_not_taken_for_none() {
        let top = tempfile::tempdir().unwrap();
        let volume = volume(&top);
        assert!(!exists(&volume).unwrap());
        fs::write(volume.join("PG_VERSION"), "18").unwrap();
        // A link to itself: an error that is not "not found", for root too.
        std::os::unix::fs::symlink(DATA, volume.join(DATA)).unwrap();
        assert!(exists(&volume).is_err());
        assert!(make_way(&volume).is_err());
        assert!(volume.join("PG_VERSION").exists(), "nothing is cleared");
    }

    #[test]
    fn volumes_that_cannot_be_listed_are_an_error_and_not_none() {
        let top = tempfile::tempdir().unwrap();
        fs::create_dir_all(volume(&top).join(DATA)).unwrap();
        fs::create_dir_all(top.path().join(ASIDE).join("old.1")).unwrap();
        fs::create_dir_all(top.path().join(".del.1").join(DATA)).unwrap();
        assert_eq!(names(top.path()).unwrap(), ["pgdata"]);
        assert!(names(&top.path().join("nowhere")).is_err());
    }

    #[test]
    fn a_name_is_cleared_only_of_the_agents_own_marks() {
        let top = tempfile::tempdir().unwrap();
        let volume = volume(&top);
        fs::write(volume.join(ANONYMOUS), "").unwrap();
        make_way(&volume).unwrap();
        assert!(!volume.exists());
        make_way(&volume).unwrap();
    }

    #[test]
    fn what_a_container_wrote_after_a_cut_off_filling_is_kept() {
        let top = tempfile::tempdir().unwrap();
        let volume = volume(&top);
        let data = volume.join(DATA);
        fs::create_dir_all(data.join("half")).unwrap();
        fs::write(data.join("half/copied"), "x").unwrap();
        mark(&volume).unwrap();
        // A start that does not fill it (`nocopy`, or an image with no such folder); its container writes.
        assert_eq!(settle(&volume).unwrap(), None);
        assert!(!top.path().join(ASIDE).exists());
        assert!(
            fs::read_dir(&data).unwrap().next().is_none(),
            "half a copy is none"
        );
        fs::write(data.join("PG_VERSION"), "18").unwrap();
        // The next one, that would.
        settle(&volume).unwrap();
        assert!(data.join("PG_VERSION").exists());
        assert!(exists(&volume).unwrap());
    }

    /// An older agent mounted the volume beside its mark for a container that fills nothing, and that one wrote its data.
    #[test]
    fn what_is_beside_an_older_agents_mark_is_moved_and_not_deleted() {
        let top = tempfile::tempdir().unwrap();
        let volume = volume(&top);
        let data = volume.join(DATA);
        fs::create_dir_all(data.join("base")).unwrap();
        fs::write(data.join("base/1"), "rows").unwrap();
        fs::write(data.join("PG_VERSION"), "18").unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(volume.join(COPYING), "").unwrap();
        // Cut off after the first of the two: the next start goes on in the same place.
        let marked = fs::metadata(volume.join(COPYING)).unwrap();
        fs::rename(data.join("base"), top.path().join("base")).unwrap();
        let first = set_aside(&volume, &data, &marked).unwrap();
        fs::rename(top.path().join("base"), data.join("base")).unwrap();

        let aside = settle(&volume).unwrap().unwrap();
        assert_eq!(aside, first);
        assert_eq!(aside.parent().unwrap(), top.path().join(ASIDE));
        assert_eq!(fs::read(aside.join("base/1")).unwrap(), b"rows");
        assert_eq!(fs::read(aside.join("PG_VERSION")).unwrap(), b"18");
        assert_eq!(fs::metadata(&aside).unwrap().mode() & 0o777, 0o700);
        assert!(fs::read_dir(&data).unwrap().next().is_none());
        assert!(!volume.join(COPYING).exists());
        assert!(crate::ids::check_volume_name(ASIDE).is_err());
        assert!(!exists(&top.path().join(ASIDE)).unwrap());
        // An empty volume with such a mark is just that.
        fs::write(volume.join(COPYING), "").unwrap();
        assert_eq!(settle(&volume).unwrap(), None);
    }

    /// Nothing is replaced in the set-aside directory; what cannot be moved stays, with the mark.
    #[test]
    fn what_was_set_aside_is_never_written_over() {
        let top = tempfile::tempdir().unwrap();
        let volume = volume(&top);
        let data = volume.join(DATA);
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("f"), "first").unwrap();
        fs::write(volume.join(COPYING), "").unwrap();
        let marked = fs::metadata(volume.join(COPYING)).unwrap();
        let aside = set_aside(&volume, &data, &marked).unwrap();
        fs::write(data.join("f"), "second").unwrap();
        assert!(settle(&volume).is_err());
        assert_eq!(fs::read(aside.join("f")).unwrap(), b"first");
        assert_eq!(fs::read(data.join("f")).unwrap(), b"second");
        assert!(volume.join(COPYING).exists());
    }
}
