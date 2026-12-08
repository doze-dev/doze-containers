//! vCPUs on demand, in the VM ([`crate::cpugrow`] decides; decision 0020).
//!
//! One thread waits on two of the kernel's change notices with `poll` (no sampling): a CPU pressure trigger
//! (the containers' `cpu.pressure`, `some 150000 1000000`, written with its NUL: the kernel puts one over the last
//! byte it is given; their tasks waited 150 ms for a CPU within a second) puts every offline CPU online; the containers' `cgroup.events` turning `populated 0` (the last container's last process ended)
//! takes them offline again, back to what the kernel started with. A kernel without CPU hotplug, or a VM whose CPUs
//! are all up, starts nothing.
//!
//! The trigger is the containers' cgroup's, not the system's (`/proc/pressure/cpu`): a trigger makes the kernel's
//! `psimon` look every tenth of its window while there is any stall in its group, and the system always has some
//! (measured 8 Dec: a system-wide CPU trigger took an idle VM from 62 to 193 M instructions in 180 s). With no
//! container running, the containers' group has no stall and nothing looks.

use std::fs::{self, File, OpenOptions};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::Path;

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;

use crate::cpugrow;

const CPUS: &str = "/sys/devices/system/cpu";
const CGROUP: &str = "/sys/fs/cgroup/doze";

fn list(name: &str) -> std::collections::BTreeSet<u32> {
    cpugrow::parse_list(&fs::read_to_string(Path::new(CPUS).join(name)).unwrap_or_default())
}

/// Writes `state` to each CPU's `online`; gives how many took it.
fn set(cpus: &[u32], state: &str) -> usize {
    cpus.iter()
        .filter(|cpu| fs::write(Path::new(CPUS).join(format!("cpu{cpu}/online")), state).is_ok())
        .count()
}

/// Starts the watcher, if this kernel can take CPUs on and off and has some it did not start.
pub(crate) fn start() {
    let (possible, online) = (list("possible"), list("online"));
    let spare = cpugrow::to_online(&possible, &online);
    let hotplug = spare
        .first()
        .is_some_and(|cpu| Path::new(CPUS).join(format!("cpu{cpu}/online")).exists());
    if !hotplug {
        return;
    }
    let keep = online.len();
    let _ = fs::create_dir_all(CGROUP);
    crate::linux::log(&format!(
        "cpus: {keep} online, {} more when containers wait for a CPU",
        spare.len()
    ));
    std::thread::spawn(move || watch(keep));
}

fn watch(keep: usize) {
    let pressure = OpenOptions::new()
        .read(true)
        .write(true)
        .open(Path::new(CGROUP).join("cpu.pressure"));
    let Ok(mut pressure) = pressure else {
        crate::linux::log("cpus: no CPU pressure file; the spare CPUs stay offline");
        return;
    };
    if let Err(e) = pressure.write_all(b"some 150000 1000000\0") {
        crate::linux::log(&format!(
            "cpus: no CPU pressure trigger ({e}); the spare CPUs stay offline"
        ));
        return;
    }
    let events = File::open(Path::new(CGROUP).join("cgroup.events"));
    let Ok(mut events) = events else {
        crate::linux::log("cpus: no containers' cgroup.events; the spare CPUs stay offline");
        return;
    };
    let mut text = String::new();
    loop {
        text.clear();
        let _ = events.seek(SeekFrom::Start(0));
        let _ = events.read_to_string(&mut text);
        let busy = cpugrow::populated(&text);
        if !busy {
            let down = cpugrow::to_offline(&list("online"), keep);
            if !down.is_empty() {
                let done = set(&down, "0");
                crate::linux::log(&format!("cpus: nothing runs; {done} taken offline"));
            }
        }
        let mut fds = [
            PollFd::new(&pressure, PollFlags::PRI),
            PollFd::new(&events, PollFlags::PRI),
        ];
        match poll(&mut fds, None) {
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(_) => return,
        }
        if fds
            .first()
            .is_some_and(|fd| fd.revents().contains(PollFlags::PRI))
        {
            let up = cpugrow::to_online(&list("possible"), &list("online"));
            if !up.is_empty() {
                let done = set(&up, "1");
                crate::linux::log(&format!(
                    "cpus: containers wait for a CPU; {done} put online"
                ));
            }
        }
    }
}
