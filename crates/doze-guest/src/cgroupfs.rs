//! A container's cgroup v2 directory: plain files, read and written through `std::fs` under a directory the
//! caller names. On Linux that is under `/sys/fs/cgroup`; in the unit tests it is a temporary directory with the
//! same file names, which is all a cgroup is from here.

use std::fs;
use std::io;
use std::path::Path;

use doze_containers_proto::guest::ContainerStats;
use doze_containers_proto::{ErrorCode, Fault};

fn host(what: &str, path: &Path, e: &io::Error) -> Fault {
    Fault::new(ErrorCode::Host, format!("{what} {}: {e}", path.display()))
}

fn read(dir: &Path, file: &str) -> Result<String, Fault> {
    let path = dir.join(file);
    fs::read_to_string(&path).map_err(|e| host("reading", &path, &e))
}

fn write(dir: &Path, file: &str, content: &str) -> Result<(), Fault> {
    let path = dir.join(file);
    fs::write(&path, content).map_err(|e| {
        Fault::new(
            ErrorCode::Host,
            format!("writing {content:?} to {}: {e}", path.display()),
        )
    })
}

/// A cgroup file name of the plan: one path part, no dots at the front.
fn file_name(name: &str) -> Result<(), Fault> {
    let fine = !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'));
    if fine {
        Ok(())
    } else {
        Err(Fault::new(
            ErrorCode::Invalid,
            format!("not a cgroup file: {name:?}"),
        ))
    }
}

/// Turns on, for the children of `parent`, every controller `parent` has. Returns the ones now on.
///
/// Each is asked for on its own: a kernel may have one that cannot be delegated, and the rest should still work.
///
/// # Errors
/// `parent` is not a cgroup that can be read.
pub fn enable_controllers(parent: &Path) -> Result<Vec<String>, Fault> {
    for controller in read(parent, "cgroup.controllers")?.split_whitespace() {
        let _ = write(parent, "cgroup.subtree_control", &format!("+{controller}"));
    }
    let on = read(parent, "cgroup.subtree_control")?;
    Ok(on.split_whitespace().map(str::to_owned).collect())
}

/// Makes the container's cgroup, new, and writes the plan's files in order.
///
/// A cgroup left from an earlier run of the same container is removed first, so its counters start at zero
/// (`pause` is for that removal, as in [`remove`]).
///
/// # Errors
/// The directory cannot be made, a file name is not one, or the kernel refuses a value; the fault names the file
/// and the value. Nothing is left behind.
pub fn create(
    dir: &Path,
    files: &[(String, String)],
    pause: &mut dyn FnMut(),
) -> Result<(), Fault> {
    for (name, _) in files {
        file_name(name)?;
    }
    if dir.exists() {
        remove(dir, pause)?;
    }
    fs::create_dir_all(dir).map_err(|e| host("making", dir, &e))?;
    write_plan(dir, files)
}

/// Writes the plan's files into a cgroup that exists; removes the cgroup if one is refused.
fn write_plan(dir: &Path, files: &[(String, String)]) -> Result<(), Fault> {
    // In a real cgroup the kernel makes every file; one that is not there is a feature the kernel lacks.
    let real = dir.join("cgroup.procs").exists();
    for (name, content) in files {
        let outcome = if real && !dir.join(name).exists() {
            if name.starts_with("memory.swap.") {
                // A kernel without swap has nothing to limit; runc passes over the setting too.
                continue;
            }
            let lacks =
                format!("the kernel has no cgroup file {name}: its controller is missing or off");
            Err(Fault::new(ErrorCode::Host, lacks))
        } else {
            write(dir, name, content)
        };
        if let Err(fault) = outcome {
            let _ = fs::remove_dir(dir);
            return Err(fault);
        }
    }
    Ok(())
}

/// How often [`remove`] looks again before giving up.
pub const TRIES: u32 = 2_000;

/// Removes the container's cgroup. A cgroup whose last process has just died stays busy for a moment, so a busy
/// answer is asked again after `pause`, up to [`TRIES`] times. A cgroup that is not there is fine.
///
/// # Errors
/// Still busy (something runs in it), or the kernel refused.
pub fn remove(dir: &Path, pause: &mut dyn FnMut()) -> Result<(), Fault> {
    remove_children(dir, 0);
    let mut last = None;
    for _ in 0..TRIES {
        match fs::remove_dir(dir) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::ResourceBusy => {
                last = Some(e);
                pause();
            }
            Err(e) => return Err(host("removing", dir, &e)),
        }
    }
    let e = last.unwrap_or_else(|| io::Error::from(io::ErrorKind::ResourceBusy));
    Err(host("removing", dir, &e))
}

