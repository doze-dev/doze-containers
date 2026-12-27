//! A volume's directory: whether there is one, and when what is under its name may be cleared. Everything here answers an
//! error of the disk as an error: "it cannot be looked at" is not "it is not there", for what is not there is made anew.
//! The layout and the reasons are in `linux/volume.rs`.

use std::fs::{self, File};
use std::io;
use std::path::Path;

/// The directory a container sees, in the volume's own.
pub const DATA: &str = "_data";
/// The mark of a volume that is being filled from an image.
pub const COPYING: &str = ".copying";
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

/// Before a volume is mounted: one whose first filling was cut off is emptied, and its mark taken away. By every start that
/// mounts it, whether it will fill it or not: a container that wrote its data beside the mark lost it to the next start that
/// did fill, which took it for half of a copy.
///
/// # Errors
/// The disk refuses; the mark then stays.
pub fn settle(volume: &Path) -> io::Result<()> {
    let mark = volume.join(COPYING);
    if !mark.try_exists()? {
        return Ok(());
    }
    let data = volume.join(DATA);
    for entry in fs::read_dir(&data)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    // Empty on the disk before the mark goes: without the mark, what is in it is the containers'.
    sync(&data)?;
    fs::remove_file(&mark)?;
    sync(volume)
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
        fs::write(volume.join(COPYING), "").unwrap();
        // A start that does not fill it (`nocopy`, or an image with no such folder); its container writes.
        settle(&volume).unwrap();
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
}
