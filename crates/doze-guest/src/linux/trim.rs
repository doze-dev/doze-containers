//! Giving the data disk's free space back to the Mac.
//!
//! The data disk is a sparse file on the Mac; a block the guest frees stays allocated there until the guest
//! says it holds nothing. The disk used to be mounted with `discard`, which says so for every block at the
//! moment it is freed: a delete of many small files then becomes a TRIM request for each, and small-file
//! writes and deletes were about twice as slow as Kiri's. Now the disk is mounted without it and the agent
//! trims the whole file system (`FITRIM`) itself:
//!
//! - every ten minutes, if blocks were freed since the last trim (the free space grew), and
//! - when the engine asks (`trim`), say before it reports the disk's size to the Mac or when it goes to sleep.
//!
//! A trim of a file system with nothing freed is quick (ext4 skips the groups it trimmed already and that have
//! not changed since).

use std::fs::File;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use doze_containers_proto::{ErrorCode, Fault};

use crate::linux::{host, log};
use crate::sys;

/// How often the agent looks whether there is something to give back.
const EVERY: Duration = Duration::from_secs(600);

/// One trim at a time: the periodic one and the engine's ask do not overlap.
static TRIMMING: Mutex<()> = Mutex::new(());

/// Trims the file system mounted at `data`. Gives the bytes the file system said it trimmed (an upper bound
/// of what the Mac gets back: ext4 counts every free extent it passed to the device).
pub(crate) fn now(data: &Path) -> Result<u64, Fault> {
    let _one = TRIMMING.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = File::open(data).map_err(|e| host(format!("opening {}", data.display()), e))?;
    sys::fitrim(dir.as_fd()).map_err(|e| match e.raw_os_error() {
        Some(95) => Fault::new(
            ErrorCode::Unsupported,
            "the data disk does not take trim requests",
        ),
        _ => host("trimming the data disk", e),
    })
}

fn free_bytes(data: &Path) -> Option<u64> {
    let stats = rustix::fs::statvfs(data).ok()?;
    Some(stats.f_bfree.saturating_mul(stats.f_frsize))
}

/// Starts the periodic trim for the data disk at `data`.
pub(crate) fn start(data: &Result<Option<PathBuf>, Fault>) {
    let Ok(Some(data)) = data else {
        return;
    };
    let data = Arc::new(data.clone());
    std::thread::spawn(move || {
        let mut free_then = free_bytes(&data).unwrap_or(0);
        loop {
            std::thread::sleep(EVERY);
            let Some(free) = free_bytes(&data) else {
                return;
            };
            if free > free_then {
                match now(&data) {
                    Ok(bytes) => log(&format!(
                        "trimmed the data disk: {} MiB given back",
                        bytes >> 20
                    )),
                    Err(fault) => log(&fault.message),
                }
            }
            free_then = free;
        }
    });
}
