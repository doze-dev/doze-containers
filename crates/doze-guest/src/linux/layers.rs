//! EROFS layer files on a Linux host: how they are mounted, and one mount of each shared by every container that
//! stacks it.
//!
//! **How.** A kernel with `EROFS_FS_BACKED_BY_FILE` (Linux 6.12 and later, where the distribution turned it on)
//! mounts the file itself. Any other kernel says `ENOTBLK`, and the file is then put behind a loop device
//! (`LOOP_CONFIGURE`, Linux 5.8; read-only, direct I/O, autoclear: the device lets go of the file when the mount
//! is gone) and the device is mounted. Which of the two this kernel does is learned from its first answer, by what
//! it does and not by its version, and said once in the agent's log; [`method`] tells it afterwards.
//!
//! **Shared.** In the VM each container mounts its own layers. On a host one mount per layer file serves every
//! container that stacks it, under `<state>/layers/<n>`: one page cache per layer, not one per container, and
//! no loop device per layer per container. A mount is held while any container prepared on it is held, and kept
//! for [`LINGER`] after the last one is released (its page cache with it), then unmounted (its loop device then
//! goes by itself). A layer file the host replaced under the same name is a new file (another inode) and gets its
//! own mount; one removed or replaced is let go of at the next look.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use doze_containers_proto::{ErrorCode, Fault};
use rustix::io::Errno;
use rustix::mount::{MountFlags, UnmountFlags, mount, unmount};

use crate::ids::shown;
use crate::linux::{host, log};
use crate::sys;

/// What this kernel does with an EROFS image file: not known yet, mounted as a file, through a loop device.
static METHOD: AtomicU8 = AtomicU8::new(UNKNOWN);
const UNKNOWN: u8 = 0;
const FILE: u8 = 1;
const LOOP: u8 = 2;

/// What the engine found when it probed this kernel (`--layer-mounts file|loop`): the first mount then needs no
/// trial. A wrong guess costs one refused call; the kernel's answer still decides.
pub(crate) fn assume(method: &str) {
    match method {
        "file" => METHOD.store(FILE, Ordering::Relaxed),
        "loop" => METHOD.store(LOOP, Ordering::Relaxed),
        _ => {}
    }
}

fn learned(method: u8) {
    if METHOD.swap(method, Ordering::Relaxed) != method {
        log(&format!(
            "layers: {} (decided by the kernel's answer to the first mount)",
            match method {
                FILE => "this kernel mounts EROFS image files directly (file-backed EROFS)",
                _ =>
                    "this kernel cannot mount an EROFS image from a file; layers go through loop devices",
            }
        ));
    }
}

const READ_ONLY: MountFlags = MountFlags::RDONLY
    .union(MountFlags::NODEV)
    .union(MountFlags::NOSUID);

/// Mounts the EROFS image `file` at `at`: as a file where the kernel can, else through a loop device.
///
/// # Errors
/// Neither way works; the fault names the file and the kernel's answer.
pub(crate) fn mount_file(file: &Path, at: &Path) -> Result<(), Fault> {
    if METHOD.load(Ordering::Relaxed) != LOOP {
        // Direct I/O: without it every page is held twice, once as the file's and once as EROFS's.
        // `DOZE_LAYERS_CACHED=1` reads the file through the host's page cache instead, for a measurement only.
        let direct = std::env::var_os("DOZE_LAYERS_CACHED")
            .is_none()
            .then_some(c"directio");
        let mounted = match mount(file, at, "erofs", READ_ONLY, direct) {
            Err(Errno::INVAL) => mount(file, at, "erofs", READ_ONLY, None::<&std::ffi::CStr>),
            other => other,
        };
        match mounted {
            Ok(()) => {
                learned(FILE);
                return Ok(());
            }
            Err(Errno::NOTBLK) => learned(LOOP),
            Err(e) => {
                return Err(host(
                    format!("mounting the layer {} as EROFS", shown(file)),
                    e,
                ));
            }
        }
    }
    through_loop(file, at)
}

/// Attaches `file` to a free loop device and mounts the device at `at`. The device is set to let go of the file
/// when its last user (the mount) is gone, so nothing is left to detach.
fn through_loop(file: &Path, at: &Path) -> Result<(), Fault> {
    let image = File::open(file).map_err(|e| host(format!("opening {}", shown(file)), e))?;
    let control = File::options()
        .read(true)
        .write(true)
        .open("/dev/loop-control")
        .map_err(|e| {
            Fault::new(
                ErrorCode::Unsupported,
                format!(
                    "this kernel mounts EROFS layers only from a block device, and loop devices are not available (/dev/loop-control: {e}); load the `loop` module"
                ),
            )
        })?;
    let name = CString::new(file.as_os_str().as_encoded_bytes()).unwrap_or_default();
    let mut flags = sys::LO_FLAGS_READ_ONLY | sys::LO_FLAGS_AUTOCLEAR | sys::LO_FLAGS_DIRECT_IO;
    // Another process may take the free device between the question and the attach (EBUSY): ask again.
    for _ in 0..32 {
        let number = sys::loop_free(control.as_fd())
            .map_err(|e| host("asking /dev/loop-control for a free loop device", e))?;
        let path = PathBuf::from(format!("/dev/loop{number}"));
        let device =
            File::open(&path).map_err(|e| host(format!("opening {}", path.display()), e))?;
        let attached = match sys::loop_configure(device.as_fd(), image.as_fd(), flags, &name) {
            // A file system under the image that cannot do direct I/O at the loop's block size: cached I/O.
            Err(e)
                if e.raw_os_error() == Some(libc::EINVAL)
                    && flags & sys::LO_FLAGS_DIRECT_IO != 0 =>
            {
                flags &= !sys::LO_FLAGS_DIRECT_IO;
                sys::loop_configure(device.as_fd(), image.as_fd(), flags, &name)
            }
            other => other,
        };
        match attached {
            Ok(()) => {
                // The mount holds the device from here; dropping `device` after it leaves the mount as its only
                // user, so the device is let go of when the mount is.
                return mount(&path, at, "erofs", READ_ONLY, None::<&std::ffi::CStr>).map_err(
                    |e| {
                        host(
                            format!(
                                "mounting the layer {} as EROFS through {}",
                                shown(file),
                                path.display()
                            ),
                            e,
                        )
                    },
                );
            }
            Err(e) if e.raw_os_error() == Some(libc::EBUSY) => {}
            Err(e) => {
                return Err(host(
                    format!("attaching {} to {}", shown(file), path.display()),
                    e,
                ));
            }
        }
    }
    Err(Fault::new(
        ErrorCode::Host,
        "every free loop device was taken by another process before it could be used",
    ))
}

