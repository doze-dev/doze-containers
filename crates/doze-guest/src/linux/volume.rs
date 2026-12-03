//! Volumes: directories on the data disk that outlive containers.
//!
//! ```text
//! <data>/volumes/<name>/_data        what a container sees
//! <data>/volumes/<name>/.copying     there while the image's content is being copied in; see below
//! <data>/volumes/<name>/.anonymous   there if the engine made the volume without a name of the user's
//! <data>/volumes/.new.<name>         a volume being made
//! <data>/volumes/.del.<n>            a volume being removed
//! ```
//!
//! Every change is made so that a power cut at any point leaves either the old state or the new one, never
//! something that looks like a volume and is not:
//!
//! - **create**: the directory is made under a `.new.` name, `_data` in it gets its owner and mode (and the
//!   directory its `.anonymous` mark, if it is to have one), both are flushed, and one `rename` gives it its
//!   name: a volume is never seen without its mark or with a mark it should not have.
//! - **remove**: one `rename` to a `.del.` name takes it away; emptying it comes after.
//! - **copy-up**: the marker `.copying` is made and flushed before the first file is copied and removed after
//!   the last one has been flushed. A volume found with the marker was cut off mid-copy: it is emptied and
//!   filled again, since it was empty when the copy began. An empty directory in the image needs neither: only
//!   the owner, mode and times of `_data` are copied and flushed, and a cut before that leaves an empty volume,
//!   filled again at the next start. "Flushed" is the whole data disk in a VM; on a Linux host, whose file system
//!   is everybody's, the copied files and directories one by one.
//!
//! Names starting with a dot are the agent's; no volume's name can start with one. Leftovers of both kinds are
//! removed when the agent starts.

use std::fs::{self, File};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use doze_containers_proto::guest::VolumeListing;
use doze_containers_proto::{ErrorCode, Fault};
use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};

use crate::linux::copytree::copy_tree;
use crate::linux::host;

/// The file beside `_data` that marks a volume as anonymous (Docker's label `com.docker.volume.anonymous`).
const ANONYMOUS: &str = ".anonymous";

/// The most files a size measurement looks at in one volume before it stops and says so.
pub(crate) const SIZE_WALK: u64 = 200_000;

#[derive(Debug, Clone)]
pub(crate) struct Volumes {
    root: PathBuf,
}

fn sync(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

fn disk(what: impl std::fmt::Display, e: io::Error) -> Fault {
    host(format!("the data disk: {what}"), e)
}

static REMOVED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Takes a directory out of sight with one rename, then empties it. A crash in between leaves a `.del.` name
/// that the next start clears.
pub(crate) fn remove_tree(parent: &Path, name: &str) -> io::Result<()> {
    let n = REMOVED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let doomed = parent.join(format!(".del.{}.{n}", std::process::id()));
    fs::rename(parent.join(name), &doomed)?;
    sync(parent)?;
    fs::remove_dir_all(&doomed)
}

/// Removes what a crash left half-made or half-removed under `parent`: every name that starts with a dot.
pub(crate) fn clear_leftovers(parent: &Path) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with('.') {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// What Docker lays over every image before a container sees it (its "init layer"): empty files where it will
/// mount `/etc/hosts`, `/etc/hostname` and `/etc/resolv.conf`, and `/etc/mtab` as a link to `/proc/mounts`.
/// Docker copies a volume's first content from under that layer, so a volume at `/etc` gets these and not the
/// image's own; the copy here is made to match, entry for entry.
const INIT_LAYER: [(&str, Option<&str>); 4] = [
    ("/etc/hosts", None),
    ("/etc/hostname", None),
    ("/etc/resolv.conf", None),
    ("/etc/mtab", Some("/proc/mounts")),
];

/// Applies [`INIT_LAYER`] to a volume just filled from the image's directory `at`.
fn as_dockers_init_layer(data: &Path, at: &str) -> io::Result<()> {
    for (path, link) in INIT_LAYER {
        let Some(below) = path
            .strip_prefix(at.trim_end_matches('/'))
            .and_then(|rest| rest.strip_prefix('/'))
        else {
            continue;
        };
        let target = data.join(below);
        if !target.parent().is_some_and(Path::is_dir) {
            continue;
        }
        match fs::symlink_metadata(&target) {
            Ok(meta) if meta.is_dir() => continue,
            Ok(_) => fs::remove_file(&target)?,
            Err(_) => {}
        }
        match link {
            Some(to) => std::os::unix::fs::symlink(to, &target)?,
            None => {
                File::create(&target)?;
                fs::set_permissions(&target, fs::Permissions::from_mode(0o755))?;
            }
        }
    }
    Ok(())
}

/// Whether an open directory has no entries.
fn is_empty(dir: &OwnedFd) -> bool {
    let Ok(mut entries) = rustix::fs::Dir::read_from(dir) else {
        return false;
    };
    !entries
        .any(|entry| entry.is_ok_and(|entry| !matches!(entry.file_name().to_bytes(), b"." | b"..")))
}

/// Flushes every regular file and directory under `top` (links are not followed; nothing else is opened, so a
/// pipe in the copy cannot block it), and `top` itself.
fn sync_tree(top: &Path) -> io::Result<()> {
    for entry in fs::read_dir(top)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            sync_tree(&entry.path())?;
        } else if kind.is_file() {
            sync(&entry.path())?;
        }
    }
    sync(top)
}

