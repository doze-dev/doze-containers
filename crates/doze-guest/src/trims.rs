//! When the agent trims the data disk (gives its freed blocks back to the host), as a clock-fed state machine.
//!
//! The data disk is a sparse file on the Mac; a block the guest frees stays allocated there until the guest
//! says it holds nothing (a trim, which Virtualization.framework turns into a hole in the file). The disk is not
//! mounted with `discard` (that puts every free's TRIM inside the journal commit an `fsync` waits for), so the
//! agent trims the whole file system itself:
//!
//! - **after the things that free blocks have settled**: a process of a container ended, a container was
//!   removed, a volume was removed ([`Trims::kick`]). The trim comes once nothing more was kicked for
//!   [`QUIET`], so a burst (a Compose project's removal, a loop of `docker exec`) costs one trim, after it;
//! - **every [`EVERY`]** for what a process that keeps running frees (a database that drops a table);
//!
//! and in both cases only if the disk was written to since the last trim: nothing can have been freed on a
//! disk nothing was written to (a delete writes its metadata), so an idle VM and a `docker run --rm alpine true`
//! that wrote nothing cost no trim. A trim with little freed costs ~1.5 ms, a GiB freed ~12-24 ms on an M5
//! (`spikes/e0-containers/gaps/trimcost2.sh`).

use std::io;
use std::time::{Duration, Instant};

/// How long nothing more is kicked before the trim.
pub const QUIET: Duration = Duration::from_secs(2);
/// How often the agent looks for what running processes freed.
pub const EVERY: Duration = Duration::from_secs(600);

/// The helper's vsock port for the flush before a trim (`vmm/imageflush.swift`). It answers one byte once it is done: 0 if it
/// worked.
pub const FLUSH_PORT: u32 = 10_245;

/// One trim, in the only order that is safe: what freed the blocks is committed, then it is on the medium of the Mac's
/// drive (`medium`; none on a Linux host), and only then are they given back.
///
/// # Errors
/// The first step that fails; none after it is made.
pub fn trim<E>(
    commit: impl FnOnce() -> Result<(), E>,
    medium: Option<impl FnOnce() -> Result<(), E>>,
    give_back: impl FnOnce() -> Result<u64, E>,
) -> Result<u64, E> {
    commit()?;
    if let Some(medium) = medium {
        medium()?;
    }
    give_back()
}

/// The helper's answer, by a `read` of it: only the byte 0 is a yes. An end without one is no answer.
///
/// # Errors
/// The read's, or that the answer is no.
pub fn on_the_medium(read: impl FnOnce(&mut [u8]) -> io::Result<usize>) -> io::Result<()> {
    let mut answer = [1u8];
    if read(&mut answer)? == 1 && answer == [0] {
        Ok(())
    } else {
        Err(io::Error::other("the Mac's drive did not take it"))
    }
}

/// What the trimming thread does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Trim now.
    Trim,
    /// Wait this long (or until kicked) and look again.
    Wait(Duration),
}

/// The state: when it was last kicked, when the next periodic look is, and how much had been written to the disk
/// at the last trim.
#[derive(Debug)]
pub struct Trims {
    quiet: Duration,
    every: Duration,
    kicked: Option<Instant>,
    periodic: Instant,
    written_then: Option<u64>,
}

impl Trims {
    /// A state started at `now`, with `written` the disk's written count then (nothing to give back yet beyond
    /// what was written before: the first trim after a boot happens at the first kick or look that sees writes).
    #[must_use]
    pub fn new(now: Instant, written: Option<u64>) -> Self {
        Self::with(now, written, QUIET, EVERY)
    }

    /// As [`Trims::new`] with other periods (tests).
    #[must_use]
    pub fn with(now: Instant, written: Option<u64>, quiet: Duration, every: Duration) -> Self {
        Self {
            quiet,
            every,
            kicked: None,
            periodic: now + every,
            written_then: written,
        }
    }

    /// Something that may have freed blocks happened at `now`.
    pub fn kick(&mut self, now: Instant) {
        self.kicked = Some(now);
    }

    /// The disk was written to since the last trim. A disk whose count cannot be read counts as written.
    fn written_since(&self, written: Option<u64>) -> bool {
        match (written, self.written_then) {
            (Some(now), Some(then)) => now != then,
            _ => true,
        }
    }

    /// What to do at `now`, with `written` the disk's written count now.
    pub fn look(&mut self, now: Instant, written: Option<u64>) -> Next {
        let settled = match self.kicked {
            Some(at) => {
                let quiet_for = now.saturating_duration_since(at);
                if quiet_for < self.quiet {
                    let left = self.quiet - quiet_for;
                    return Next::Wait(left.min(self.periodic.saturating_duration_since(now)));
                }
                true
            }
            None => false,
        };
        let periodic = now >= self.periodic;
        if settled || periodic {
            self.kicked = None;
            if periodic {
                self.periodic = now + self.every;
            }
            if self.written_since(written) {
                return Next::Trim;
            }
        }
        Next::Wait(self.periodic.saturating_duration_since(now))
    }

