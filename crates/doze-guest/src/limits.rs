//! `docker update`: the limits of a running container, changed in its cgroup.
//!
//! The engine sends the cgroup files of a whole new plan. What the container should have is then: for each
//! limit this module knows, the plan's content, or the limit's default if the plan does not name it (a limit
//! taken away). Each file whose present content differs is written, in the plan's order and then the
//! defaults; the rest are left alone. If the kernel refuses one, the files written before it are put back as
//! they were, so an update is all or nothing as far as the agent can make it.
//!
//! A file that is not in the table is refused by name before anything is read or written: `cgroup.freeze`,
//! `cgroup.procs` and the rest of `cgroup.*` are not limits (freezing has its own request), and a file the
//! agent does not know the default of could never be taken away again.
//!
//! Like `cgroupfs`, this is plain files under a directory, so the unit tests run it on a temporary one.

use std::fs;
use std::path::Path;

use doze_containers_proto::{ErrorCode, Fault};

/// Every limit a running container can be given, with the content that means "no limit": what the kernel
/// shows in a cgroup nobody has written to.
const LIVE: [(&str, &str); 15] = [
    ("memory.max", "max"),
    ("memory.high", "max"),
    ("memory.low", "0"),
    ("memory.min", "0"),
    ("memory.swap.max", "max"),
    ("memory.swap.high", "max"),
    ("memory.oom.group", "0"),
    ("cpu.max", "max 100000"),
    ("cpu.max.burst", "0"),
    ("cpu.weight", "100"),
    ("cpu.idle", "0"),
    ("cpuset.cpus", ""),
    ("cpuset.mems", ""),
    ("pids.max", "max"),
    ("io.weight", "default 100"),
];

fn default_of(file: &str) -> Option<&'static str> {
    LIVE.iter()
        .find(|(name, _)| *name == file)
        .map(|(_, default)| *default)
}

/// Checks that every file of a new plan is a limit a running container can be given, and that none is
/// there twice.
///
/// # Errors
/// `unsupported`, naming the first file that is not; `invalid` for one named twice.
pub fn check(files: &[(String, String)]) -> Result<(), Fault> {
    for (index, (file, _)) in files.iter().enumerate() {
        if default_of(file).is_none() {
            let known: Vec<&str> = LIVE.iter().map(|(name, _)| *name).collect();
            let message = format!(
                "{file} cannot be changed on a running container: update changes {}",
                known.join(", ")
            );
            return Err(Fault::new(ErrorCode::Unsupported, message));
        }
        if files.iter().take(index).any(|(earlier, _)| earlier == file) {
            let message = format!("the plan names the cgroup file {file} twice");
            return Err(Fault::new(ErrorCode::Invalid, message));
        }
    }
    Ok(())
}

/// One file to write: what it holds now and what it is to hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Write {
    /// The cgroup file.
    pub file: String,
    /// What to write.
    pub content: String,
    /// What it holds now, to put back if a later write is refused.
    pub before: String,
}

/// What an update has to write: the files whose content, as `now` reads it (`None` for a file the cgroup
/// does not have), is not what the plan or the default says.
///
/// # Errors
/// As [`check`]; and a limit the plan sets on a file the kernel does not have (its controller is off),
/// except for swap, which a kernel without swap has nothing to limit (as at `start`).
pub fn writes(
    files: &[(String, String)],
    now: &mut dyn FnMut(&str) -> Option<String>,
) -> Result<Vec<Write>, Fault> {
    check(files)?;
    let unnamed = LIVE
        .iter()
        .filter(|(name, _)| !files.iter().any(|(file, _)| file == name))
        .map(|(name, default)| ((*name).to_owned(), (*default).to_owned(), false));
    let wanted = files
        .iter()
        .map(|(file, content)| (file.clone(), content.clone(), true))
        .chain(unnamed);
    let mut all = Vec::new();
    for (file, content, named) in wanted {
        let Some(before) = now(&file) else {
            if named && !file.starts_with("memory.swap.") {
                let lacks = format!(
                    "the kernel has no cgroup file {file}: its controller is missing or off"
                );
                return Err(Fault::new(ErrorCode::Host, lacks));
            }
            continue;
        };
        if before.trim() != content.trim() {
            all.push(Write {
                file,
                content,
                before: before.trim().to_owned(),
            });
        }
    }
    Ok(all)
}

/// Writes one cgroup file. The newline matters for an empty content: nothing written is nothing changed.
fn write(dir: &Path, file: &str, content: &str) -> Result<(), Fault> {
    let path = dir.join(file);
    fs::write(&path, format!("{content}\n")).map_err(|e| {
        Fault::new(
            ErrorCode::Host,
            format!("writing {content:?} to {}: {e}", path.display()),
        )
    })
}