/// Runs `work` as a container would be let write: without the blocks the disk keeps in reserve. The copy into
/// a volume is the image's content, as large as the image makes it; done with the agent's own right to the
/// reserve, one start on a full disk could use all of it up, and with it the room the agent itself works in.
/// So the copy is made by a thread that has put `CAP_SYS_RESOURCE` down, and on a full disk it fails with "no
/// space left on device", as a write of the container's would.
fn without_the_reserve(work: impl FnOnce() -> io::Result<()> + Send) -> io::Result<()> {
    use rustix::thread::{CapabilitySet, capabilities, set_capabilities};
    std::thread::scope(|scope| {
        let copying = scope.spawn(|| {
            // Where the capability cannot be put down there was none to begin with.
            if let Ok(mut sets) = capabilities(None) {
                sets.effective.remove(CapabilitySet::SYS_RESOURCE);
                let _ = set_capabilities(None, sets);
            }
            work()
        });
        let died = |_| Err(io::Error::other("the copying thread died"));
        copying.join().unwrap_or_else(died)
    })
}

impl Volumes {
    /// The volumes under `root`, which is made if it is not there; leftovers of a crash are cleared.
    pub(crate) fn open(root: PathBuf) -> Result<Self, Fault> {
        fs::create_dir_all(&root).map_err(|e| disk("making the volumes directory", e))?;
        clear_leftovers(&root);
        Ok(Self { root })
    }

    /// What a container sees of the volume.
    pub(crate) fn data(&self, name: &str) -> PathBuf {
        self.root.join(name).join("_data")
    }

    pub(crate) fn exists(&self, name: &str) -> bool {
        self.data(name).is_dir()
    }

    /// Whether the volume was made anonymous. The mark is all the agent keeps about that: an anonymous volume
    /// is mounted, filled, measured and removed exactly as one with a name.
    pub(crate) fn is_anonymous(&self, name: &str) -> bool {
        self.exists(name) && self.root.join(name).join(ANONYMOUS).exists()
    }

    /// Makes an empty volume. `unchanged` if there is one already.
    pub(crate) fn create(
        &self,
        name: &str,
        owner: (u32, u32),
        mode: u32,
        anonymous: bool,
    ) -> Result<(), Fault> {
        if self.exists(name) {
            return Err(Fault::new(
                ErrorCode::Unchanged,
                format!("the volume {name} exists"),
            ));
        }
        let failed = |e| disk(format!("making the volume {name}"), e);
        let making = self.root.join(format!(".new.{name}"));
        let _ = fs::remove_dir_all(&making);
        fs::DirBuilder::new()
            .mode(0o701)
            .create(&making)
            .map_err(failed)?;
        let data = making.join("_data");
        fs::create_dir(&data).map_err(failed)?;
        std::os::unix::fs::chown(&data, Some(owner.0), Some(owner.1)).map_err(failed)?;
        fs::set_permissions(&data, fs::Permissions::from_mode(mode & 0o7777)).map_err(failed)?;
        if anonymous {
            File::create(making.join(ANONYMOUS))
                .and_then(|mark| mark.sync_all())
                .map_err(failed)?;
        }
        sync(&data).and_then(|()| sync(&making)).map_err(failed)?;
        // A leftover directory of the name without `_data` in it is not a volume; make way.
        let _ = fs::remove_dir_all(self.root.join(name));
        fs::rename(&making, self.root.join(name))
            .and_then(|()| sync(&self.root))
            .map_err(failed)
    }

    /// Makes the volume if it is not there, as root's and 0755: what the first mount of a name does.
    pub(crate) fn ensure(&self, name: &str) -> Result<(), Fault> {
        match self.create(name, (0, 0), 0o755, false) {
            Err(fault) if fault.code != ErrorCode::Unchanged => Err(fault),
            _ => Ok(()),
        }
    }

    /// Removes the volume and everything in it.
    pub(crate) fn remove(&self, name: &str) -> Result<(), Fault> {
        if !self.root.join(name).is_dir() {
            return Err(Fault::new(
                ErrorCode::NotFound,
                format!("get {name}: no such volume"),
            ));
        }
        remove_tree(&self.root, name).map_err(|e| disk(format!("removing the volume {name}"), e))
    }

