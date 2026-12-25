//! A running container's processes, read from the agent's `/proc`: for `top`, and to find the one process
//! a `signal-process` is for.

use std::fs;
use std::path::Path;

use doze_containers_proto::guest::ProcessInfo;

use crate::procinfo;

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

/// The process `pid`, if the kernel would throw `signal` away on its way to it.
pub(crate) fn unheard(pid: u32, signal: i32) -> Option<ProcessInfo> {
    if !procinfo::unheard(&text(pid, "status")?, signal) {
        return None;
    }
    read(pid, boot_time())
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
