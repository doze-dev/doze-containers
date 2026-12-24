//! When a running container is ready, as a machine fed its probe's outcomes and a clock.
//!
//! A run begins `starting` and is probed until the probe passes (`ready`) or its bound has gone by (`not ready`,
//! with what was missing). The machine says when the next probe is due: at once, then after a pause that doubles
//! up to a ceiling, and never past the bound, so the last probe is made at the bound and not a pause before it.
//! Once the run is ready, or not ready, or over, it asks for nothing: nothing is probed while nothing starts. One
//! exception is fed from outside: a use of a container that is not ready (a connection) may probe it once more, and
//! a pass then makes it ready; that is a look somebody caused, not a timer.

use crate::{Millis, SECOND};

mod late;

pub use late::{Going, SETTING_UP};

/// What a container is given to become ready when it does not say: well past a database's first start on a small
/// VM (an `initdb` or a first `mariadb-install-db` on a fresh volume takes tens of seconds there).
pub const READY_WITHIN: Millis = 120 * SECOND;

/// How a probe is paced: its first pause after a miss, and the longest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pace {
    /// The pause after the first miss; it doubles with each miss after.
    pub first: Millis,
    /// The longest pause.
    pub longest: Millis,
}

impl Pace {
    /// A probe that costs a read (which ports listen, what the log holds): 10 ms, up to four a second.
    pub const LOOK: Self = Self {
        first: 10,
        longest: 250,
    };
    /// A probe that runs something (a command in the container, a request to its server): 100 ms, up to one a second.
    pub const RUN: Self = Self {
        first: 100,
        longest: SECOND,
    };

    /// The pause after miss number `misses` (the first is 1).
    #[must_use]
    pub fn after(self, misses: u32) -> Millis {
        let doubled = self
            .first
            .saturating_mul(1u64 << misses.saturating_sub(1).min(20));
        doubled.clamp(self.first.min(self.longest), self.longest)
    }
}

/// Where a container is on the way to ready.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ReadyPhase {
    /// It does not run (never started, exited, asleep): nothing to be ready.
    #[default]
    Off,
    /// Its process runs and its probe has not passed.
    Starting,
    /// Its probe passed, this long after its process started.
    Ready {
        /// From the start of the run to the pass.
        took: Millis,
    },
    /// Its probe did not pass within the bound: what was missing at the last look.
    NotReady {
        /// What was missing, in a few words (`port 5432 does not listen`).
        missing: String,
        /// What it is at, as of the last look.
        going: Going,
    },
}

/// What the machine asks for after it is fed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadyAction {
    /// Nothing: no probe is due and nothing changed.
    Nothing,
    /// Probe again after this long.
    Probe {
        /// The pause before it; 0: now.
        after: Millis,
    },
    /// The phase changed: tell whoever waits and whoever watches. No probe is due.
    Tell,
}

/// One container's readiness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Readiness {
    phase: ReadyPhase,
    /// When the run began.
    began: Millis,
    /// How long it is given.
    within: Millis,
    pace: Pace,
    /// Misses of this run so far.
    misses: u32,
}

impl Default for Readiness {
    fn default() -> Self {
        Self {
            phase: ReadyPhase::Off,
            began: 0,
            within: READY_WITHIN,
            pace: Pace::LOOK,
            misses: 0,
        }
    }
}

impl Readiness {
    /// Where it is.
    #[must_use]
    pub fn phase(&self) -> &ReadyPhase {
        &self.phase
    }

    /// How long this run is given.
    #[must_use]
    pub fn within(&self) -> Millis {
        self.within
    }

    /// When this run's bound is over.
    #[must_use]
    pub fn deadline(&self) -> Millis {
        self.began.saturating_add(self.within)
    }

    /// How long is left of the bound at `now`; 0 once it is over, and whenever it is not starting.
    #[must_use]
    pub fn left(&self, now: Millis) -> Millis {
        match self.phase {
            ReadyPhase::Starting => self.deadline().saturating_sub(now),
            _ => 0,
        }
    }

    /// Probes of this run that missed.
    #[must_use]
    pub fn misses(&self) -> u32 {
        self.misses
    }

    /// A run began at `now`, given `within` to become ready: whatever it was, it is starting, and its first probe
    /// is due at once.
    pub fn began(&mut self, now: Millis, within: Millis, pace: Pace) -> ReadyAction {
        *self = Self {
            phase: ReadyPhase::Starting,
            began: now,
            within,
            pace,
            misses: 0,
        };
        ReadyAction::Probe { after: 0 }
    }

