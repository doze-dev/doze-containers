//! The daemon's own resident memory, as it measures itself: what the engine costs while the VM sleeps
//! (`EngineView::daemon_bytes`). Measured, never estimated; where it cannot be measured it is absent.
//!
//! | System | How | Cost |
//! |---|---|---|
//! | Linux | `VmRSS` of `/proc/self/status` | one small read |
//! | macOS | `/bin/ps -o rss= -p <own pid>`, the resident size in KiB | one short-lived process, about 2 ms |
//! | others | not measured | |
//!
//! macOS has no file to read and the call that would answer (`proc_pidinfo`) needs `unsafe`, which this crate
//! forbids; `ps` is the system's own reader of it. It is run at most once in ten seconds, and only when somebody
//! asks for the engine's state: a daemon nobody looks at measures nothing.

use std::time::{Duration, Instant};

use doze_fs::fs::Fs;

use super::Engine;

/// How long a measurement is told before it is taken again.
pub(crate) const FRESH: Duration = Duration::from_secs(10);

/// The last measurement.
#[derive(Debug, Default)]
pub(crate) struct Own {
    at: Option<Instant>,
    bytes: Option<u64>,
}

/// `VmRSS:     1940 kB` of `/proc/<pid>/status`, in bytes.
#[must_use]
pub fn parse_status(status: &str) -> Option<u64> {
    let kib = status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?;
    Some(kib.saturating_mul(1024))
}

/// What `ps -o rss= -p <pid>` prints: one number, KiB, with spaces around it. In bytes.
#[must_use]
pub fn parse_ps(printed: &str) -> Option<u64> {
    let kib = printed.trim().parse::<u64>().ok()?;
    (kib > 0).then(|| kib.saturating_mul(1024))
}

/// This process's resident memory in bytes, asked of the system now.
#[cfg(target_os = "linux")]
#[must_use]
pub fn resident() -> Option<u64> {
    parse_status(&std::fs::read_to_string("/proc/self/status").ok()?)
}

/// This process's resident memory in bytes, asked of the system now.
#[cfg(target_os = "macos")]
#[must_use]
pub fn resident() -> Option<u64> {
    use std::process::{Command, Stdio};
    /// `ps` answers in about 2 ms; one that has not within this is given up on, and nothing is said.
    const PATIENCE: Duration = Duration::from_millis(500);
    let mut child = Command::new("/bin/ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let until = Instant::now() + PATIENCE;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(1)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut printed = String::new();
    // One line: it fits the pipe, so it is read after `ps` has ended.
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut printed).ok()?;
    parse_ps(&printed)
}

/// Not measured on this system.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[must_use]
pub fn resident() -> Option<u64> {
    None
}

impl<F: Fs> Engine<F> {
    /// The daemon's resident memory as last measured, measured again when that is older than [`FRESH`]. Not
    /// under the engine's lock while it measures.
    pub(crate) fn daemon_bytes(&self) -> Option<u64> {
        {
            let inner = self.lock();
            if inner.own.at.is_some_and(|at| at.elapsed() < FRESH) {
                return inner.own.bytes;
            }
        }
        let bytes = resident();
        let mut inner = self.lock();
        inner.own = Own {
            at: Some(Instant::now()),
            bytes,
        };
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_ps, parse_status, resident};

    /// Recorded from Ubuntu 24.04 (`/proc/self/status`, the lines around it kept) and macOS 27 (`ps -o rss=`).
    #[test]
    fn the_systems_own_words_are_read_as_bytes() {
        let status =
            "Name:\tcat\nVmHWM:\t    1940 kB\nVmRSS:\t    1940 kB\nRssAnon:\t     144 kB\n";
        assert_eq!(parse_status(status), Some(1940 * 1024));
        assert_eq!(
            parse_status("Name:\tkthreadd\n"),
            None,
            "a process with no memory of its own"
        );
        assert_eq!(parse_ps("  3312\n"), Some(3312 * 1024));
        assert_eq!(parse_ps(""), None, "the process is gone");
        assert_eq!(parse_ps("RSS\n"), None);
        assert_eq!(parse_ps("0\n"), None, "no answer is not a size");
    }

    /// The real thing, on the systems that measure: this test process is some megabytes, not none and not
    /// gigabytes.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn this_process_measures_itself() {
        let bytes = resident().expect("measured on this system");
        assert!((1 << 20..8 << 30).contains(&bytes), "{bytes} bytes");
    }
}