/// Removes the cgroups under `dir`, deepest first: a container that may write its cgroup tree (a privileged
/// one) can have made some, and a cgroup with children cannot be removed. Only directories are removed, and
/// only empty ones (`rmdir`); nothing is deleted. A child that is still busy is found out by the caller, whose
/// own `rmdir` then fails.
fn remove_children(dir: &Path, depth: u8) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        // `file_type` does not follow symlinks; a cgroup tree has none, and a test directory might.
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) && depth < 32 {
            remove_children(&entry.path(), depth + 1);
            let _ = fs::remove_dir(entry.path());
        }
    }
}

/// The number after `key` in a flat keyed file (`cpu.stat`, `memory.events`, `cgroup.events`).
#[must_use]
pub fn keyed(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let (name, value) = line.split_once(' ')?;
        (name == key).then(|| value.trim().parse().ok())?
    })
}

/// Freezes or thaws the cgroup and waits until `cgroup.events` says it is so.
///
/// `events` gives the contents of the cgroup's `cgroup.events`: at once the first time, and after that only when
/// the kernel says the file has changed (on Linux, `poll` for `POLLPRI` on it; there is no timer and no retry
/// loop). It gives `None` when it has waited as long as it will.
///
/// # Errors
/// The kernel refused, or the cgroup did not get there.
pub fn set_frozen(
    dir: &Path,
    frozen: bool,
    events: &mut dyn FnMut() -> Option<String>,
) -> Result<(), Fault> {
    let want = u64::from(frozen);
    write(dir, "cgroup.freeze", if frozen { "1" } else { "0" })?;
    while let Some(text) = events() {
        if keyed(&text, "frozen") == Some(want) {
            return Ok(());
        }
    }
    let state = if frozen { "freeze" } else { "thaw" };
    Err(Fault::new(
        ErrorCode::Host,
        format!("the cgroup {} did not {state}", dir.display()),
    ))
}

/// Whether the kernel has killed a process of the cgroup for memory (`oom_kill` in `memory.events`). A cgroup
/// with no memory controller has not.
#[must_use]
pub fn oom_killed(dir: &Path) -> bool {
    read(dir, "memory.events").is_ok_and(|text| keyed(&text, "oom_kill").unwrap_or(0) > 0)
}

/// The processes in the cgroup, as the agent numbers them.
///
/// # Errors
/// `cgroup.procs` cannot be read.
pub fn pids(dir: &Path) -> Result<Vec<u32>, Fault> {
    Ok(read(dir, "cgroup.procs")?
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .collect())
}

/// Kills every process in the cgroup at once (`cgroup.kill`).
///
/// # Errors
/// The kernel has no `cgroup.kill` (before 5.14) or refused.
pub fn kill_all(dir: &Path) -> Result<(), Fault> {
    write(dir, "cgroup.kill", "1")
}

/// The sum over the devices of `io.stat` (`254:16 rbytes=4096 wbytes=8192 …`) of what follows `key`, its `=` included.
/// A device made of others (a device mapper's, on a Linux host) counts beside them, as it does in Docker's figures.
fn over_devices(text: &str, key: &str) -> u64 {
    let mut sum = 0_u64;
    for value in text
        .split_whitespace()
        .filter_map(|pair| pair.strip_prefix(key))
    {
        sum = sum.saturating_add(value.parse().unwrap_or(0));
    }
    sum
}

/// The one number in a file of the cgroup; 0 for one that is not there (its controller is off).
fn number(dir: &Path, file: &str) -> u64 {
    let text = read(dir, file).unwrap_or_default();
    text.trim().parse().unwrap_or(0)
}

/// What the container uses. A controller that is off counts as zero, but for the disk's: that one says nothing.
///
/// # Errors
/// The cgroup is not there.
pub fn stats(dir: &Path, container: &str) -> Result<ContainerStats, Fault> {
    if !dir.is_dir() {
        return Err(Fault::new(
            ErrorCode::Host,
            format!("no cgroup at {}", dir.display()),
        ));
    }
    let cpu = read(dir, "cpu.stat").unwrap_or_default();
    // Empty until its first read or write.
    let (read_bytes, written_bytes) = match read(dir, "io.stat") {
        Ok(io) => (
            Some(over_devices(&io, "rbytes=")),
            Some(over_devices(&io, "wbytes=")),
        ),
        Err(_) => (None, None),
    };
    Ok(ContainerStats {
        container: container.to_owned(),
        memory_bytes: number(dir, "memory.current"),
        cpu_usec: keyed(&cpu, "usage_usec").unwrap_or(0),
        pids: u32::try_from(number(dir, "pids.current")).unwrap_or(0),
        rx_bytes: None,
        tx_bytes: None,
        read_bytes,
        written_bytes,
    })
}

#[cfg(test)]
#[path = "cgroupfs_tests.rs"]
mod tests;
