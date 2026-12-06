//! When a container "keeps exiting": the rule behind the engine's `container-keeps-exiting` notice.
//!
//! The rule: [`KEEPS_EXITING_AFTER`] exits with a code other than 0 within [`KEEPS_EXITING_WITHIN`], not counting
//! an exit the user asked for (a stop, a kill) or one the engine caused (a sleep, a VM that went away). Once
//! said, it holds for as long as the failures keep coming, and ends when the container exits with 0, is stopped
//! by the user, or has gone a whole window without another failure. Nothing here restarts anything: the restart
//! policy (or whoever starts the container again) is what makes it exit again.

use std::collections::VecDeque;

use crate::{Millis, SECOND};

/// This many failed exits...
pub const KEEPS_EXITING_AFTER: usize = 3;
/// ...within this long.
pub const KEEPS_EXITING_WITHIN: Millis = 60 * SECOND;
/// The failures remembered; more than the rule needs, so that the count told can grow past it.
const REMEMBERED: usize = 32;

/// What an exit, or the passing of time, means for the notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitsVerdict {
    /// Nothing to say, and nothing was being said.
    Quiet,
    /// It keeps exiting: say so, or say it again with the new numbers.
    KeepsExiting {
        /// Failed exits in the window (at most [`REMEMBERED`]).
        times: u32,
        /// From the first of them to the last.
        within: Millis,
    },
    /// It was said, and it is over: take the notice back.
    Recovered,
}

/// One container's failed exits, as a machine fed exits and a clock.
#[derive(Debug, Clone, Default)]
pub struct Exits {
    failed: VecDeque<Millis>,
    said: bool,
}

impl Exits {
    /// Nothing has failed.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the notice stands.
    #[must_use]
    pub fn said(&self) -> bool {
        self.said
    }

    /// Its process ended with `code`. `asked` is an exit somebody asked for (the user's stop or kill, the
    /// engine's sleep, a VM that went away): whatever its code, it is not a failure of the container's.
    pub fn exited(&mut self, code: i32, asked: bool, now: Millis) -> ExitsVerdict {
        if code == 0 || asked {
            return self.over();
        }
        let from = now.saturating_sub(KEEPS_EXITING_WITHIN);
        // While the notice stands the count told is of the whole run of failures, not of the last window only.
        if !self.said {
            while self.failed.front().is_some_and(|at| *at < from) {
                self.failed.pop_front();
            }
        }
        if self.failed.len() == REMEMBERED {
            self.failed.pop_front();
        }
        self.failed.push_back(now);
        if !self.said && self.failed.len() < KEEPS_EXITING_AFTER {
            return ExitsVerdict::Quiet;
        }
        self.said = true;
        ExitsVerdict::KeepsExiting {
            times: u32::try_from(self.failed.len()).unwrap_or(u32::MAX),
            within: now.saturating_sub(self.failed.front().copied().unwrap_or(now)),
        }
    }

    /// The clock has moved: a whole window without another failure ends the notice. Call at [`Exits::deadline`].
    pub fn tick(&mut self, now: Millis) -> ExitsVerdict {
        match self.deadline() {
            Some(at) if now >= at => self.over(),
            _ => ExitsVerdict::Quiet,
        }
    }

    /// When the notice ends if nothing else fails; `None` while nothing is said.
    #[must_use]
    pub fn deadline(&self) -> Option<Millis> {
        let last = self.failed.back().filter(|_| self.said)?;
        Some(last.saturating_add(KEEPS_EXITING_WITHIN))
    }