    /// A trim was made (or tried); `written` is the disk's written count after it.
    pub fn trimmed(&mut self, written: Option<u64>) {
        self.written_then = written;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const Q: Duration = Duration::from_secs(2);
    const E: Duration = Duration::from_secs(600);

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn nothing_kicked_waits_for_the_periodic_look() {
        let t0 = Instant::now();
        let mut trims = Trims::with(t0, Some(10), Q, E);
        assert_eq!(trims.look(t0, Some(10)), Next::Wait(E));
        assert_eq!(
            trims.look(at(t0, 1000), Some(99)),
            Next::Wait(E - Duration::from_secs(1))
        );
    }

    #[test]
    fn a_kick_trims_once_it_has_been_quiet_for_the_quiet_time() {
        let t0 = Instant::now();
        let mut trims = Trims::with(t0, Some(10), Q, E);
        trims.kick(t0);
        assert_eq!(trims.look(t0, Some(20)), Next::Wait(Q));
        assert_eq!(
            trims.look(at(t0, 1500), Some(20)),
            Next::Wait(Duration::from_millis(500))
        );
        assert_eq!(trims.look(at(t0, 2000), Some(20)), Next::Trim);
        trims.trimmed(Some(20));
        // Once: the next look waits for the periodic one.
        assert_eq!(
            trims.look(at(t0, 2001), Some(20)),
            Next::Wait(E - Duration::from_millis(2001))
        );
    }

    #[test]
    fn a_burst_of_kicks_costs_one_trim_after_the_last() {
        let t0 = Instant::now();
        let mut trims = Trims::with(t0, Some(0), Q, E);
        let mut trims_made = 0;
        let mut written = 0;
        // A kick every 500 ms for 10 s, the disk written to between them, looks every 100 ms.
        for ms in (0..14_000).step_by(100) {
            let now = at(t0, ms);
            if ms < 10_000 && ms % 500 == 0 {
                written += 1;
                trims.kick(now);
            }
            if trims.look(now, Some(written)) == Next::Trim {
                trims_made += 1;
                trims.trimmed(Some(written));
                assert_eq!(
                    ms,
                    9_500 + 2_000,
                    "the trim comes the quiet time after the last kick"
                );
            }
        }
        assert_eq!(trims_made, 1);
    }

    #[test]
    fn a_kick_with_nothing_written_since_the_last_trim_costs_no_trim() {
        let t0 = Instant::now();
        let mut trims = Trims::with(t0, Some(5), Q, E);
        trims.kick(t0);
        assert_eq!(trims.look(at(t0, 2000), Some(5)), Next::Wait(E - Q));
        // The kick is spent: a later write alone does not trim before the periodic look.
        assert_eq!(
            trims.look(at(t0, 3000), Some(6)),
            Next::Wait(E - Duration::from_secs(3))
        );
    }

    #[test]
    fn written_then_deleted_still_trims() {
        // The case a free-space gate misses: 1 GiB written and deleted leaves the free space as it was, and the
        // Mac still holds the blocks. The written count moved, so it trims.
        let t0 = Instant::now();
        let mut trims = Trims::with(t0, Some(100), Q, E);
        trims.kick(t0);
        assert_eq!(trims.look(at(t0, 2000), Some(100 + (1 << 20))), Next::Trim);
    }

    #[test]
    fn the_periodic_look_trims_what_a_running_process_freed_and_comes_again() {
        let t0 = Instant::now();
        let mut trims = Trims::with(t0, Some(1), Q, E);
        assert_eq!(trims.look(at(t0, 600_000), Some(2)), Next::Trim);
        trims.trimmed(Some(2));
        assert_eq!(
            trims.look(at(t0, 600_001), Some(2)),
            Next::Wait(E - Duration::from_millis(1))
        );
        // Nothing written by the next one: no trim, and the one after is still scheduled.
        assert_eq!(trims.look(at(t0, 1_200_000), Some(2)), Next::Wait(E));
    }

    #[test]
    fn an_unreadable_count_trims_rather_than_keep_the_blocks() {
        let t0 = Instant::now();
        let mut trims = Trims::with(t0, None, Q, E);
        trims.kick(t0);
        assert_eq!(trims.look(at(t0, 2000), None), Next::Trim);
    }

    #[test]
    fn a_kick_while_waiting_for_quiet_moves_the_trim_later() {
        let t0 = Instant::now();
        let mut trims = Trims::with(t0, Some(0), Q, E);
        trims.kick(t0);
        assert_eq!(
            trims.look(at(t0, 1900), Some(1)),
            Next::Wait(Duration::from_millis(100))
        );
        trims.kick(at(t0, 1950));
        assert_eq!(
            trims.look(at(t0, 2000), Some(1)),
            Next::Wait(Duration::from_millis(1950))
        );
        assert_eq!(trims.look(at(t0, 3950), Some(1)), Next::Trim);
    }

    /// A block given back is gone at once. Without the flush before it, a power cut would bring its file back, empty.
    #[test]
    fn nothing_is_given_back_before_it_is_on_the_medium() {
        let run = |fails: &str, vm: bool| {
            let made = std::cell::RefCell::new(Vec::new());
            let step = |name: &'static str| {
                made.borrow_mut().push(name);
                if name == fails { Err(name) } else { Ok(()) }
            };
            let end = trim(
                || step("commit"),
                vm.then_some(|| step("medium")),
                || step("trim").map(|()| 7),
            );
            (end, made.into_inner())
        };
        assert_eq!(run("", true), (Ok(7), vec!["commit", "medium", "trim"]));
        assert_eq!(run("", false), (Ok(7), vec!["commit", "trim"]));
        assert_eq!(
            run("medium", true),
            (Err("medium"), vec!["commit", "medium"])
        );
        assert_eq!(run("commit", true), (Err("commit"), vec!["commit"]));
    }

    #[test]
    fn only_a_nought_says_that_the_drive_has_it() {
        let answers = |with: Option<u8>| {
            on_the_medium(|buffer| {
                if let Some(byte) = with {
                    buffer[0] = byte;
                }
                Ok(usize::from(with.is_some()))
            })
        };
        assert!(answers(Some(0)).is_ok());
        assert!(answers(Some(1)).is_err());
        // The helper ended, or closed without a word.
        assert!(answers(None).is_err());
        assert!(on_the_medium(|_| Err(io::ErrorKind::WouldBlock.into())).is_err());
    }
}
