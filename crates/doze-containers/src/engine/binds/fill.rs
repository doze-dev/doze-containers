//! The first content of a volume that is a folder of the person's: as Docker does, an empty one is filled with what the
//! image has at the mount's path, before the container starts, unless the mount says `nocopy`. The agent gives the image's
//! files as an archive (as for `docker cp`), and they are written here, on the host.
//!
//! A folder that is not empty is the person's and is not touched. One whose copy was cut off is not empty either, and what
//! is in it may be theirs by now: a note is kept while a copy is made, and with one there the start is refused in words.

use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, PermissionsExt, lchown};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use doze_containers_proto::guest::{Answer, Op};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::{Fs, read_file, write_durably};
use doze_runspec::Mount;

use super::volume::to_fill;
use super::{Engine, fault};
use crate::agent::Agent;
use crate::state::ContainerRecord;

/// One copy at a time: two containers on one empty folder may start at once, and the second must find it whole.
static FILLING: Mutex<()> = Mutex::new(());

fn is_empty(folder: &Path) -> io::Result<bool> {
    Ok(fs::read_dir(folder)?.next().is_none())
}

/// Where the archive's `name` goes in `folder`: under it, whatever the links in it say. `None` for the archive's own top.
/// The archive is an image's, and an image may be anybody's.
fn place(folder: &Path, name: &Path) -> io::Result<Option<PathBuf>> {
    let mut parts = name.components().filter(|c| *c != Component::CurDir);
    parts.next();
    let below: PathBuf = parts.collect();
    let plain = below
        .components()
        .all(|c| matches!(c, Component::Normal(_)));
    let at = folder.join(&below);
    let parent = at.parent().unwrap_or(folder);
    if below.as_os_str().is_empty() {
        return Ok(None);
    }
    if !plain || !fs::canonicalize(parent)?.starts_with(folder) {
        let why = format!("the image's {} leads out of the folder", name.display());
        return Err(io::Error::other(why));
    }
    Ok(Some(at))
}

/// Writes the files of `archive` to `folder`. With `owners` as the image has them, set-user-ID bits too; without (a Mac's
/// folder, where the files are the person's own), the modes alone.
fn unpack(archive: impl Read, folder: &Path, owners: bool) -> io::Result<()> {
    let folder = &fs::canonicalize(folder)?;
    let kept = if owners { 0o7777 } else { 0o777 };
    let mut archive = tar::Archive::new(archive);
    let mut dirs = Vec::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let name = entry.path()?.into_owned();
        let (mode, kind) = (entry.header().mode()? & kept, entry.header().entry_type());
        let owner = if owners {
            let id = |id: u64| u32::try_from(id).map_err(io::Error::other);
            (id(entry.header().uid()?)?, id(entry.header().gid()?)?)
        } else {
            (0, 0)
        };
        let Some(at) = place(folder, &name)? else {
            // The folder itself: on a Mac it keeps the mode the person gave it.
            if owners && kind.is_dir() {
                dirs.push((folder.clone(), mode, owner));
            }
            continue;
        };
        if kind.is_dir() {
            fs::create_dir(&at)?;
            dirs.push((at, mode, owner));
        } else if kind.is_file() {
            let mut file = fs::File::options().write(true).create_new(true).open(&at)?;
            io::copy(&mut entry, &mut file)?;
            if owners {
                std::os::unix::fs::fchown(&file, Some(owner.0), Some(owner.1))?;
            }
            file.set_permissions(fs::Permissions::from_mode(mode))?;
            if let Ok(mtime) = entry.header().mtime() {
                let _ = file
                    .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(mtime));
            }
            rustix::fs::fsync(&file)?;
        } else if kind.is_symlink() {
            let to = entry.link_name()?.unwrap_or_default();
            std::os::unix::fs::symlink(to, &at)?;
            if owners {
                lchown(&at, Some(owner.0), Some(owner.1))?;
            }
        } else if kind.is_hard_link() {
            let of = entry.link_name()?.unwrap_or_default();
            if let Some(of) = place(folder, &of)? {
                fs::hard_link(of, &at)?;
            }
        }
    }
    // Last, and the innermost first: a directory may be one that its owner cannot write to.
    for (dir, mode, owner) in dirs.iter().rev() {
        let open = fs::File::open(dir)?;
        if owners {
            lchown(dir, Some(owner.0), Some(owner.1))?;
        }
        if fs::metadata(dir)?.mode() & 0o7777 != *mode {
            fs::set_permissions(dir, fs::Permissions::from_mode(*mode))?;
        }
        rustix::fs::fsync(&open)?;
    }
    // The whole of it on the medium, on a Mac too.
    fs::File::open(folder)?.sync_all()
}

