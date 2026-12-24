//! A run that was not ready within its bound: how long it is left alone for. It may be a database half way through its
//! first start, and one that is put to sleep there comes up the next time with a part of its data. So a late run may be
//! setting itself up for as long as it is not long up ([`SETTING_UP`]), and after that for as long as it is at work. One
//! that has had its time and does nothing is idle like any other: a probe that can never pass keeps nothing awake.
//!
//! This is the one place the rule is. The engine says its outcome ([`Readiness::may_set_up`]) in the container's view,
//! and doze's stack daemon, which sleeps its containers by a rule of its own, follows that.

use super::{Readiness, ReadyAction, ReadyPhase};
use crate::{MINUTE, Millis};

/// How long after its start a late run is left alone whatever it does.
pub const SETTING_UP: Millis = 60 * MINUTE;

/// What a late run is at, as of the last look at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Going {
    /// Not long up: it may be setting itself up, at work or not.
    #[default]
    Early,
    /// It has had its time and is at work.
    Working,
    /// It has had its time and does nothing.
    Quiet,
}

impl Readiness {
    /// What a late run is at; `None` for one that is not late.
    #[must_use]
    pub fn going(&self) -> Option<Going> {
        match self.phase {
            ReadyPhase::NotReady { going, .. } => Some(going),
            _ => None,
        }
    }

    /// Whether it may still be setting itself up, so that it is not to be put to sleep for being idle.
    #[must_use]
    pub fn may_set_up(&self) -> bool {
        self.phase == ReadyPhase::Starting || self.going().is_some_and(|g| g != Going::Quiet)
    }

    /// A late run was looked at, `now`: whether it has `worked` since the last look (`None`: that is not known), and how
    /// long a run may set itself up for whatever it does ([`SETTING_UP`]). Not known is not idle: nothing is concluded.
    pub fn looked(&mut self, now: Millis, setting_up: Millis, worked: Option<bool>) -> ReadyAction {
        let early = now < self.began.saturating_add(setting_up);
        let ReadyPhase::NotReady { going, .. } = &mut self.phase else {
            return ReadyAction::Nothing;
        };
        let next = match (early, worked, *going) {
            (true, _, _) => Going::Early,
            (false, Some(true), _) | (false, None, Going::Early) => Going::Working,
            (false, Some(false), _) => Going::Quiet,
            (false, None, as_it_was) => as_it_was,
        };
        if std::mem::replace(going, next) == next {
            ReadyAction::Nothing
        } else {
            ReadyAction::Tell
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Pace;
    use super::*;
    use crate::SECOND;
    use ReadyAction::{Nothing, Tell};

    const BEGAN: Millis = 5_000;
    const WITHIN: Millis = 60 * SECOND;
    const PAST: Millis = BEGAN + SETTING_UP;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum In {
        Off,
        Starting,
        Ready,
        Late(Going),
    }
    const EARLY: In = In::Late(Going::Early);
    const WORKING: In = In::Late(Going::Working);
    const QUIET: In = In::Late(Going::Quiet);
    const IN: [In; 6] = [In::Off, In::Starting, In::Ready, EARLY, WORKING, QUIET];

    /// A look: whether its hour is over, and what was measured.
    type Look = (bool, Option<bool>);
    const LOOKS: [Look; 6] = [
        (false, Some(true)),
        (false, Some(false)),
        (false, None),
        (true, Some(true)),
        (true, Some(false)),
        (true, None),
    ];

    fn machine(at: In) -> Readiness {
        let mut r = Readiness::default();
        if at == In::Off {
            return r;
        }
        let _ = r.began(BEGAN, WITHIN, Pace::LOOK);
        match at {
            In::Ready => {
                let _ = r.passed(BEGAN + 1);
            }
            In::Late(going) => {
                let _ = r.missed(BEGAN + WITHIN, "port 5432 does not listen");
                let worked = match going {
                    Going::Early => return r,
                    Going::Working => true,
                    Going::Quiet => false,
                };
                let _ = r.looked(PAST, SETTING_UP, Some(worked));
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
            ReadyPhase::NotReady { going, .. } => In::Late(*going),
        }
    }

    fn look(r: &mut Readiness, (past, worked): Look) -> ReadyAction {
        // The last moment of the hour, and the first after it.
        r.looked(PAST - u64::from(!past), SETTING_UP, worked)
    }

    /// Where each look leads from each state. A look within the hour cannot follow one after it, since a clock does not
    /// go back; it is fed all the same, and leaves the run alone as any within the hour does.
    #[test]
    fn every_state_looked_at_goes_where_the_table_says() {
        for at in IN {
            for seen in LOOKS {
                let to = match (at, seen) {
                    // Only a late run is at anything.
                    (In::Off | In::Starting | In::Ready, _) => at,
                    // Within its hour, at work or not.
                    (_, (false, _)) => EARLY,
                    // Late and busy past the hour.
                    (_, (true, Some(true))) => WORKING,
                    // Late and idle past the hour.
                    (_, (true, Some(false))) => QUIET,
                    // Not known: not idle, and no news of one already told.
                    (In::Late(Going::Early), (true, None)) => WORKING,
                    (In::Late(_), (true, None)) => at,
                };
                let mut r = machine(at);
                assert_eq!(named(&r), at);
                let told = look(&mut r, seen);
                assert_eq!(named(&r), to, "{at:?} seen {seen:?}");
                let news = if to == at { Nothing } else { Tell };
                assert_eq!(told, news, "{at:?} seen {seen:?}");
                assert_eq!(
                    r.may_set_up(),
                    matches!(to, In::Starting | EARLY | WORKING),
                    "{at:?} seen {seen:?}"
                );
                // Seen the same again, it is no news.
                assert_eq!(look(&mut r, seen), Nothing, "{at:?} seen {seen:?} twice");
                assert_eq!(named(&r), to, "{at:?} seen {seen:?} twice");
            }
        }
    }

    /// Late, busy, then idle; busy again; and ready after the hour, from whatever it was at.
    #[test]
    fn a_late_run_is_followed_through_its_work_to_its_end() {
        let mut r = machine(EARLY);
        let mut now = PAST;
        for (worked, at) in [
            (true, WORKING),
            (true, WORKING),
            (false, QUIET),
            (true, WORKING),
            (false, QUIET),
        ] {
            now += 30 * SECOND;
            let _ = r.looked(now, SETTING_UP, Some(worked));
            assert_eq!(named(&r), at);
            let missing = "port 5432 does not listen";
            assert!(matches!(r.phase(), ReadyPhase::NotReady { missing: m, .. } if m == missing));
        }
        for going in [EARLY, WORKING, QUIET] {
            let mut r = machine(going);
            assert_eq!(r.passed(now), Tell, "{going:?}");
            assert_eq!(r.phase(), &ReadyPhase::Ready { took: now - BEGAN });
            assert!(!r.may_set_up());
            let mut r = machine(going);
            assert_eq!((r.ended(), named(&r)), (Tell, In::Off));
        }
    }
}
