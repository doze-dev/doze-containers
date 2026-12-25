//! Whether a container has been at work between two looks at it, from the CPU time its processes have used and the bytes
//! they have written to the disk: figures the engine reads for `stats`. Either is enough. A download that a slow line
//! holds back uses next to no CPU, and an index is built in memory for minutes with nothing written.
//!
//! What the engine runs in the container itself (a readiness probe's command, a health check's) is counted by the kernel
//! with the container's own processes. So the time such a command runs is set aside: a check that costs a second of
//! CPU each time would else pass for work for ever.

use crate::{Millis, SECOND};

/// At work: at least this many microseconds of CPU time in each millisecond gone by, so half a hundredth of one CPU. An
/// idle database uses a sixth of that at the most (measured: `docs/port/containers/decisions/0027`).
const CPU: u64 = 5;
/// At work too: at least this many bytes written in each millisecond gone by, 32 KB/s. An idle database writes nothing
/// (measured, as above).
const WRITTEN: u64 = 32;
/// The kernel holds a write back in memory for up to 35 s and then writes what has gathered at once, so a steady
/// writer's bytes come in bursts up to this far apart, and a look may fall between two. The time before the first look
/// therefore counts as written in: a burst may just have gone by.
const APART: Millis = 40 * SECOND;
/// What is written at once counts for the time a writer of [`WRITTEN`] would have taken over it, up to this long: room
/// for two bursts missed.
const SPREAD: Millis = 3 * APART;
/// The least time that says anything: over less, one tick of an idle program's clock is a large share.
const LEAST: Millis = SECOND;

/// What a container's processes have used in all, as of one look at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Used {
    /// CPU time, in microseconds.
    pub cpu_usec: u64,
    /// Bytes written to the disk. `None`: this guest does not count them.
    pub written_bytes: Option<u64>,
}

/// What is known of the bytes a container writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Writes {
    /// No look has said: this guest does not count them, and the CPU time alone decides.
    Uncounted,
    /// They are counted, and were at every look since the last judgement: this many, what is left of earlier ones with
    /// them.
    Known(u64),
    /// They are counted, and one of those looks did not say.
    Unsaid(u64),
}

/// What a container has used since it was last judged, outside of what is set aside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Work {
    /// The last reading, and when; none while time is set aside.
    from: Option<(Millis, Used)>,
    /// CPU used in the time counted, in microseconds.
    cpu: u64,
    writes: Writes,
    /// The time counted.
    over: Millis,
    /// Commands of the engine's running in it now.
    aside: u32,
}

impl Default for Work {
    fn default() -> Self {
        Self {
            from: None,
            cpu: 0,
            writes: Writes::Uncounted,
            over: 0,
            aside: 0,
        }
    }
}

impl Writes {
    /// `now` of one look after `before` of the last.
    fn read(self, before: Option<u64>, now: Option<u64>) -> Self {
        let (bytes, said) = match self {
            Self::Uncounted if before.or(now).is_none() => return self,
            Self::Uncounted => (WRITTEN.saturating_mul(APART), true),
            Self::Known(b) => (b, true),
            Self::Unsaid(b) => (b, false),
        };
        match before.zip(now) {
            Some((before, now)) => {
                let bytes = bytes.saturating_add(now.saturating_sub(before));
                if said {
                    Self::Known(bytes)
                } else {
                    Self::Unsaid(bytes)
                }
            }
            None => Self::Unsaid(bytes),
        }
    }

    /// Whether enough was written for `over`, and what is left for the time after it.
    fn judged(self, over: Millis) -> (Option<bool>, Self) {
        let (bytes, said) = match self {
            Self::Uncounted => return (Some(false), self),
            Self::Known(b) => (b, true),
            Self::Unsaid(b) => (b, false),
        };
        let asked = over.saturating_mul(WRITTEN);
        let left = bytes.saturating_sub(asked);
        let at_work = (bytes >= asked).then_some(true).or(said.then_some(false));
        let left = Self::Known(left.min(WRITTEN.saturating_mul(SPREAD)));
        (at_work, left)
    }
}

impl Work {
    /// A reading. `None`: it could not be read, and the time since the last reading is not counted.
    pub fn read(&mut self, now: Millis, reading: Option<Used>) {
        if self.aside > 0 {
            return;
        }
        if let (Some((at, before)), Some(used)) = (self.from, reading) {
            let cpu = used.cpu_usec.saturating_sub(before.cpu_usec);
            self.cpu = self.cpu.saturating_add(cpu);
            self.over = self.over.saturating_add(now.saturating_sub(at));
            self.writes = self.writes.read(before.written_bytes, used.written_bytes);
        }
        self.from = reading.map(|used| (now, used));
    }