    /// A probe passed at `now`. A starting run is ready; so is one that was not ready in time (a later look found
    /// it up). A pass of a run that is ready already, or over, changes nothing.
    pub fn passed(&mut self, now: Millis) -> ReadyAction {
        match self.phase {
            ReadyPhase::Starting | ReadyPhase::NotReady { .. } => {
                self.phase = ReadyPhase::Ready {
                    took: now.saturating_sub(self.began),
                };
                ReadyAction::Tell
            }
            ReadyPhase::Off | ReadyPhase::Ready { .. } => ReadyAction::Nothing,
        }
    }

    /// A probe missed at `now`: `missing` says what was not there. A starting run within its bound is probed
    /// again, after the pace's pause or at the bound, whichever is first; at the bound it is not ready. A miss of
    /// a run that is ready stays ready (a probe that was under way when it passed), and one that is not ready or
    /// over stays so.
    pub fn missed(&mut self, now: Millis, missing: &str) -> ReadyAction {
        if self.phase != ReadyPhase::Starting {
            return ReadyAction::Nothing;
        }
        let left = self.deadline().saturating_sub(now);
        if left == 0 {
            self.phase = ReadyPhase::NotReady {
                missing: missing.to_owned(),
                going: Going::Early,
            };
            return ReadyAction::Tell;
        }
        self.misses = self.misses.saturating_add(1);
        ReadyAction::Probe {
            after: self.pace.after(self.misses).min(left),
        }
    }

    /// The run under way is to be judged another way from `now` on: given `within` from its start, and with `pace` by
    /// another probe. Another probe is begun with at once: a run that was settled by the last one is starting again, with
    /// the whole of its time before it, for nothing is known of it by this one. By the same probe, one that was late
    /// goes on if more time makes it early again; one that is ready stays so.
    pub fn judged_anew(&mut self, now: Millis, within: Millis, probe: Option<Pace>) -> ReadyAction {
        match (&self.phase, probe) {
            (ReadyPhase::Off, _) => return ReadyAction::Nothing,
            (ReadyPhase::Starting, Some(pace)) => {
                let began = self.began;
                return self.began(began, within, pace);
            }
            (_, Some(pace)) => return self.began(now, within, pace),
            (_, None) => self.within = within,
        }
        if matches!(self.phase, ReadyPhase::NotReady { .. }) && self.deadline() > now {
            let (began, pace) = (self.began, self.pace);
            return self.began(began, within, pace);
        }
        ReadyAction::Nothing
    }

    /// The run is over (its process ended: an exit, a stop, a sleep): nothing is ready, and nothing is probed.
    pub fn ended(&mut self) -> ReadyAction {
        if self.phase == ReadyPhase::Off {
            return ReadyAction::Nothing;
        }
        self.phase = ReadyPhase::Off;
        ReadyAction::Tell
    }
}

#[cfg(test)]
mod tests {
    use super::ReadyAction::{Nothing, Probe, Tell};
    use super::*;

