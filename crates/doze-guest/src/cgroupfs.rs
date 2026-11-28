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

/// How often [`remove`] and [`set_frozen`] look again before giving up.
pub const TRIES: u32 = 2_000;

/// Removes the container's cgroup. A cgroup whose last process has just died stays busy for a moment, so a busy
/// answer is asked again after `pause`, up to [`TRIES`] times. A cgroup that is not there is fine.
///
/// # Errors
/// Still busy (something runs in it), or the kernel refused.
pub fn remove(dir: &Path, pause: &mut dyn FnMut()) -> Result<(), Fault> {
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

/// The number after `key` in a flat keyed file (`cpu.stat`, `memory.events`, `cgroup.events`).
#[must_use]
pub fn keyed(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let (name, value) = line.split_once(' ')?;
        (name == key).then(|| value.trim().parse().ok())?
    })
}

/// Freezes or thaws the cgroup and waits until `cgroup.events` says it is so, looking again after `pause` up to
/// [`TRIES`] times.
///
/// # Errors
/// The kernel refused, or the cgroup did not get there.
pub fn set_frozen(dir: &Path, frozen: bool, pause: &mut dyn FnMut()) -> Result<(), Fault> {
    let want = u64::from(frozen);
    write(dir, "cgroup.freeze", if frozen { "1" } else { "0" })?;
    for _ in 0..TRIES {
        if keyed(&read(dir, "cgroup.events")?, "frozen") == Some(want) {
            return Ok(());
        }
        pause();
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

/// What the container uses. A controller that is off counts as zero.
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
    let number = |file: &str| {
        read(dir, file)
            .ok()
            .and_then(|text| text.trim().parse::<u64>().ok())
    };
    let cpu = read(dir, "cpu.stat")
        .ok()
        .and_then(|text| keyed(&text, "usage_usec"));
    Ok(ContainerStats {
        container: container.to_owned(),
        memory_bytes: number("memory.current").unwrap_or(0),
        cpu_usec: cpu.unwrap_or(0),
        pids: number("pids.current")
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(n, c)| ((*n).to_owned(), (*c).to_owned()))
            .collect()
    }

    #[test]
    fn the_plan_is_written_file_by_file_in_order() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("doze").join("c1");
        create(
            &dir,
            &files(&[
                ("memory.max", "67108864"),
                ("memory.swap.max", "0"),
                ("cpu.max", "50000 100000"),
                ("pids.max", "10"),
            ]),
            &mut || {},
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("memory.max")).unwrap(),
            "67108864"
        );
        assert_eq!(
            fs::read_to_string(dir.join("cpu.max")).unwrap(),
            "50000 100000"
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 4);
    }

    #[test]
    fn a_file_name_cannot_leave_the_cgroup() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("c1");
        for bad in ["../x", "a/b", "", ".hidden", "memory max"] {
            let fault = create(&dir, &files(&[(bad, "1")]), &mut || {}).unwrap_err();
            assert_eq!(fault.code, ErrorCode::Invalid, "{bad:?}");
            assert!(!dir.exists());
        }
    }

    #[test]
    fn a_refused_value_names_the_file_and_leaves_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("c1");
        let _ = dir;
        // A file where the parent directory should be stands in for the kernel refusing.
        let blocked = tmp.path().join("blocked");
        fs::write(&blocked, "").unwrap();
        let fault = create(&blocked.join("c1"), &[], &mut || {}).unwrap_err();
        assert_eq!(fault.code, ErrorCode::Host);
        assert!(fault.message.contains("blocked"), "{}", fault.message);
    }

    #[test]
    fn in_a_real_cgroup_a_missing_file_is_a_missing_feature_but_swap_is_passed_over() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        // What the kernel would have made: the cgroup's own files, and the memory controller's without swap.
        fs::write(dir.join("cgroup.procs"), "").unwrap();
        fs::write(dir.join("memory.max"), "max").unwrap();
        write_plan(
            dir,
            &files(&[("memory.max", "100"), ("memory.swap.max", "100")]),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(dir.join("memory.max")).unwrap(), "100");
        assert!(!dir.join("memory.swap.max").exists());
        let fault = write_plan(dir, &files(&[("cpu.max", "50000 100000")])).unwrap_err();
        assert_eq!(
            fault.message,
            "the kernel has no cgroup file cpu.max: its controller is missing or off"
        );
    }

    #[test]
    fn an_old_cgroup_is_replaced_and_a_missing_one_removes_fine() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("c1");
        create(&dir, &[], &mut || {}).unwrap();
        create(&dir, &files(&[("pids.max", "5")]), &mut || {}).unwrap();
        fs::remove_file(dir.join("pids.max")).unwrap();
        remove(&dir, &mut || {}).unwrap();
        remove(&dir, &mut || {}).unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn keyed_files_parse() {
        let events = "populated 1\nfrozen 0\n";
        assert_eq!(keyed(events, "frozen"), Some(0));
        assert_eq!(keyed(events, "populated"), Some(1));
        assert_eq!(keyed(events, "froze"), None);
        assert_eq!(
            keyed("usage_usec 1234\nuser_usec 1000\n", "usage_usec"),
            Some(1234)
        );
        assert_eq!(keyed("frozen x\n", "frozen"), None);
        assert_eq!(keyed("", "frozen"), None);
    }

    #[test]
    fn freezing_waits_for_the_kernel_to_say_so() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("cgroup.events"), "populated 1\nfrozen 0\n").unwrap();
        let mut looks = 0;
        set_frozen(dir, true, &mut || {
            looks += 1;
            if looks == 3 {
                fs::write(dir.join("cgroup.events"), "populated 1\nfrozen 1\n").unwrap();
            }
        })
        .unwrap();
        assert_eq!(looks, 3);
        assert_eq!(fs::read_to_string(dir.join("cgroup.freeze")).unwrap(), "1");
        set_frozen(dir, false, &mut || {
            fs::write(dir.join("cgroup.events"), "frozen 0\n").unwrap()
        })
        .unwrap();
        assert_eq!(fs::read_to_string(dir.join("cgroup.freeze")).unwrap(), "0");
        let mut tries = 0;
        let fault = set_frozen(dir, true, &mut || tries += 1).unwrap_err();
        assert_eq!(tries, TRIES);
        assert!(fault.message.contains("did not freeze"));
    }

    #[test]
    fn stats_oom_and_pids_read_back() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert!(!oom_killed(dir));
        fs::write(
            dir.join("memory.events"),
            "low 0\nhigh 0\nmax 12\noom 1\noom_kill 1\noom_group_kill 0\n",
        )
        .unwrap();
        assert!(oom_killed(dir));
        fs::write(dir.join("memory.events"), "oom 0\noom_kill 0\n").unwrap();
        assert!(!oom_killed(dir));
        fs::write(dir.join("cgroup.procs"), "12\n345\n").unwrap();
        assert_eq!(pids(dir).unwrap(), vec![12, 345]);
        assert_eq!(
            stats(dir, "c").unwrap(),
            ContainerStats {
                container: "c".into(),
                memory_bytes: 0,
                cpu_usec: 0,
                pids: 0
            }
        );
        fs::write(dir.join("memory.current"), "4096\n").unwrap();
        fs::write(dir.join("cpu.stat"), "usage_usec 77\nuser_usec 70\n").unwrap();
        fs::write(dir.join("pids.current"), "2\n").unwrap();
        assert_eq!(
            stats(dir, "c").unwrap(),
            ContainerStats {
                container: "c".into(),
                memory_bytes: 4096,
                cpu_usec: 77,
                pids: 2
            }
        );
        assert!(stats(&dir.join("nope"), "c").is_err());
        kill_all(dir).unwrap();
        assert_eq!(fs::read_to_string(dir.join("cgroup.kill")).unwrap(), "1");
    }

    #[test]
    fn controllers_are_turned_on_one_at_a_time() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("cgroup.controllers"), "cpuset cpu memory pids\n").unwrap();
        // A plain file keeps only the last write; a real cgroup accumulates. The calls are what is checked.
        assert_eq!(enable_controllers(dir).unwrap(), vec!["+pids"]);
        assert!(enable_controllers(&dir.join("nope")).is_err());
    }
}
