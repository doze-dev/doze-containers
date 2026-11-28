use std::collections::VecDeque;

use crate::{MINUTE, Millis};

/// How many gaps are remembered: about a week of a person's returns.
const KEPT: usize = 200;
/// Fewer gaps than this say nothing yet.
const ENOUGH: usize = 20;
/// The windows offered, shortest first.
const CANDIDATES: [Millis; 6] = [
    5 * MINUTE,
    10 * MINUTE,
    15 * MINUTE,
    30 * MINUTE,
    60 * MINUTE,
    120 * MINUTE,
];

/// The gaps between one use of the VM ending and the next beginning, most recent last.
#[derive(Debug, Clone, Default)]
pub struct Gaps {
    gaps: VecDeque<Millis>,
}

impl Gaps {
    /// No history.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records that the VM was wanted again `gap` after it was last let go.
    pub fn record(&mut self, gap: Millis) {
        if self.gaps.len() == KEPT {
            self.gaps.pop_front();
        }
        self.gaps.push_back(gap);
    }

    /// How many gaps are held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.gaps.len()
    }

    /// Whether none are.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.gaps.is_empty()
    }

    /// The share of returns a window of `window` would have found the VM still warm.
    #[must_use]
    pub fn covered(&self, window: Millis) -> f64 {
        if self.gaps.is_empty() {
            return 0.0;
        }
        self.gaps.iter().filter(|g| **g <= window).count() as f64 / self.gaps.len() as f64
    }

    /// The shortest of the offered windows that would have kept `target` (a share, such as two thirds) of returns
    /// warm, or `None` while there is too little history to say. If no window reaches the target, the one after
    /// which a longer window stops helping: returns that far apart are a new session, and a cold start is right.
    #[must_use]
    pub fn suggest(&self, target: f64) -> Option<Millis> {
        if self.gaps.len() < ENOUGH {
            return None;
        }
        if let Some(window) = CANDIDATES.iter().find(|w| self.covered(**w) >= target) {
            return Some(*window);
        }
        // nothing reaches the target: take the shortest window that covers all that the longest one does
        let best = CANDIDATES.last().map_or(0.0, |w| self.covered(*w));
        CANDIDATES
            .iter()
            .find(|w| self.covered(**w) >= best)
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gaps(minutes: &[u64]) -> Gaps {
        let mut g = Gaps::new();
        for m in minutes {
            g.record(m * MINUTE);
        }
        g
    }

    #[test]
    fn too_little_history_says_nothing() {
        assert_eq!(gaps(&[1; 19]).suggest(0.66), None);
        assert!(gaps(&[1; 20]).suggest(0.66).is_some());
    }

    #[test]
    fn short_gaps_want_a_short_window() {
        let mostly_short: Vec<u64> = (0..30).map(|i| if i % 5 == 0 { 300 } else { 3 }).collect();
        assert_eq!(gaps(&mostly_short).suggest(0.66), Some(5 * MINUTE));
    }

    #[test]
    fn a_person_who_returns_every_twenty_minutes_wants_thirty() {
        let g = gaps(&[
            20, 22, 18, 25, 21, 19, 400, 23, 20, 24, 20, 22, 18, 25, 21, 19, 600, 23, 20, 24, 28,
            12,
        ]);
        assert_eq!(g.suggest(0.66), Some(30 * MINUTE));
    }

    #[test]
    fn only_overnight_gaps_want_the_shortest() {
        assert_eq!(
            gaps(&[900; 25]).suggest(0.66),
            Some(5 * MINUTE),
            "no window helps, so hold the least"
        );
    }

    #[test]
    fn a_mixed_history_below_target_takes_what_helps() {
        let mut minutes = vec![900u64; 20];
        minutes.extend([12; 5]);
        assert_eq!(
            gaps(&minutes).suggest(0.66),
            Some(15 * MINUTE),
            "a fifth of returns are 12 minutes apart"
        );
    }

    #[test]
    fn old_history_is_forgotten() {
        let mut g = gaps(&[3; 200]);
        for _ in 0..200 {
            g.record(50 * MINUTE);
        }
        assert_eq!(g.len(), 200);
        assert_eq!(g.suggest(0.66), Some(60 * MINUTE));
    }
}