/// One layer file's shared mount.
struct Held {
    at: PathBuf,
    users: BTreeSet<String>,
    /// Since when no container has stacked it; `None` while one does.
    unused_since: Option<Instant>,
}

/// How long a layer mount no container uses is kept. Its page cache goes with the mount: kept, the next
/// container of the same image starts from memory (postgres:16's `postgres --version`, 1 Dec: 42 ms with the
/// mounts taken down after each run, against what Kiri's unpacked files give from the host's page cache). The
/// cache is the kernel's to reclaim under pressure meanwhile. A file the host removed or replaced (`docker rmi`,
/// a rebuilt layer) is let go of at the next look, so its space is not held.
const LINGER: Duration = Duration::from_secs(600);

/// The shared mounts, by layer file (its path and which file it is).
static SHARED: Mutex<BTreeMap<(PathBuf, u64, u64), Held>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicU64 = AtomicU64::new(0);
static SWEEPER: std::sync::Once = std::sync::Once::new();

/// Whether the file a mount was made of is still the file at its path.
fn still_there(key: &(PathBuf, u64, u64)) -> bool {
    std::fs::metadata(&key.0).is_ok_and(|m| (m.dev(), m.ino()) == (key.1, key.2))
}

/// Takes down every mount no container uses that has lingered long enough, or whose file is gone or replaced.
fn sweep(shared: &mut BTreeMap<(PathBuf, u64, u64), Held>, now: Instant) {
    let done: Vec<_> = shared
        .iter()
        .filter(|(key, held)| {
            held.unused_since
                .is_some_and(|since| now.duration_since(since) >= LINGER || !still_there(key))
        })
        .map(|(key, _)| key.clone())
        .collect();
    for key in done {
        if let Some(held) = shared.remove(&key) {
            // A busy mount (something still holds a file of it) is detached and goes when it is let go of.
            if unmount(&held.at, UnmountFlags::NOFOLLOW).is_err() {
                let _ = unmount(&held.at, UnmountFlags::NOFOLLOW | UnmountFlags::DETACH);
            }
            let _ = std::fs::remove_dir(&held.at);
        }
    }
}

/// The directory where `file` is mounted for container `id`: the shared mount, made by this call if there is
/// none yet.
///
/// # Errors
/// The file cannot be looked at, or mounted.
pub(crate) fn acquire(state: &Path, id: &str, file: &Path) -> Result<PathBuf, Fault> {
    SWEEPER.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("layer-sweep".into())
            .stack_size(64 * 1024)
            .spawn(|| {
                loop {
                    std::thread::sleep(Duration::from_secs(60));
                    sweep(
                        &mut SHARED.lock().unwrap_or_else(PoisonError::into_inner),
                        Instant::now(),
                    );
                }
            });
    });
    let meta =
        std::fs::metadata(file).map_err(|e| host(format!("looking at {}", shown(file)), e))?;
    let key = (file.to_path_buf(), meta.dev(), meta.ino());
    let mut shared = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
    sweep(&mut shared, Instant::now());
    if let Some(held) = shared.get_mut(&key) {
        held.users.insert(id.to_owned());
        held.unused_since = None;
        return Ok(held.at.clone());
    }
    let at = state
        .join("layers")
        .join(NEXT.fetch_add(1, Ordering::Relaxed).to_string());
    std::fs::create_dir_all(&at).map_err(|e| host(format!("making {}", shown(&at)), e))?;
    if let Err(fault) = mount_file(file, &at) {
        let _ = std::fs::remove_dir(&at);
        return Err(fault);
    }
    shared.insert(
        key,
        Held {
            at: at.clone(),
            users: BTreeSet::from([id.to_owned()]),
            unused_since: None,
        },
    );
    Ok(at)
}

/// Container `id` no longer stacks anything: each shared mount it was the last user of starts to linger.
pub(crate) fn release(id: &str) {
    let mut shared = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
    let now = Instant::now();
    for held in shared.values_mut() {
        if held.users.remove(id) && held.users.is_empty() {
            held.unused_since = Some(now);
        }
    }
    sweep(&mut shared, now);
}

/// Every layer mount no container uses is taken down now: the agent is stopping.
pub(crate) fn release_all() {
    let mut shared = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
    let far = Instant::now() + LINGER;
    for held in shared.values_mut() {
        held.unused_since.get_or_insert(far - LINGER);
    }
    sweep(&mut shared, far);
}