impl<F: Fs> Engine<F> {
    /// Before a start whose root the agent has made: each empty folder that the container mounts as a volume is filled.
    ///
    /// # Errors
    /// `host`: a copy that failed, now or before, by the volume and the folder.
    pub(crate) fn fill_folders(
        &self,
        agent: &Arc<dyn Agent>,
        record: &ContainerRecord,
    ) -> Result<(), Fault> {
        let volumes = self.with_options(&record.request);
        for mount in &record.request.mounts {
            let Mount::Volume { name: Some(n), .. } = mount else {
                continue;
            };
            let Some((folder, target)) = volumes.get(n).and_then(|v| to_fill(v, mount)) else {
                continue;
            };
            let filled = self.fill(agent, &record.id, (n, &folder, target));
            filled.map_err(|e| {
                fault(
                    ErrorCode::Host,
                    format!(
                        "copying the image's {target} into {}, the folder of the volume {n}: {e}",
                        folder.display()
                    ),
                )
                .with_exit_code(125)
            })?;
        }
        Ok(())
    }

    fn fill(
        &self,
        agent: &Arc<dyn Agent>,
        container: &str,
        (volume, folder, target): (&str, &Path, &str),
    ) -> io::Result<()> {
        let _one = FILLING.lock().unwrap_or_else(PoisonError::into_inner);
        let note = self.config.state().join(format!("filling.{volume}"));
        // By the folder: a volume of this name may have been removed and made again for another one.
        let which = folder.as_os_str().as_encoded_bytes();
        let cut_off = read_file(&self.fs, &note)?.is_some_and(|said| said == which);
        if !is_empty(folder)? {
            if cut_off {
                return Err(io::Error::other(
                    "an earlier copy was cut off, and what is in the folder is part of it. Empty the folder and start \
                     again, or keep what is there: mount the volume with nocopy",
                ));
            }
            return Ok(());
        }
        let stdio = crate::engine::files::ticket("fill");
        let asked = agent.call(Op::ArchiveGet {
            container: container.to_owned(),
            path: target.to_owned(),
            stdio: stdio.clone(),
        });
        match asked {
            Ok(Answer::Path(_)) => {}
            // The image has nothing there.
            Err(why) if why.code == ErrorCode::NotFound => return Ok(()),
            Ok(other) => {
                return Err(io::Error::other(format!(
                    "`archive-get` answered {other:?}"
                )));
            }
            Err(why) => return Err(io::Error::other(why.message)),
        }
        let stream = agent
            .open_stream(&stdio)
            .map_err(|why| io::Error::other(why.message))?;
        write_durably(&self.fs, &note, which)?;
        unpack(stream, folder, self.config.hosted)?;
        self.fs.remove_file(&note)?;
        self.fs.sync_dir(&self.config.state())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn entry(tar: &mut tar::Builder<Vec<u8>>, kind: tar::EntryType, name: &str, link: &str) {
        let mut header = tar::Header::new_gnu();
        // By hand: the builder refuses a name that leads out.
        header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
        header.as_mut_bytes()[157..157 + link.len()].copy_from_slice(link.as_bytes());
        header.set_entry_type(kind);
        header.set_mode(if kind.is_dir() { 0o555 } else { 0o4644 });
        let content: &[u8] = if kind.is_file() { b"hello" } else { b"" };
        header.set_size(content.len() as u64);
        header.set_cksum();
        tar.append(&header, content).unwrap();
    }

    fn folder(name: &str) -> PathBuf {
        let top = std::env::temp_dir().join(format!("doze-fill-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&top);
        fs::create_dir_all(top.join("in")).unwrap();
        top
    }

    #[test]
    fn the_images_files_are_written_as_they_are() {
        use tar::EntryType as Kind;
        let top = folder("whole");
        let mut tar = tar::Builder::new(Vec::new());
        entry(&mut tar, Kind::Directory, "html/", "");
        entry(&mut tar, Kind::Directory, "html/sub/", "");
        entry(&mut tar, Kind::Regular, "html/sub/a", "");
        entry(&mut tar, Kind::Symlink, "html/link", "/etc/passwd");
        entry(&mut tar, Kind::Link, "html/hard", "html/sub/a");
        let archive = tar.into_inner().unwrap();
        let to = top.join("in");
        unpack(&archive[..], &to, false).unwrap();
        assert_eq!(fs::read(to.join("sub/a")).unwrap(), b"hello");
        assert_eq!(fs::read(to.join("hard")).unwrap(), b"hello");
        assert_eq!(
            fs::read_link(to.join("link")).unwrap(),
            Path::new("/etc/passwd")
        );
        let mode = |at: &str| fs::metadata(to.join(at)).unwrap().mode() & 0o7777;
        assert_eq!((mode("sub/a"), mode("sub")), (0o644, 0o555));
        fs::set_permissions(to.join("sub"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_dir_all(&top).unwrap();
    }

    #[test]
    fn nothing_is_written_outside_the_folder() {
        use tar::EntryType as Kind;
        for (link, name) in [("", "html/../../out"), ("..", "html/up/out")] {
            let top = folder("out");
            let mut tar = tar::Builder::new(Vec::new());
            entry(&mut tar, Kind::Directory, "html/", "");
            if !link.is_empty() {
                entry(&mut tar, Kind::Symlink, "html/up", link);
            }
            entry(&mut tar, Kind::Regular, name, "");
            let archive = tar.into_inner().unwrap();
            let why = unpack(&archive[..], &top.join("in"), false).unwrap_err();
            assert!(why.to_string().contains("leads out"), "{why}");
            assert!(!top.join("out").exists());
            fs::remove_dir_all(&top).unwrap();
        }
    }
}
