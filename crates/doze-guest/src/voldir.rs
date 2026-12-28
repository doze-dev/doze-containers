//! A volume's directory: whether there is one, and how the image's files get into it. Everything here answers an error of the
//! disk as an error: "it cannot be looked at" is not "it is not there", for what is not there is made anew.
//!
//! **Nothing here deletes a file in [`DATA`].** The image's files are copied into a directory beside it, [`FILLING`], and only
//! when all of them are on the disk are they moved in, each with one rename that replaces nothing. So a copy that fails or is
//! cut off is undone by deleting `FILLING`, whatever a container that has the volume mounted wrote meanwhile.
//! The layout and the reasons are in `linux/volume.rs`.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use rustix::fs::{CWD, RenameFlags, renameat_with};
use rustix::io::Errno;

/// The directory a container sees, in the volume's own.
pub const DATA: &str = "_data";
/// The mark that an agent before this one made in a volume while it copied the image's files straight into [`DATA`]. A copy cut
/// off left it, and that agent still let containers that fill nothing write beside it.
pub const COPYING: &str = ".copying";
/// In a volume's own directory: the image's files on their way in, in `files`, and a file `whole` once all are there.
pub const FILLING: &str = ".filling";
const STAGED: &str = "files";
const WHOLE: &str = "whole";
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
        if name != COPYING && name != ANONYMOUS && name != FILLING {
            return Err(io::Error::other(format!(
                "{} is no volume and holds {}, so nothing is made in its place",
                volume.display(),
                name.display()
            )));
        }
    }
    fs::remove_dir_all(volume)
}

fn is_empty(dir: &Path) -> io::Result<bool> {
    Ok(fs::read_dir(dir)?.next().is_none())
}

/// Begins a copy of the image's files into `volume`: the empty directory they go to first.
///
/// # Errors
/// The disk refuses.
pub fn stage(volume: &Path) -> io::Result<PathBuf> {
    unstage(volume)?;
    let staged = volume.join(FILLING).join(STAGED);
    fs::create_dir_all(&staged)?;
    // The mount's own directory is what keeps others out of a volume; this one is beside it.
    fs::set_permissions(volume.join(FILLING), fs::Permissions::from_mode(0o700))?;
    Ok(staged)
}