    /// The names of the volumes there are, sorted.
    pub(crate) fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.root).into_iter().flatten().flatten();
        let mut names: Vec<String> = entries
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| !name.starts_with('.') && self.exists(name))
            .collect();
        names.sort();
        names
    }

    /// The disk space of a volume's files: the sum of their allocated blocks, found by walking them, which is
    /// one `lstat` a file. After [`SIZE_WALK`] files it stops, and the sum is a lower bound.
    fn size(&self, name: &str) -> (u64, bool) {
        let (mut bytes, mut seen) = (0u64, 0u64);
        let mut pending = vec![self.data(name)];
        while let Some(dir) = pending.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(meta) = entry.metadata() else { continue };
                seen += 1;
                bytes += meta.blocks() * 512;
                if seen >= SIZE_WALK {
                    return (bytes, false);
                }
                if meta.is_dir() {
                    pending.push(entry.path());
                }
            }
        }
        (bytes, true)
    }

    /// Every volume (with its size if asked), and the disk's size and free space.
    pub(crate) fn list(&self, sizes: bool) -> Result<(Vec<VolumeListing>, u64, u64), Fault> {
        let volumes = self.names().into_iter().map(|name| {
            let (bytes, complete) = if sizes { self.size(&name) } else { (0, true) };
            VolumeListing {
                anonymous: self.is_anonymous(&name),
                name,
                used_by: Vec::new(),
                bytes: sizes.then_some(bytes),
                complete,
            }
        });
        let stat =
            rustix::fs::statvfs(&self.root).map_err(|e| disk("asking how full it is", e.into()))?;
        // What is free for a container: not counting the blocks kept back for the agent.
        Ok((
            volumes.collect(),
            stat.f_blocks * stat.f_frsize,
            stat.f_bavail * stat.f_frsize,
        ))
    }

    /// Whether a volume has nothing in it, or was cut off while being filled (which is the same thing).
    fn wants_content(&self, name: &str) -> bool {
        self.root.join(name).join(".copying").exists()
            || fs::read_dir(self.data(name)).is_ok_and(|mut entries| entries.next().is_none())
    }

    /// Copy-up: if the volume is empty, fills it with what the image has at `at` (a path of the container,
    /// resolved inside the container's root whatever symlinks the image holds), owner and mode of the directory
    /// included. A volume with anything in it is not touched. An image with no directory there gives nothing.
    pub(crate) fn fill_from(
        &self,
        name: &str,
        container_root: &Path,
        at: &str,
    ) -> Result<(), Fault> {
        if !self.wants_content(name) {
            return Ok(());
        }
        let failed = |e: io::Error| {
            disk(
                format!("copying the image's {at} into the volume {name}"),
                e,
            )
        };
        let root = File::open(container_root).map_err(failed)?;
        let relative = at.trim_start_matches('/');
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let source = match openat2(
            &root,
            if relative.is_empty() { "." } else { relative },
            flags,
            Mode::empty(),
            ResolveFlags::IN_ROOT,
        ) {
            Ok(source) => source,
            // Nothing there in the image, or not a directory: nothing to copy.
            Err(_) => return Ok(()),
        };
        let data = self.data(name);
        let marker = self.root.join(name).join(".copying");
        if is_empty(&source) && !marker.exists() {
            // The usual case (postgres's, redis's, mysql's `VOLUME` is an empty directory): nothing to copy but
            // the directory's owner, mode and times, so no marker and one flush of the directory itself. A cut
            // before that flush leaves the volume empty, and an empty volume is filled again at the next start.
            // With the marker and the whole file system's flush below, this was 19-33 ms of a postgres start on
            // a Linux host (6.8, 3 Dec), and more with other programs' writes waiting there.
            let target: OwnedFd = File::open(&data).map_err(failed)?.into();
            without_the_reserve(|| {
                copy_tree(&source, &target)?;
                as_dockers_init_layer(&data, at)
            })
            .map_err(failed)?;
            return sync(&data).map_err(failed);
        }
        if marker.exists() {
            // Cut off mid-copy last time: back to empty, keeping the directory itself.
            for entry in fs::read_dir(&data).map_err(failed)?.flatten() {
                let path = entry.path();
                let gone = if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    fs::remove_dir_all(&path)
                } else {
                    fs::remove_file(&path)
                };
                gone.map_err(failed)?;
            }
        }
        File::create(&marker)
            .and_then(|file| file.sync_all())
            .map_err(failed)?;
        sync(&self.root.join(name)).map_err(failed)?;
        let target: OwnedFd = File::open(&data).map_err(failed)?.into();
        without_the_reserve(|| {
            copy_tree(&source, &target)?;
            as_dockers_init_layer(&data, at)
        })
        .map_err(failed)?;
        // Everything copied is on the disk before the marker goes: without the marker the volume is whole. The
        // data disk of a VM is the agent's own and is flushed whole; on a Linux host the data directory is on
        // the host's own file system, whose flush would wait for every other program's writes too, so there
        // the copy alone is flushed, file by file.
        if crate::linux::on_host() {
            sync_tree(&data).map_err(failed)?;
        } else {
            rustix::fs::syncfs(&target).map_err(|e| failed(e.into()))?;
        }
        fs::remove_file(&marker)
            .and_then(|()| sync(&self.root.join(name)))
            .map_err(failed)
    }
}
