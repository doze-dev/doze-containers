//! Process 1 makes Rosetta the kernel's interpreter for x86-64 programs, if the host shared it.
//!
//! Three steps, each of which may find nothing to do: mount the virtio-fs share the host tagged
//! [`translate::TAG`], mount `binfmt_misc`, and write the registration line. The share is mounted in the
//! agent's own mount namespace only; the kernel opens the translator at registration (the `F` flag) and uses
//! that open file for every x86-64 program from then on, in whatever root the program lives.

use std::fs;
use std::path::Path;

use rustix::io::Errno;
use rustix::mount::{MountFlags, mount};

use crate::translate::{self, BINFMT, INTERPRETER, MOUNT, NAME, TAG, Translation};

/// Mounts the share read-only. `Ok(false)` when the host shared nothing under the tag.
fn share() -> Result<bool, String> {
    fs::create_dir_all(MOUNT).map_err(|e| format!("mkdir {MOUNT}: {e}"))?;
    // Not `noexec`: the kernel executes the translator from here. Not writable: nothing of the agent's writes
    // to the host through this share.
    let flags = MountFlags::RDONLY | MountFlags::NOSUID | MountFlags::NODEV;
    match mount(TAG, MOUNT, "virtiofs", flags, None) {
        Ok(()) => Ok(true),
        // The kernel's answer for a tag no device carries.
        Err(Errno::INVAL) => Ok(false),
        Err(Errno::NODEV) => Err("this kernel has no virtio-fs (CONFIG_VIRTIO_FS)".to_owned()),
        Err(error) => Err(format!("mounting the share: {error}")),
    }
}

fn register() -> Result<(), String> {
    if !Path::new(INTERPRETER).is_file() {
        return Err(format!("the share has no translator at {INTERPRETER}"));
    }
    if !Path::new(BINFMT).is_dir() {
        return Err("this kernel has no binfmt_misc (CONFIG_BINFMT_MISC)".to_owned());
    }
    let quiet = MountFlags::NOSUID | MountFlags::NOEXEC | MountFlags::NODEV;
    match mount("binfmt_misc", BINFMT, "binfmt_misc", quiet, None) {
        Ok(()) | Err(Errno::BUSY) => {}
        Err(error) => return Err(format!("mounting binfmt_misc: {error}")),
    }
    let line = translate::registration(NAME, INTERPRETER)?;
    // One write of the whole line: the kernel parses what a single write hands it.
    fs::write(format!("{BINFMT}/register"), line)
        .map_err(|e| format!("the kernel refused the registration: {e}"))?;
    let entry = fs::read_to_string(format!("{BINFMT}/{NAME}")).unwrap_or_default();
    if translate::registered(&entry, INTERPRETER) {
        Ok(())
    } else {
        Err(format!("the kernel's entry is not in force: {entry:?}"))
    }
}

/// Sets translation up, once, at boot. Never fatal: without it the agent runs its own architecture only, and
/// `ready` says which.
pub(crate) fn start() -> Translation {
    match share() {
        Ok(false) => Translation::NotShared,
        Ok(true) => match register() {
            Ok(()) => Translation::On,
            Err(why) => Translation::Failed(why),
        },
        Err(why) => Translation::Failed(why),
    }
}
