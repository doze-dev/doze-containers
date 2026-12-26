//! A running container's processes, read from the agent's `/proc`: for `top`, and to find the one process
//! a `signal-process` is for.

use std::fs;
use std::path::Path;

use doze_containers_proto::guest::ProcessInfo;

use crate::procinfo::{self, Look, Reach};

/// How deep under a container's cgroup processes are looked for (a container that may write its cgroup
/// tree can make cgroups of its own).
const DEPTH: u8 = 32;

/// Every process in the cgroup at `dir` and in the cgroups under it, as the agent numbers them.
fn pids(dir: &Path, depth: u8, all: &mut Vec<u32>) {
    if let Ok(text) = fs::read_to_string(dir.join("cgroup.procs")) {
        all.extend(
            text.lines()
                .filter_map(|line| line.trim().parse::<u32>().ok()),
        );
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if depth < DEPTH && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            pids(&entry.path(), depth + 1, all);
        }
    }
}

/// Every process in the cgroup at `cgroup` and the cgroups under it (a container may nest cgroups of its own),
/// as the agent numbers them, each once.
pub(crate) fn all_pids(cgroup: &Path) -> Vec<u32> {
    let mut all = Vec::new();
    pids(cgroup, 0, &mut all);
    all.sort_unstable();
    all.dedup();
    all
}

/// The processes of the container whose cgroup is `cgroup` that the container can see itself, by process
/// id. One that ends while it is being read is left out.
pub(crate) fn list(cgroup: &Path) -> Vec<ProcessInfo> {
    let mut all = Vec::new();
    pids(cgroup, 0, &mut all);
    all.sort_unstable();
    all.dedup();
    let boot = boot_time();
    all.into_iter().filter_map(|pid| read(pid, boot)).collect()
}

fn boot_time() -> u64 {
    fs::read_to_string("/proc/stat")
        .ok()
        .and_then(|text| procinfo::boot_time(&text))
        .unwrap_or(0)
}

/// A file of a process's in `/proc`, as text; a program's name in it may be any bytes.
fn text(pid: u32, name: &str) -> Option<String> {
    let bytes = fs::read(format!("/proc/{pid}/{name}")).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn read(pid: u32, boot: u64) -> Option<ProcessInfo> {
    let command = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    procinfo::info(
        pid,
        (&text(pid, "status")?, &text(pid, "stat")?, &command),
        boot,
    )
}

/// The most threads of a process that are looked at; one with more hears its signals, for all that is said here.
const MOST_THREADS: usize = 512;

/// The process `pid` as the answer to whether `signal` would reach it, by one look (`procinfo::reach`): `None` if it may,
/// the process itself if the kernel would throw the signal away, nobody if this look could not tell.
pub(crate) fn unheard(pid: u32, signal: i32) -> Option<Vec<ProcessInfo>> {
    let before = text(pid, "status")?;
    // The first thread has the process's own number.
    let mut threads = vec![text(pid, &format!("task/{pid}/syscall"))];
    for entry in fs::read_dir(format!("/proc/{pid}/task")).ok()? {
        let name = entry.ok()?.file_name().into_string().ok()?;
        if name != pid.to_string() {
            threads.push(text(pid, &format!("task/{name}/syscall")));
        }
        if threads.len() > MOST_THREADS {
            return None;
        }
    }
    let look = Look {
        before: &before,
        threads: &threads,
        after: &text(pid, "status")?,
    };
    match procinfo::reach(look, signal) {
        Reach::Heard => None,
        Reach::Unsure => Some(Vec::new()),
        Reach::Unheard => read(pid, boot_time()).map(|process| vec![process]),
    }
}

/// The program an `exec` ran: the children, in the container, of the agent's helper `helper`, which waits
/// for it. There is one, until it has ended.
pub(crate) fn exec_of(cgroup: &Path, helper: u32) -> Vec<u32> {
    let listed = list(cgroup).into_iter();
    listed
        .filter(|process| process.ppid == helper)
        .map(|process| process.pid)
        .collect()
}
