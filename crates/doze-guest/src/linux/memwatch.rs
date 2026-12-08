//! Memory on demand, in the VM: adds blocks of the memory the kernel was not started with while containers need them
//! ([`crate::memgrow`] decides; decision 0020).
//!
//! One thread. It sets the containers' `memory.high` just under what the kernel has and waits on their
//! `memory.events` (`poll`, the kernel's change notice: no sampling loop). A `high` event wakes it; it reads what the
//! containers hold that reclaim cannot take, adds blocks through `/sys/devices/system/memory/probe` (the kernel
//! onlines each as it is added: `MHP_DEFAULT_ONLINE_TYPE_ONLINE_KERNEL`) and moves `memory.high` up. While page
//! cache alone presses on the mark the kernel reclaims it, and the thread looks at most four times a second.
//!
//! A kernel without the probe file, or a VM started with all of its memory, starts nothing.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::Path;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;

use crate::memgrow;

const MEMORY: &str = "/sys/devices/system/memory";
const CGROUP: &str = "/sys/fs/cgroup/doze";
/// After a look that added nothing, the next is this far off at the soonest: page cache pressing on the mark
/// raises an event at each reclaim.
const QUIET: Duration = Duration::from_millis(250);

/// The block size the kernel adds memory in (`block_size_bytes`, hexadecimal).
fn block_size() -> Option<u64> {
    let text = fs::read_to_string(Path::new(MEMORY).join("block_size_bytes")).ok()?;
    u64::from_str_radix(text.trim(), 16).ok()
}

/// The block numbers the kernel has now.
fn present() -> BTreeSet<u64> {
    fs::read_dir(MEMORY)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            entry
                .file_name()
                .to_str()?
                .strip_prefix("memory")?
                .parse()
                .ok()
        })
        .collect()
}

/// The RAM the device tree describes, every memory node of it.
fn ram() -> Vec<(u64, u64)> {
    fs::read_dir("/sys/firmware/devicetree/base")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("memory"))
        .filter_map(|entry| fs::read(entry.path().join("reg")).ok())
        .flat_map(|reg| memgrow::ram_ranges(&reg))
        .collect()
}

fn online() -> u64 {
    fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|text| memgrow::mem_total(&text))
        .unwrap_or(0)
}

fn set_high(high: Option<u64>) {
    let value = high.map_or_else(|| "max".to_owned(), |bytes| bytes.to_string());
    if let Err(e) = fs::write(Path::new(CGROUP).join("memory.high"), &value) {
        crate::linux::log(&format!("memory: setting memory.high to {value}: {e}"));
    }
}

/// Adds up to `count` of `absent`'s blocks, lowest first; returns how many the kernel took.
fn add(absent: &mut Vec<u64>, count: u64) -> u64 {
    let mut added = 0;
    while added < count && !absent.is_empty() {
        let address = absent.remove(0);
        match fs::write(Path::new(MEMORY).join("probe"), format!("{address:#x}")) {
            Ok(()) => added += 1,
            Err(e) => {
                crate::linux::log(&format!("memory: adding the block at {address:#x}: {e}"));
                break;
            }
        }
    }
    added
}

/// Starts the watcher, if this kernel can add memory and has some left to add.
pub(crate) fn start() {
    if !Path::new(MEMORY).join("probe").exists() {
        return;
    }
    let Some(block) = block_size() else {
        return;
    };
    let mut absent = memgrow::absent_blocks(&ram(), block, &present());
    if absent.is_empty() {
        return;
    }
    let _ = fs::create_dir_all(CGROUP);
    let _ = fs::write("/sys/fs/cgroup/cgroup.subtree_control", "+memory");
    crate::linux::log(&format!(
        "memory: {} MiB now, {} MiB more to add in blocks of {} MiB as containers need it",
        online() >> 20,
        (absent.len() as u64 * block) >> 20,
        block >> 20
    ));
    std::thread::spawn(move || watch(block, &mut absent));
}

fn watch(block: u64, absent: &mut Vec<u64>) {
    let Ok(mut events) = File::open(Path::new(CGROUP).join("memory.events")) else {
        return;
    };
    let mut scratch = String::new();
    set_high(memgrow::high(online(), true));
    loop {
        // Read to the end: the next change notice is for what comes after this read.
        scratch.clear();
        let _ = events.seek(SeekFrom::Start(0));
        let _ = events.read_to_string(&mut scratch);
        match poll(&mut [PollFd::new(&events, PollFlags::PRI)], None) {
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(_) => return,
        }
        let stat = fs::read_to_string(Path::new(CGROUP).join("memory.stat")).unwrap_or_default();
        let (now, held) = (online(), memgrow::held(&stat));
        let wanted = memgrow::blocks_wanted(now, held, block);
        if wanted == 0 {
            std::thread::sleep(QUIET);
            continue;
        }
        let added = add(absent, wanted);
        let after = online();
        crate::linux::log(&format!(
            "memory: containers hold {} MiB; added {} MiB, {} MiB now{}",
            held >> 20,
            (added * block) >> 20,
            after >> 20,
            if absent.is_empty() { ", all of it" } else { "" }
        ));
        set_high(memgrow::high(after, !absent.is_empty()));
        if absent.is_empty() {
            return;
        }
    }
}
