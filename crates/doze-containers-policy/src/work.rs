//! Whether a container has been at work between two looks at it, from the CPU time its processes have used: the figure
//! the engine reads for `stats`. There is none of what it writes; writing takes CPU time too, and shows in this one.
//!
//! What the engine runs in the container itself (a readiness probe's command, a health check's) is counted by the kernel
//! with the container's own processes. So the time such a command runs is set aside: a check that costs a second of
//! CPU each time would else pass for work for ever.

use crate::{Millis, SECOND};

/// At work: at least this many microseconds of CPU time in each millisecond gone by, so half a hundredth of one CPU. An
/// idle database uses a sixth of that at the most, and a plain write of 10 MB/s a little more than it (measured:
/// `docs/port/containers/decisions/0027`).
const AT_WORK: u64 = 5;
/// The least time that says anything: over less, one tick of an idle program's clock is a large share.
const LEAST: Millis = SECOND;

/// The CPU time a container has used since it was last judged, outside of what is set aside.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Work {
    /// The last reading, and when; none while time is set aside.
    from: Option<(Millis, u64)>,
    /// CPU used in the time counted, in microseconds.
    used: u64,
    /// The time counted.
    over: Millis,
    /// Commands of the engine's running in it now.
    aside: u32,
}

impl Work {
    /// A reading: the CPU time its processes have used in all, in microseconds. `None`: it could not be read, and the
    /// time since the last reading is not counted.
    pub fn read(&mut self, now: Millis, cpu_usec: Option<u64>) {
        if self.aside > 0 {
            return;
        }
        if let (Some((at, before)), Some(cpu)) = (self.from, cpu_usec) {
            self.used = self.used.saturating_add(cpu.saturating_sub(before));
            self.over = self.over.saturating_add(now.saturating_sub(at));
        }
        self.from = cpu_usec.map(|cpu| (now, cpu));
    }

    /// The engine begins to run a command in it.
    pub fn set_aside(&mut self, now: Millis, cpu_usec: Option<u64>) {
        self.read(now, cpu_usec);
        self.from = None;
        self.aside = self.aside.saturating_add(1);
    }

    /// That command is over.
    pub fn resume(&mut self, now: Millis, cpu_usec: Option<u64>) {
        self.aside = self.aside.saturating_sub(1);
        self.read(now, cpu_usec);
    }

    /// Whether it was at work in the time counted, which begins anew; `None` while that is under [`LEAST`], and what was
    /// counted stays.
    pub fn judged(&mut self) -> Option<bool> {
        if self.over < LEAST {
            return None;
        }
        let at_work = self.used >= self.over.saturating_mul(AT_WORK);
        (self.used, self.over) = (0, 0);
        Some(at_work)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOK: Millis = 30 * SECOND;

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
            w.read(1_000, Some(77));
            w.read(1_000 + over, Some(77 + used_ms * 1000));
            assert_eq!(w.judged(), at_work, "{used_ms} ms over {over} ms");
            // Judged, it begins anew; not judged, what was counted stays and adds up.
            if at_work.is_some() {
                assert_eq!(w.judged(), None);
            } else {
                w.read(1_001 + over, Some(77 + used_ms * 1000));
                assert_eq!(w.judged(), Some(true));
            }
        }
    }

    #[test]
    fn a_reading_that_fails_leaves_its_time_out() {
        let mut w = Work::default();
        assert_eq!(w.judged(), None, "nothing read");
        w.read(0, Some(0));
        w.read(LOOK, None);
        w.read(2 * LOOK, Some(60_000_000));
        assert_eq!(w.judged(), None, "nothing is known of that time");
        w.read(3 * LOOK, Some(60_000_000));
        assert_eq!(w.judged(), Some(false));
        // A count that went back is not work.
        w.read(4 * LOOK, Some(5));
        assert_eq!(w.judged(), Some(false));
    }

    /// The engine's own commands, one after another or two at once, are no work of the container's; what it does beside
    /// them is.
    #[test]
    fn what_the_engine_runs_in_it_is_set_aside() {
        for busy in [false, true] {
            let (mut w, mut now, mut cpu) = (Work::default(), 0, 0);
            let rate = if busy { 500 } else { 1 };
            w.read(now, Some(cpu));
            for _ in 0..5 {
                (now, cpu) = (now + 4 * SECOND, cpu + 4 * SECOND * rate);
                w.set_aside(now, Some(cpu));
                (now, cpu) = (now + SECOND, cpu + 1_000_000);
                w.set_aside(now, Some(cpu));
                // A look while they run counts nothing.
                w.read(now, Some(cpu));
                w.resume(now, Some(cpu));
                (now, cpu) = (now + SECOND, cpu + 1_000_000);
                w.resume(now, Some(cpu));
            }
            assert_eq!(w.judged(), Some(busy));
        }
    }
}