    /// What is fed to the machine.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Fed {
        Began,
        Passed,
        MissedInTime,
        MissedAtTheBound,
        Ended,
        /// By another probe.
        Reprobed,
        /// By the same probe, with more time than has gone by, and with less.
        Lengthened,
        Shortened,
    }
    const FED: [Fed; 8] = [
        Fed::Began,
        Fed::Passed,
        Fed::MissedInTime,
        Fed::MissedAtTheBound,
        Fed::Ended,
        Fed::Reprobed,
        Fed::Lengthened,
        Fed::Shortened,
    ];

    /// The four phases by name, so that the table is over names and not values.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum In {
        Off,
        Starting,
        Ready,
        NotReady,
    }
    const IN: [In; 4] = [In::Off, In::Starting, In::Ready, In::NotReady];

    const BEGAN: Millis = 1_000;
    const WITHIN: Millis = 60 * SECOND;

    /// A machine in the named phase, of a run that began at [`BEGAN`].
    fn machine(phase: In) -> Readiness {
        let mut r = Readiness::default();
        if phase == In::Off {
            return r;
        }
        r.began(BEGAN, WITHIN, Pace::LOOK);
        match phase {
            In::Ready => {
                r.passed(BEGAN + 500);
            }
            In::NotReady => {
                r.missed(BEGAN + WITHIN, "port 5432 does not listen");
            }
            In::Off | In::Starting => {}
        }
        r
    }

    fn named(r: &Readiness) -> In {
        match r.phase() {
            ReadyPhase::Off => In::Off,
            ReadyPhase::Starting => In::Starting,
            ReadyPhase::Ready { .. } => In::Ready,
            ReadyPhase::NotReady { .. } => In::NotReady,
        }
    }

    fn feed(r: &mut Readiness, fed: Fed) -> ReadyAction {
        match fed {
            Fed::Began => r.began(BEGAN + 5_000, WITHIN, Pace::LOOK),
            Fed::Passed => r.passed(BEGAN + 2_000),
            Fed::MissedInTime => r.missed(BEGAN + 2_000, "port 5432 does not listen"),
            Fed::MissedAtTheBound => r.missed(BEGAN + WITHIN, "port 5432 does not listen"),
            Fed::Ended => r.ended(),
            Fed::Reprobed => r.judged_anew(BEGAN + 70 * SECOND, WITHIN, Some(Pace::RUN)),
            Fed::Lengthened => r.judged_anew(BEGAN + 70 * SECOND, 2 * WITHIN, None),
            Fed::Shortened => r.judged_anew(BEGAN + 70 * SECOND, SECOND, None),
        }
    }

    /// The whole table: every phase fed everything. A row is (from, fed, to, whether a probe is asked for,
    /// whether a change is told).
    const TABLE: [(In, Fed, In, bool, bool); 32] = [
        (In::Off, Fed::Began, In::Starting, true, false),
        (In::Off, Fed::Passed, In::Off, false, false),
        (In::Off, Fed::MissedInTime, In::Off, false, false),
        (In::Off, Fed::MissedAtTheBound, In::Off, false, false),
        (In::Off, Fed::Ended, In::Off, false, false),
        (In::Starting, Fed::Began, In::Starting, true, false),
        (In::Starting, Fed::Passed, In::Ready, false, true),
        (In::Starting, Fed::MissedInTime, In::Starting, true, false),
        (
            In::Starting,
            Fed::MissedAtTheBound,
            In::NotReady,
            false,
            true,
        ),
        (In::Starting, Fed::Ended, In::Off, false, true),
        (In::Ready, Fed::Began, In::Starting, true, false),
        (In::Ready, Fed::Passed, In::Ready, false, false),
        (In::Ready, Fed::MissedInTime, In::Ready, false, false),
        (In::Ready, Fed::MissedAtTheBound, In::Ready, false, false),
        (In::Ready, Fed::Ended, In::Off, false, true),
        (In::NotReady, Fed::Began, In::Starting, true, false),
        (In::NotReady, Fed::Passed, In::Ready, false, true),
        (In::NotReady, Fed::MissedInTime, In::NotReady, false, false),
        (
            In::NotReady,
            Fed::MissedAtTheBound,
            In::NotReady,
            false,
            false,
        ),
        (In::NotReady, Fed::Ended, In::Off, false, true),
        (In::Off, Fed::Reprobed, In::Off, false, false),
        (In::Off, Fed::Lengthened, In::Off, false, false),
        (In::Off, Fed::Shortened, In::Off, false, false),
        (In::Starting, Fed::Reprobed, In::Starting, true, false),
        (In::Starting, Fed::Lengthened, In::Starting, false, false),
        (In::Starting, Fed::Shortened, In::Starting, false, false),
        (In::Ready, Fed::Reprobed, In::Starting, true, false),
        (In::Ready, Fed::Lengthened, In::Ready, false, false),
        (In::Ready, Fed::Shortened, In::Ready, false, false),
        (In::NotReady, Fed::Reprobed, In::Starting, true, false),
        (In::NotReady, Fed::Lengthened, In::Starting, true, false),
        (In::NotReady, Fed::Shortened, In::NotReady, false, false),
    ];

    #[test]
    fn every_phase_fed_everything_goes_where_the_table_says() {
        // The table has a row for every pair, once.
        for from in IN {
            for fed in FED {
                let rows = TABLE
                    .iter()
                    .filter(|(f, e, ..)| *f == from && *e == fed)
                    .count();
                assert_eq!(rows, 1, "{from:?} fed {fed:?} has {rows} rows");
            }
        }
        for (from, fed, to, probes, tells) in TABLE {
            let mut r = machine(from);
            let action = feed(&mut r, fed);
            assert_eq!(named(&r), to, "{from:?} fed {fed:?}");
            assert_eq!(
                matches!(action, Probe { .. }),
                probes,
                "{from:?} fed {fed:?} answered {action:?}"
            );
            assert_eq!(
                action == Tell,
                tells,
                "{from:?} fed {fed:?} answered {action:?}"
            );
        }
    }

    #[test]
    fn nothing_is_probed_unless_it_is_starting() {
        // The only rows that ask for a probe end in `starting`: a ready, late or ended run never has a timer.
        for (from, fed, to, probes, _) in TABLE {
            if probes {
                assert_eq!(to, In::Starting, "{from:?} fed {fed:?} probes while {to:?}");
            }
        }
        for phase in [In::Off, In::Ready, In::NotReady] {
            assert_eq!(machine(phase).left(BEGAN + 1), 0, "{phase:?} has time left");
        }
    }

    #[test]
    fn feeding_the_same_thing_twice_is_feeding_it_once() {
        for from in IN {
            for fed in FED {
                let mut once = machine(from);
                feed(&mut once, fed);
                let mut twice = once.clone();
                let again = feed(&mut twice, fed);
                assert_eq!(
                    twice.phase(),
                    once.phase(),
                    "{from:?} fed {fed:?} twice moved again"
                );
                // What settled a run is told once: the second time changes nothing and says nothing.
                if !matches!(fed, Fed::Began | Fed::MissedInTime | Fed::Reprobed) {
                    assert_eq!(again, Nothing, "{from:?} fed {fed:?} twice");
                }
            }
        }
    }

    #[test]
    fn the_pause_doubles_to_its_ceiling_and_the_last_probe_is_at_the_bound() {
        let pauses: Vec<Millis> = (1..=8).map(|n| Pace::LOOK.after(n)).collect();
        assert_eq!(pauses, [10, 20, 40, 80, 160, 250, 250, 250]);
        let pauses: Vec<Millis> = (1..=6).map(|n| Pace::RUN.after(n)).collect();
        assert_eq!(pauses, [100, 200, 400, 800, 1000, 1000]);
        assert_eq!(Pace::RUN.after(0), 100);
        assert_eq!(Pace::RUN.after(u32::MAX), 1000);
        // Driven to its bound by its own answers: every probe is within the bound, the last one at it.
        let mut r = Readiness::default();
        let mut now = BEGAN;
        let mut action = r.began(now, 3 * SECOND, Pace::RUN);
        let mut probes = 0;
        while let Probe { after } = action {
            now += after;
            assert!(now <= BEGAN + 3 * SECOND, "a probe past the bound at {now}");
            probes += 1;
            action = r.missed(now, "exec exited 2");
        }
        assert_eq!(action, Tell);
        assert_eq!(now, BEGAN + 3 * SECOND);
        // At 0, 100, 300, 700, 1500, 2500 and 3000 ms.
        assert_eq!(probes, 7);
        assert_eq!(r.misses(), 6);
        assert_eq!(
            r.phase(),
            &ReadyPhase::NotReady {
                missing: "exec exited 2".into(),
                going: Going::Early,
            }
        );
    }

    /// Judged another way, a run that starts keeps the time it has used; a settled one has all of the new.
    #[test]
    fn a_run_judged_anew_has_the_time_it_is_given() {
        let now = BEGAN + 70 * SECOND;
        for (from, by, deadline) in [
            (In::Starting, Some(Pace::RUN), BEGAN + 90 * SECOND),
            (In::Starting, None, BEGAN + 90 * SECOND),
            (In::NotReady, None, BEGAN + 90 * SECOND),
            (In::NotReady, Some(Pace::RUN), now + 90 * SECOND),
            (In::Ready, Some(Pace::RUN), now + 90 * SECOND),
        ] {
            let mut r = machine(from);
            r.judged_anew(now, 90 * SECOND, by);
            assert_eq!(r.deadline(), deadline, "{from:?} {by:?}");
        }
    }

    #[test]
    fn a_run_says_how_long_it_took_and_how_long_it_has_left() {
        let mut r = Readiness::default();
        assert_eq!(r.phase(), &ReadyPhase::Off);
        assert_eq!(r.began(BEGAN, WITHIN, Pace::LOOK), Probe { after: 0 });
        assert_eq!((r.within(), r.deadline()), (WITHIN, BEGAN + WITHIN));
        assert_eq!(r.left(BEGAN + 20 * SECOND), 40 * SECOND);
        assert_eq!(r.left(BEGAN + 61 * SECOND), 0);
        assert_eq!(
            r.missed(BEGAN + 5, "port 5432 does not listen"),
            Probe { after: 10 }
        );
        assert_eq!(r.passed(BEGAN + 1_840), Tell);
        assert_eq!(r.phase(), &ReadyPhase::Ready { took: 1_840 });
        // A run that was late and is found up at a later use says how long it really took.
        let mut late = machine(In::NotReady);
        assert_eq!(late.passed(BEGAN + 90 * SECOND), Tell);
        assert_eq!(late.phase(), &ReadyPhase::Ready { took: 90 * SECOND });
        // A new run forgets the last one's misses and its bound.
        assert_eq!(
            late.began(BEGAN + 200 * SECOND, 5 * SECOND, Pace::RUN),
            Probe { after: 0 }
        );
        assert_eq!((late.misses(), late.within()), (0, 5 * SECOND));
    }
}
