//! Giving the data disk's free space back to the Mac: the thread that trims when [`crate::trims`] says so.
//!
//! A trim is `syncfs` then `FITRIM` of the whole file system. The `syncfs` first commits the journal: blocks
//! freed by a transaction that is not committed yet are still held, and a trim before the commit would pass them
//! over (the delete of a gigabyte a moment ago would stay on the Mac until the next trim).
//!
//! In between, in a VM, the helper is asked to put what was committed on the medium of the Mac's drive (`vmm/imageflush.swift`,
//! vsock port [`FLUSH_PORT`]), and with no such answer nothing is trimmed: a block given back is gone at once, and with the
//! change that freed it lost in a power cut its file would be there again, empty. A file deleted between that answer and
//! the trim is not covered: a few milliseconds, longer on a very large disk.
//!
//! Kicked ([`kick`]) when a container's process ends, a container is removed or a volume is removed; also when
//! the engine asks (`trim`, at once).

use std::fs::File;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use doze_containers_proto::{ErrorCode, Fault};

use crate::linux::conn::Conn;
use crate::linux::{host, log};
use crate::sys;
use crate::trims::{Next, Trims};

/// The helper's vsock port for that flush. It answers one byte once it is done: 0 if it worked.
const FLUSH_PORT: u32 = 10_245;
/// How long the answer is waited for. A flush takes about 4 ms, and longer behind a large write.
const FLUSH_WAIT: Duration = Duration::from_secs(30);

fn on_the_medium() -> io::Result<()> {
    let socket = rustix::net::socket_with(
        rustix::net::AddressFamily::VSOCK,
        rustix::net::SocketType::STREAM,
        rustix::net::SocketFlags::CLOEXEC,
        None,
    )?;
    sys::vsock_connect_host(socket.as_fd(), FLUSH_PORT)?;
    let conn = Conn::from_fd(socket);
    conn.read_within(Some(FLUSH_WAIT));
    let mut answer = [1u8];
    if conn.read(&mut answer)? == 1 && answer == [0] {
        Ok(())
    } else {
        Err(io::Error::other("the Mac's drive did not take it"))
    }
}

/// One trim at a time: the thread's and the engine's ask do not overlap.
static TRIMMING: Mutex<()> = Mutex::new(());

/// The trimming thread's state, once it runs.
static THREAD: OnceLock<Arc<(Mutex<Trims>, Condvar)>> = OnceLock::new();

/// Trims the file system mounted at `data`. Gives the bytes the file system said it trimmed (an upper bound
/// of what the Mac gets back: ext4 counts every free extent it passed to the device).
pub(crate) fn now(data: &Path) -> Result<u64, Fault> {
    let _one = TRIMMING.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = File::open(data).map_err(|e| host(format!("opening {}", data.display()), e))?;
    rustix::fs::syncfs(dir.as_fd()).map_err(|e| host("committing the data disk", e))?;
    if !crate::linux::on_host() {
        on_the_medium().map_err(|e| host("flushing the data disk before a trim", e))?;
    }
    sys::fitrim(dir.as_fd()).map_err(|e| match e.raw_os_error() {
        // EOPNOTSUPP, or ENOTTY from a file system with no FITRIM at all (the overlayfs a test container's data
        // directory is on, in CI): either way this disk takes no trims.
        Some(95 | 25) => Fault::new(
            ErrorCode::Unsupported,
            "the data disk does not take trim requests",
        ),
        _ => host("trimming the data disk", e),
    })
}

/// Something that may have freed blocks of the data disk happened. Cheap; does nothing without a data disk.
pub(crate) fn kick() {
    if let Some(thread) = THREAD.get() {
        let (state, wake) = &**thread;
        state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .kick(Instant::now());
        wake.notify_one();
    }
}

/// Sectors written to the block device that holds `data` (`/sys/dev/block/MAJ:MIN/stat`, the seventh field).
/// `None` for a directory that is not on a block device of its own (the agent on a Linux host).
fn written(data: &Path) -> Option<u64> {
    let dev = std::fs::metadata(data).ok()?.dev();
    let (major, minor) = (rustix::fs::major(dev), rustix::fs::minor(dev));
    let stat = std::fs::read_to_string(format!("/sys/dev/block/{major}:{minor}/stat")).ok()?;
    stat.split_whitespace().nth(6)?.parse().ok()
}

/// Starts the trimming thread for the data disk at `data`.
pub(crate) fn start(data: &Result<Option<PathBuf>, Fault>) {
    let Ok(Some(data)) = data else {
        return;
    };
    let data = data.clone();
    let thread = Arc::new((
        Mutex::new(Trims::new(Instant::now(), written(&data))),
        Condvar::new(),
    ));
    if THREAD.set(Arc::clone(&thread)).is_err() {
        return;
    }
    std::thread::spawn(move || {
        let (state, wake) = &*thread;
        let mut trims = state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            match trims.look(Instant::now(), written(&data)) {
                Next::Trim => {
                    drop(trims);
                    match now(&data) {
                        Ok(bytes) if bytes >= 1 << 20 => log(&format!(
                            "trimmed the data disk: {} MiB given back",
                            bytes >> 20
                        )),
                        Ok(_) => {}
                        Err(fault) if fault.code == ErrorCode::Unsupported => {
                            // Said once; it will not take one later either.
                            log(&fault.message);
                            return;
                        }
                        Err(fault) => log(&fault.message),
                    }
                    trims = state.lock().unwrap_or_else(PoisonError::into_inner);
                    trims.trimmed(written(&data));
                }
                Next::Wait(wait) => {
                    trims = wake
                        .wait_timeout(trims, wait)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
            }
        }
    });
}