    fn over(&mut self) -> ExitsVerdict {
        self.failed.clear();
        if std::mem::take(&mut self.said) {
            ExitsVerdict::Recovered
        } else {
            ExitsVerdict::Quiet
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ExitsVerdict::{KeepsExiting, Quiet, Recovered};
    use super::*;

    /// What happens to a container, at a time in seconds.
    #[derive(Clone, Copy)]
    enum Step {
        /// It exited by itself with this code.
        Exit(i32),
        /// It exited because somebody asked, with this code.
        Asked(i32),
        /// Only the clock moved.
        Tick,
    }
    use Step::{Asked, Exit, Tick};

    fn keeps(times: u32, secs: u64) -> ExitsVerdict {
        KeepsExiting {
            times,
            within: secs * SECOND,
        }
    }

    /// One row of the rule's table: a container's story, and what is said at each step of it.
    fn story(name: &str, steps: &[(u64, Step, ExitsVerdict)]) {
        let mut exits = Exits::new();
        for (n, (at, step, expected)) in steps.iter().enumerate() {
            let now = at * SECOND;
            let verdict = match *step {
                Exit(code) => exits.exited(code, false, now),
                Asked(code) => exits.exited(code, true, now),
                Tick => exits.tick(now),
            };
            assert_eq!(verdict, *expected, "{name}: step {n}, at {at} s");
        }
    }

    #[test]
    fn the_table_when_it_is_said() {
        story(
            "three failures inside a minute say it, at the third",
            &[
                (0, Exit(1), Quiet),
                (20, Exit(1), Quiet),
                (40, Exit(1), keeps(3, 40)),
            ],
        );
        story(
            "two are not enough, however fast",
            &[
                (0, Exit(1), Quiet),
                (1, Exit(137), Quiet),
                (300, Tick, Quiet),
            ],
        );
        let spread = [
            (0, Exit(1), Quiet),
            (40, Exit(1), Quiet),
            (61, Exit(1), Quiet),
            (70, Exit(1), keeps(3, 30)),
        ];
        story(
            "three over more than a minute say nothing: the first has left the window",
            &spread,
        );
        let again = [
            (0, Exit(2), Quiet),
            (1, Exit(2), Quiet),
            (2, Exit(2), keeps(3, 2)),
            (50, Exit(2), keeps(4, 50)),
            (105, Exit(2), keeps(5, 105)),
        ];
        story(
            "once said, each further failure says it again with the new count",
            &again,
        );
    }

    #[test]
    fn the_table_when_it_ends() {
        let said = [
            (0, Exit(1), Quiet),
            (1, Exit(1), Quiet),
            (2, Exit(1), keeps(3, 2)),
        ];
        let then = |more: &[(u64, Step, ExitsVerdict)]| [&said[..], more].concat();
        story(
            "a clean exit ends it, and the count starts again",
            &then(&[
                (3, Exit(0), Recovered),
                (4, Exit(1), Quiet),
                (5, Exit(1), Quiet),
            ]),
        );
        story(
            "a stop the user asked for ends it, whatever the code",
            &then(&[(3, Asked(137), Recovered)]),
        );
        story(
            "a whole minute without another failure ends it, and not a second sooner",
            &then(&[(61, Tick, Quiet), (62, Tick, Recovered), (63, Tick, Quiet)]),
        );
    }

    #[test]
    fn the_table_when_an_exit_is_not_a_failure() {
        let asked = [
            (0, Asked(137), Quiet),
            (1, Asked(143), Quiet),
            (2, Asked(255), Quiet),
            (3, Exit(1), Quiet),
        ];
        story("an exit that was asked for is never a failure", &asked);
        let clean = [
            (0, Exit(1), Quiet),
            (1, Exit(1), Quiet),
            (2, Exit(0), Quiet),
            (3, Exit(1), Quiet),
            (4, Exit(1), Quiet),
            (5, Exit(1), keeps(3, 2)),
        ];
        story(
            "a clean exit among failures not yet said starts the count again",
            &clean,
        );
    }

    #[test]
    fn the_deadline_is_a_window_after_the_last_failure_while_it_is_said() {
        let mut exits = Exits::new();
        assert_eq!(exits.deadline(), None);
        exits.exited(1, false, 0);
        exits.exited(1, false, SECOND);
        assert_eq!(exits.deadline(), None, "nothing said yet");
        exits.exited(1, false, 2 * SECOND);
        assert_eq!(exits.deadline(), Some(62 * SECOND));
        exits.exited(1, false, 30 * SECOND);
        assert_eq!(exits.deadline(), Some(90 * SECOND));
    }

    #[test]
    fn what_is_remembered_is_bounded() {
        let mut exits = Exits::new();
        for n in 0..1000 {
            exits.exited(1, false, n * 100);
        }
        assert_eq!(exits.failed.len(), REMEMBERED);
        let last = KeepsExiting {
            times: 32,
            within: 3_100,
        };
        assert_eq!(exits.exited(1, false, 100_000), last);
    }
}
