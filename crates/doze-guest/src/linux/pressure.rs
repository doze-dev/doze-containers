//! The `pressure` event: the guest is short of memory.
//!
//! The kernel's pressure-stall accounting (`/proc/pressure/memory`, `CONFIG_PSI`) takes a trigger: write
//! `some 10000 1000000` and the file becomes readable-with-priority whenever tasks were stalled on memory for
//! 10 ms in total within a 1 s window (a guest with no swap goes from "fine" to the out-of-memory killer with
//! little stalling in between, so the threshold is low). One thread per level waits on that with `poll`; there is no sampling
//! loop. The kernel reports at most once per window, so a guest under steady pressure says so once a second.

use std::fs::OpenOptions;
use std::io::Write as _;

use doze_containers_proto::guest::{Event, Frame};
use doze_containers_proto::wire;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;

use crate::linux::channel::Channel;
use std::sync::Arc;

/// Stalled for this many microseconds...
const STALL_US: u32 = 10_000;
/// ...within this many.
const WINDOW_US: u32 = 1_000_000;

fn watch(level: &'static str, channel: Arc<Channel>) {
    std::thread::spawn(move || {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/proc/pressure/memory");
        let Ok(mut file) = file else {
            // No pressure-stall accounting in this kernel: there will be no pressure events.
            return;
        };
        // With its NUL: the kernel puts one over the last byte it is given, which cut the window to 100 ms before.
        let trigger = format!("{level} {STALL_US} {WINDOW_US}\0");
        if let Err(e) = file.write_all(trigger.as_bytes()) {
            crate::linux::log(&format!("no {level} memory pressure events: {e}"));
            return;
        }
        loop {
            match poll(&mut [PollFd::new(&file, PollFlags::PRI)], None) {
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(_) => return,
            }
            // Pressure is about now: with no engine connected it is not kept for later.
            let event = Frame::Event(Event::Pressure {
                level: level.to_owned(),
            });
            if let Ok(line) = wire::encode(&event) {
                channel.live(&line);
            }
        }
    });
}

/// Starts the watchers, one for `some` (a task was stalled) and one for `full` (every task was). On a kernel
/// without pressure-stall accounting nothing is started and no event is ever sent.
pub(crate) fn start(channel: &Arc<Channel>) {
    watch("some", channel.clone());
    watch("full", channel.clone());
}
