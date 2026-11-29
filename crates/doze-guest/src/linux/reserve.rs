//! Mount points out of the data disk's reserve: how a container still starts on a disk another one filled.
//!
//! ext4 keeps blocks back (1% here) for whoever has `CAP_SYS_RESOURCE`, the mount's `resuid`, or its `resgid`
//! among their groups. The agent has the capability, so `prepare` and its own bookkeeping work on a full
//! disk. A container's mount points do not: they are made through its overlayfs, which writes to the upper
//! layer as whoever mounted it *without* `CAP_SYS_RESOURCE` (the kernel takes it away on purpose), so on a
//! full disk the directory for a volume at a new path, or `/etc` for a `resolv.conf` the image lacks, could
//! not be made, and `start` failed with "no space left on device".
//!
//! What works, and is done here only when the disk is short ([`A_START_NEEDS`]) and something is missing:
//! the container is not running, so its root can be unmounted; it is mounted again by a thread whose groups
//! are the reserve's group, which makes that overlayfs one that may use the reserve (the group is not a
//! capability, and stays); the agent makes the mount points through it, with the child's own function, so
//! overlayfs copies up the parents with the image's owners and modes as it would have; then that mount goes
//! and the root is mounted as always, with no way to the reserve, before anything of the container runs.
//!
//! Nothing here can be raced by the container that filled the disk: the reserve was never its to take. (A
//! file deleted to make room would be: a writer that tries again takes freed blocks within microseconds.)

use std::fs::File;
use std::os::fd::AsFd;
use std::path::Path;

use doze_containers_proto::Fault;
use doze_runspec::RunPlan;
use rustix::fs::Gid;
use rustix::io::Errno;
use rustix::mount::{UnmountFlags, unmount};

use crate::diskfull::A_START_NEEDS;
use crate::ids::Layout;
use crate::linux::datadisk::RESERVED_FOR;
use crate::linux::diskwatch::level;
use crate::linux::rootfs::{Stack, overlay};
use crate::linux::tree::{ensure, resolve};
use crate::linux::{host, log};
use crate::mountpoints::{Kind, Wanted, wanted};
use crate::steps::steps;

/// The mount points of `all` that are not there under `root`, each with whether it is to be a file.
fn missing(root: &Path, all: Vec<Wanted>) -> Vec<(Wanted, bool)> {
    let Ok(root) = File::open(root) else {
        return Vec::new();
    };
    let mut absent = Vec::new();
    for want in all {
        if !matches!(
            resolve(root.as_fd(), &want.at, want.strict),
            Err(Errno::NOENT)
        ) {
            continue;
        }
        let file = match &want.kind {
            Kind::Directory => false,
            Kind::File => true,
            Kind::Like(source) => match std::fs::metadata(source) {
                Ok(meta) => !meta.is_dir(),
                // A source that is not there is the child's to report.
                Err(_) => continue,
            },
        };
        absent.push((want, file));
    }
    absent
}

/// Mounts the container's root as an overlayfs that may use the disk's reserve: made by a thread that has the
/// reserve's group, and only that thread has it, for as long as this call.
fn overlay_with_reserve(stack: &Stack, root: &Path) -> Result<(), Errno> {
    std::thread::scope(|scope| {
        let mounting = scope.spawn(|| {
            rustix::thread::set_thread_groups(&[Gid::from_raw(RESERVED_FOR)])?;
            overlay(&stack.lowers, &stack.writable, root)
        });
        mounting.join().unwrap_or(Err(Errno::IO))
    })
}

/// If the data disk is short of room, makes the mount points (and the working directory) that `plan` needs
/// on the container's root and that are not there, out of the disk's reserve. On a disk with room, for a
/// root that is not on the disk, and when nothing is missing, this is one `statvfs` and nothing else.
///
/// # Errors
/// The root could not be mounted again as it was. A mount point that could not be made is not an error
/// here: the child will come to it and say what the kernel said.
pub(crate) fn mount_points(
    layout: &Layout,
    id: &str,
    stack: &Stack,
    plan: &RunPlan,
) -> Result<(), Fault> {
    let Some(data) = layout.data.as_ref().filter(|_| stack.on_disk) else {
        return Ok(());
    };
    if level(data).is_none_or(|(_, free)| free >= A_START_NEEDS) {
        return Ok(());
    }
    let root = layout.root(id);
    let absent = missing(&root, wanted(&steps(plan)?, &plan.process.working_dir));
    if absent.is_empty() || unmount(&root, UnmountFlags::empty()).is_err() {
        // Nothing to make; or the root is held by something, and the child will try as it always did.
        return Ok(());
    }
    let again = |e| {
        host(
            "mounting the container's root again",
            std::io::Error::from(e),
        )
    };
    if overlay_with_reserve(stack, &root).is_ok() {
        let made = File::open(&root).map(|top| {
            let done = |(want, file): &(Wanted, bool)| {
                ensure(top.as_fd(), &want.at, *file, want.strict).is_ok()
            };
            absent.iter().filter(|one| done(one)).count()
        });
        log(&format!(
            "the data disk is full: made {} of {} mount points for {id} out of the reserve",
            made.unwrap_or(0),
            absent.len()
        ));
        unmount(&root, UnmountFlags::empty()).map_err(again)?;
    }
    overlay(&stack.lowers, &stack.writable, &root).map_err(again)
}