/// Brings the cgroup at `dir` to the limits of a new plan. Gives the files written, in order.
///
/// # Errors
/// As [`writes`]; or the kernel's refusal of a value, naming the file and the value, after the files written
/// before it have been put back.
pub fn apply(dir: &Path, files: &[(String, String)]) -> Result<Vec<String>, Fault> {
    if !dir.is_dir() {
        return Err(Fault::new(
            ErrorCode::Host,
            format!("no cgroup at {}", dir.display()),
        ));
    }
    let plan = writes(files, &mut |file| fs::read_to_string(dir.join(file)).ok())?;
    for (index, step) in plan.iter().enumerate() {
        if let Err(fault) = write(dir, &step.file, &step.content) {
            for done in plan.iter().take(index).rev() {
                let _ = write(dir, &done.file, &done.before);
            }
            return Err(fault);
        }
    }
    Ok(plan.into_iter().map(|step| step.file).collect())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn files(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(file, content)| ((*file).to_owned(), (*content).to_owned()))
            .collect()
    }

    /// A directory with every limit's file at its default, as a new cgroup has them.
    fn cgroup() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (file, default) in LIVE {
            fs::write(dir.path().join(file), format!("{default}\n")).unwrap();
        }
        dir
    }

    fn read(dir: &tempfile::TempDir, file: &str) -> String {
        fs::read_to_string(dir.path().join(file)).unwrap()
    }

    #[test]
    fn only_what_differs_is_written_and_a_limit_taken_away_goes_back_to_its_default() {
        let dir = cgroup();
        let first = files(&[
            ("memory.max", "268435456"),
            ("memory.swap.max", "268435456"),
            ("cpu.max", "50000 100000"),
            ("pids.max", "100"),
        ]);
        assert_eq!(
            apply(dir.path(), &first).unwrap(),
            ["memory.max", "memory.swap.max", "cpu.max", "pids.max"]
        );
        assert_eq!(read(&dir, "memory.max"), "268435456\n");
        // The same plan again: nothing to do.
        assert_eq!(apply(dir.path(), &first).unwrap(), Vec::<String>::new());
        // More memory, the same CPU, no pids limit any more, and a cpuset.
        let second = files(&[
            ("memory.max", "536870912"),
            ("memory.swap.max", "536870912"),
            ("cpu.max", "50000 100000"),
            ("cpuset.cpus", "0-1"),
        ]);
        assert_eq!(
            apply(dir.path(), &second).unwrap(),
            ["memory.max", "memory.swap.max", "cpuset.cpus", "pids.max"]
        );
        assert_eq!(read(&dir, "pids.max"), "max\n");
        assert_eq!(read(&dir, "cpu.max"), "50000 100000\n");
        // No limits at all: everything back, and the cpuset is cleared by a line with nothing on it.
        assert_eq!(
            apply(dir.path(), &[]).unwrap(),
            ["memory.max", "memory.swap.max", "cpu.max", "cpuset.cpus"]
        );
        assert_eq!(read(&dir, "cpuset.cpus"), "\n");
        assert_eq!(read(&dir, "cpu.max"), "max 100000\n");
    }

    #[test]
    fn what_is_no_limit_of_a_running_container_is_refused_by_name_before_anything_is_written() {
        let dir = cgroup();
        fs::write(dir.path().join("cgroup.freeze"), "0\n").unwrap();
        for file in [
            "cgroup.freeze",
            "cgroup.procs",
            "memory.reclaim",
            "devices.allow",
            "../x",
            "",
        ] {
            let plan = files(&[("memory.max", "268435456"), (file, "1")]);
            let fault = apply(dir.path(), &plan).unwrap_err();
            assert_eq!(fault.code, ErrorCode::Unsupported, "{file}");
            assert!(
                fault
                    .message
                    .starts_with(&format!("{file} cannot be changed on a running container")),
                "{}",
                fault.message
            );
        }
        assert_eq!(read(&dir, "memory.max"), "max\n");
        assert_eq!(read(&dir, "cgroup.freeze"), "0\n");
        let twice = files(&[("memory.max", "1"), ("memory.max", "2")]);
        assert_eq!(
            apply(dir.path(), &twice).unwrap_err().code,
            ErrorCode::Invalid
        );
        assert!(apply(Path::new("/nonexistent/cgroup"), &[]).is_err());
    }

    #[test]
    #[cfg(unix)] // WHY: a file made unwritable by its Unix mode stands for the refusal
    fn a_refused_write_puts_back_what_was_written_before_it() {
        let dir = cgroup();
        apply(dir.path(), &files(&[("memory.max", "100000000")])).unwrap();
        // A file that cannot be written stands for a value the kernel refuses.
        let stuck = dir.path().join("pids.max");
        let read_only = std::os::unix::fs::PermissionsExt::from_mode(0o400);
        fs::set_permissions(&stuck, read_only).unwrap();
        if fs::write(&stuck, "max\n").is_ok() {
            // Root writes whatever the mode says (ring b runs these as root): nothing to refuse.
            return;
        }
        let plan = files(&[
            ("memory.max", "200000000"),
            ("cpu.max", "1000 100000"),
            ("pids.max", "5"),
        ]);
        let fault = apply(dir.path(), &plan).unwrap_err();
        assert!(
            fault.message.contains("writing \"5\" to"),
            "{}",
            fault.message
        );
        assert!(fault.message.contains("pids.max"));
        assert_eq!(read(&dir, "memory.max"), "100000000\n");
        assert_eq!(read(&dir, "cpu.max"), "max 100000\n");
    }

    #[test]
    fn a_file_the_kernel_lacks_matters_only_when_the_plan_sets_it() {
        let dir = cgroup();
        for file in [
            "memory.swap.max",
            "memory.swap.high",
            "io.weight",
            "cpuset.cpus",
        ] {
            fs::remove_file(dir.path().join(file)).unwrap();
        }
        // Defaults of files that are not there need no writing, and swap is passed over as at start.
        let plan = files(&[
            ("memory.max", "268435456"),
            ("memory.swap.max", "268435456"),
        ]);
        assert_eq!(apply(dir.path(), &plan).unwrap(), ["memory.max"]);
        let fault = apply(dir.path(), &files(&[("cpuset.cpus", "0")])).unwrap_err();
        assert_eq!(fault.code, ErrorCode::Host);
        assert!(fault.message.contains("no cgroup file cpuset.cpus"));
    }
}