    /// The engine begins to run a command in it.
    pub fn set_aside(&mut self, now: Millis, reading: Option<Used>) {
        self.read(now, reading);
        self.from = None;
        self.aside = self.aside.saturating_add(1);
    }

    /// That command is over.
    pub fn resume(&mut self, now: Millis, reading: Option<Used>) {
        self.aside = self.aside.saturating_sub(1);
        self.read(now, reading);
    }

    /// Whether it was at work in the time counted, which begins anew. `None`: that is not known. The time is under a
    /// second, and what was counted stays; or its CPU was quiet and one look did not say what it had written.
    pub fn judged(&mut self) -> Option<bool> {
        if self.over < LEAST {
            return None;
        }
        let busy = self.cpu >= self.over.saturating_mul(CPU);
        let (writing, left) = self.writes.judged(self.over);
        (self.cpu, self.over, self.writes) = (0, 0, left);
        if busy { Some(true) } else { writing }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOK: Millis = 30 * SECOND;

    /// A reading of a guest that does not count what is written.
    #[allow(clippy::unnecessary_wraps)] // WHY: a reading is what every step takes
    fn used(cpu_usec: u64) -> Option<Used> {
        Some(Used {
            cpu_usec,
            written_bytes: None,
        })
    }

    /// A reading of a program that uses no CPU.
    #[allow(clippy::unnecessary_wraps)] // WHY: as above
    fn wrote(bytes: u64) -> Option<Used> {
        Some(Used {
            cpu_usec: 0,
            written_bytes: Some(bytes),
        })
    }

    #[test]
    fn at_work_is_a_share_of_the_time_gone_by() {
        for (used_ms, over, at_work) in [
            (0, LOOK, Some(false)),
            // An idle Valkey, as measured.
            (24, LOOK, Some(false)),
            (149, LOOK, Some(false)),
            (150, LOOK, Some(true)),
            (30_000, LOOK, Some(true)),
            (5, LEAST, Some(true)),
            (4, LEAST, Some(false)),
            (900, LEAST - 1, None),
        ] {
            let mut w = Work::default();
            w.read(1_000, used(77));
            w.read(1_000 + over, used(77 + used_ms * 1000));
            assert_eq!(w.judged(), at_work, "{used_ms} ms over {over} ms");
            // Judged, it begins anew; not judged, what was counted stays and adds up.
            if at_work.is_some() {
                assert_eq!(w.judged(), None);
            } else {
                w.read(1_001 + over, used(77 + used_ms * 1000));
                assert_eq!(w.judged(), Some(true));
            }
        }
    }

    #[test]
    fn a_reading_that_fails_leaves_its_time_out() {
        let mut w = Work::default();
        assert_eq!(w.judged(), None, "nothing read");
        w.read(0, used(0));
        w.read(LOOK, None);
        w.read(2 * LOOK, used(60_000_000));
        assert_eq!(w.judged(), None, "nothing is known of that time");
        w.read(3 * LOOK, used(60_000_000));
        assert_eq!(w.judged(), Some(false));
        // A count that went back is not work.
        w.read(4 * LOOK, used(5));
        assert_eq!(w.judged(), Some(false));
    }

    /// The engine's own commands, one after another or two at once, are no work of the container's; what it does beside
    /// them is.
    #[test]
    fn what_the_engine_runs_in_it_is_set_aside() {
        for busy in [false, true] {
            let (mut w, mut now, mut cpu) = (Work::default(), 0, 0);
            let rate = if busy { 500 } else { 1 };
            w.read(now, used(cpu));
            for _ in 0..5 {
                (now, cpu) = (now + 4 * SECOND, cpu + 4 * SECOND * rate);
                w.set_aside(now, used(cpu));
                (now, cpu) = (now + SECOND, cpu + 1_000_000);
                w.set_aside(now, used(cpu));
                // A look while they run counts nothing.
                w.read(now, used(cpu));
                w.resume(now, used(cpu));
                (now, cpu) = (now + SECOND, cpu + 1_000_000);
                w.resume(now, used(cpu));
            }
            assert_eq!(w.judged(), Some(busy));
        }
    }

    /// What is known of each figure, and what follows: one that is at work settles it, one that is quiet waits for word
    /// of the other, unless that is never to be had.
    #[test]
    fn two_figures_are_judged_together() {
        #[derive(Debug, Clone, Copy)]
        enum Disk {
            /// The guest does not count them.
            Never,
            /// It does, and did not say this time.
            Unsaid,
            Few,
            Many,
        }
        use Disk::{Few, Many, Never, Unsaid};
        for (busy, writes, at_work) in [
            (false, Never, Some(false)),
            (true, Never, Some(true)),
            (false, Unsaid, None),
            (true, Unsaid, Some(true)),
            (false, Few, Some(false)),
            (true, Few, Some(true)),
            (false, Many, Some(true)),
            (true, Many, Some(true)),
        ] {
            let mut w = Work::default();
            let known = !matches!(writes, Never);
            // Long idle, so that nothing written before counts.
            let (mut now, mut cpu_usec, mut bytes) = (0, 0, 0);
            let read = |w: &mut Work, now, cpu_usec, written: Option<u64>| {
                let written_bytes = written.filter(|_| known);
                w.read(
                    now,
                    Some(Used {
                        cpu_usec,
                        written_bytes,
                    }),
                );
                w.judged()
            };
            read(&mut w, now, cpu_usec, Some(bytes));
            for _ in 0..10 {
                now += LOOK;
                read(&mut w, now, cpu_usec, Some(bytes));
            }
            now += LOOK;
            cpu_usec += if busy { LOOK * 500 } else { 0 };
            bytes += if matches!(writes, Many) {
                LOOK * 1000
            } else {
                4096
            };
            let written = (!matches!(writes, Unsaid)).then_some(bytes);
            assert_eq!(
                read(&mut w, now, cpu_usec, written),
                at_work,
                "busy {busy}, writes {writes:?}"
            );
        }
    }

    /// A steady writer's bytes reach the disk in bursts, up to 35 s apart: whichever way the looks fall between them, it
    /// is at work at every one, and quiet soon after it ends.
    #[test]
    fn a_steady_writer_is_at_work_between_its_bursts() {
        const EVERY: Millis = 35 * SECOND;
        for rate in [100_u64, 1_000] {
            for first in (0..35).map(|s| s * SECOND) {
                let written = |now: Millis| {
                    let bursts = (now + EVERY - first) / EVERY;
                    bursts * EVERY * rate
                };
                let mut w = Work::default();
                w.read(0, wrote(written(0)));
                for look in 1..=60 {
                    w.read(look * LOOK, wrote(written(look * LOOK)));
                    assert_eq!(w.judged(), Some(true), "{rate} B/ms, {first}, look {look}");
                }
                let all = written(60 * LOOK);
                let quiet = (61..).find(|look| {
                    w.read(look * LOOK, wrote(all));
                    w.judged() == Some(false)
                });
                assert!(quiet.is_some_and(|look| look <= 65), "{quiet:?}");
            }
        }
    }

    /// One that has written nothing since it was first looked at is quiet once a burst would have shown.
    #[test]
    fn one_that_writes_nothing_is_quiet_from_the_second_look() {
        let mut w = Work::default();
        let judged = [0, 1, 2, 3].map(|look| {
            w.read(look * LOOK, wrote(7 << 20));
            w.judged()
        });
        assert_eq!(judged, [None, Some(true), Some(false), Some(false)]);
    }

    /// An idle database writes a little now and then, and it is quiet; so is one that wrote a great deal once.
    #[test]
    fn a_little_now_and_then_is_no_work() {
        let (mut w, mut bytes) = (Work::default(), 0);
        w.read(0, wrote(bytes));
        for look in 1..=40_u64 {
            bytes += match look {
                5 => 4 << 30,
                _ if look % 2 == 0 => 64 << 10,
                _ => 0,
            };
            w.read(look * LOOK, wrote(bytes));
            let at_work = w.judged();
            if look >= 10 {
                assert_eq!(at_work, Some(false), "look {look}");
            }
        }
    }

    /// What a command of the engine's writes is not the container's.
    #[test]
    fn what_a_check_writes_is_set_aside() {
        let (mut w, mut now, mut bytes) = (Work::default(), 0, 0);
        w.read(now, wrote(bytes));
        for look in 0..20 {
            now += LOOK - SECOND;
            w.set_aside(now, wrote(bytes));
            (now, bytes) = (now + SECOND, bytes + (50 << 20));
            w.resume(now, wrote(bytes));
            let at_work = w.judged();
            if look >= 5 {
                assert_eq!(at_work, Some(false), "look {look}");
            }
        }
    }
}