/// Undoes a copy that was not finished.
///
/// # Errors
/// The disk refuses; the next start tries again.
pub fn unstage(volume: &Path) -> io::Result<()> {
    let filling = volume.join(FILLING);
    // First, so that what is left of the rest is never taken for whole.
    for undone in [
        fs::remove_file(filling.join(WHOLE)),
        fs::remove_dir_all(&filling),
    ] {
        match undone {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// Every staged file is there and on the disk: from here on the copy is finished by any start, and not undone.
///
/// # Errors
/// The disk refuses.
pub fn staged_whole(volume: &Path) -> io::Result<()> {
    let filling = volume.join(FILLING);
    let whole = File::create(filling.join(WHOLE))?;
    // The moves change the directory's own time, so it is kept here.
    whole.set_modified(fs::metadata(filling.join(STAGED))?.modified()?)?;
    whole.sync_all()?;
    sync(&filling)?;
    sync(volume)
}

/// Moves one name, if the other is free: whether it was.
fn move_new(from: &Path, to: &Path) -> io::Result<bool> {
    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(true),
        Err(Errno::EXIST | Errno::NOTEMPTY) => Ok(false),
        // A file system of a Linux host that does not know the flag.
        Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => {
            if fs::symlink_metadata(to).is_ok() {
                return Ok(false);
            }
            fs::rename(from, to).map(|()| true)
        }
        Err(e) => Err(e.into()),
    }
}

/// Before a volume is mounted, by every start that mounts it, and at the end of a copy: one that is whole is moved in, one that is
/// not is undone. A name that a container has used meanwhile stays the container's. `dress` gives the second directory the
/// first one's owner, mode and attributes.
///
/// # Errors
/// The disk refuses; the next start goes on where this one ended.
pub fn settle(volume: &Path, dress: impl Fn(&File, &File) -> io::Result<()>) -> io::Result<()> {
    let filling = volume.join(FILLING);
    if !filling.try_exists()? {
        return Ok(());
    }
    let whole = filling.join(WHOLE);
    if whole.try_exists()? {
        let (staged, data) = (filling.join(STAGED), volume.join(DATA));
        let target = File::open(&data)?;
        dress(&File::open(&staged)?, &target)?;
        for entry in fs::read_dir(&staged)? {
            let entry = entry?;
            move_new(&entry.path(), &data.join(entry.file_name()))?;
        }
        target.set_modified(fs::metadata(&whole)?.modified()?)?;
        target.sync_all()?;
    }
    unstage(volume)?;
    sync(volume)
}

/// What an agent before this one left of a copy that was cut off, for a start that puts nothing into the volume: its mark goes
/// and the files stay, for containers have worked with them. Answers whether there was one: the files may be half a copy.
///
/// # Errors
/// The disk refuses.
pub fn keep(volume: &Path) -> io::Result<bool> {
    match fs::remove_file(volume.join(COPYING)) {
        Ok(()) => sync(volume).map(|()| true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// What a start that has files of the image for a volume does with them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum First {
    /// It is empty: they are copied into it.
    Copy,
    /// It has files of its own.
    Keep,
    /// There are files beside an older agent's mark: half a copy or a container's data, which only the person can tell.
    Ask,
}

/// # Errors
/// The disk refuses.
pub fn first(volume: &Path) -> io::Result<First> {
    Ok(if is_empty(&volume.join(DATA))? {
        First::Copy
    } else if volume.join(COPYING).try_exists()? {
        First::Ask
    } else {
        First::Keep
    })
}

/// The refusal of a start on [`First::Ask`].
#[must_use]
pub fn undecided(name: &str) -> String {
    format!(
        "the volume {name} is not used: an older engine was cut off while it copied the image's files into it, and there are files \
         in it, a part of that copy or what a container has written since. Nothing was changed. To keep them as they are, start \
         a container once with nocopy (-v {name}:/path:nocopy); from then on it is a volume as any other. To begin again from \
         the image, remove the containers that use the volume, then the volume (docker volume rm {name}), which deletes them"
    )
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

    fn ready(top: &tempfile::TempDir) -> (PathBuf, PathBuf) {
        let volume = volume(top);
        let data = volume.join(DATA);
        fs::create_dir(&data).unwrap();
        (volume, data)
    }

    fn as_it_is(_: &File, _: &File) -> io::Result<()> {
        Ok(())
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// One container has the volume mounted and writes; the copy of another's image fails or is cut off. The first one's files
    /// were deleted at the next start.
    #[test]
    fn a_copy_that_was_not_finished_takes_nothing_with_it() {
        let top = tempfile::tempdir().unwrap();
        let (volume, data) = ready(&top);
        assert_eq!(first(&volume).unwrap(), First::Copy);
        fs::write(stage(&volume).unwrap().join("half"), "x").unwrap();
        fs::write(data.join("PG_VERSION"), "18").unwrap();
        settle(&volume, as_it_is).unwrap();
        assert_eq!(names_in(&data), ["PG_VERSION"]);
        assert_eq!(names_in(&volume), [DATA]);
        assert_eq!(first(&volume).unwrap(), First::Keep);
        // Undone at once is the same.
        stage(&volume).unwrap();
        unstage(&volume).unwrap();
        unstage(&volume).unwrap();
        assert_eq!(names_in(&volume), [DATA]);
    }

    /// Cut off between two of the moves: any next start goes on, and what a container has written is not replaced.
    #[test]
    fn a_copy_that_is_whole_is_finished_and_replaces_nothing() {
        let top = tempfile::tempdir().unwrap();
        let (volume, data) = ready(&top);
        let staged = stage(&volume).unwrap();
        for name in ["conf", "index", "log"] {
            fs::create_dir(staged.join(name)).unwrap();
            fs::write(staged.join(name).join("from"), "image").unwrap();
        }
        fs::write(staged.join("file"), "image").unwrap();
        let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        File::open(&staged).unwrap().set_modified(long_ago).unwrap();
        staged_whole(&volume).unwrap();
        fs::rename(staged.join("index"), data.join("index")).unwrap();
        fs::write(data.join("file"), "container").unwrap();
        fs::create_dir(data.join("log")).unwrap();
        settle(&volume, as_it_is).unwrap();
        assert_eq!(names_in(&data), ["conf", "file", "index", "log"]);
        assert_eq!(fs::metadata(&data).unwrap().modified().unwrap(), long_ago);
        assert_eq!(fs::read(data.join("file")).unwrap(), b"container");
        assert_eq!(fs::read(data.join("conf/from")).unwrap(), b"image");
        assert!(names_in(&data.join("log")).is_empty());
        assert_eq!(names_in(&volume), [DATA]);
    }

    /// An older agent mounted the volume beside its mark for a container that fills nothing, and that one wrote its data.
    #[test]
    fn what_is_beside_an_older_agents_mark_is_the_persons_to_decide() {
        let top = tempfile::tempdir().unwrap();
        let (volume, data) = ready(&top);
        fs::write(data.join("PG_VERSION"), "18").unwrap();
        fs::write(volume.join(COPYING), "").unwrap();
        // A start that would fill it is refused, as often as it is tried, with both ways out.
        for _ in 0..2 {
            settle(&volume, as_it_is).unwrap();
            assert_eq!(first(&volume).unwrap(), First::Ask);
            let why = undecided("pgdata");
            assert!(why.contains("pgdata:/path:nocopy"), "{why}");
            assert!(why.contains("docker volume rm pgdata"), "{why}");
        }
        assert_eq!(names_in(&volume), [COPYING, DATA]);
        // One that does not works on, as it did, and then it is a volume as any other.
        assert!(keep(&volume).unwrap());
        assert!(!keep(&volume).unwrap());
        assert_eq!(names_in(&data), ["PG_VERSION"]);
        assert_eq!(first(&volume).unwrap(), First::Keep);
        // An empty volume with such a mark is just that.
        fs::remove_file(data.join("PG_VERSION")).unwrap();
        fs::write(volume.join(COPYING), "").unwrap();
        assert_eq!(first(&volume).unwrap(), First::Copy);
    }
}
