//! Which road a connection to an awake container takes first.
//!
//! Every connection over the VM's NAT network is a state in the Mac's packet filter, which holds at most
//! 10,000 for the whole Mac and keeps each about 30 s after the connection closes (10 s after a reset); when
//! it is full the Mac drops new connections' first packets, ours and everybody's (measured: the 9,957th
//! connection in 3 s failed, and connections went through again 30 s later; with other flows on the Mac, failures
//! began after 2,000 to 7,400). The NAT road is the faster one for bulk (8.7 GB/s against vsock's 1.1), the dial
//! port's sessions for many short connections (10,900 a second against 10,100) and the first byte; so NAT is given
//! a budget, a burst then a rate, and the rest go by the dial port.

/// Connections the NAT road may take at once after a quiet time.
const NAT_BURST: f64 = 512.0;
/// And a second after that: with ~30 s per state, about 1,500 states at most (3,400 if a state were kept 90 s).
const NAT_RATE: f64 = 32.0;
/// After two NAT connections in a row got no answer (the filter is full, or the VM's network is cut off), how
/// long nothing goes by NAT.
const NAT_PAUSE: std::time::Duration = std::time::Duration::from_secs(10);

/// The NAT road's budget: a token bucket, and a pause after two connections in a row that were not answered.
#[derive(Debug)]
pub(super) struct Budget {
    tokens: f64,
    at: std::time::Instant,
    paused_until: Option<std::time::Instant>,
    unanswered: u32,
}

impl Budget {
    fn new(now: std::time::Instant) -> Self {
        Self {
            tokens: NAT_BURST,
            at: now,
            paused_until: None,
            unanswered: 0,
        }
    }

    /// Whether one more connection may go by NAT now (and if so it is counted).
    fn take(&mut self, now: std::time::Instant) -> bool {
        if self.paused_until.is_some_and(|until| now < until) {
            return false;
        }
        let gained = now.saturating_duration_since(self.at).as_secs_f64() * NAT_RATE;
        self.tokens = (self.tokens + gained).min(NAT_BURST);
        self.at = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// A NAT connection got no answer: the second in a row pauses the NAT road (one may be a lost packet).
    pub(super) fn unanswered(&mut self, now: std::time::Instant) {
        self.unanswered += 1;
        if self.unanswered >= 2 {
            self.unanswered = 0;
            self.paused_until = Some(now + NAT_PAUSE);
        }
    }

    /// A NAT connection was answered.
    pub(super) fn answered(&mut self) {
        self.unanswered = 0;
    }
}

static BUDGET: std::sync::Mutex<Option<Budget>> = std::sync::Mutex::new(None);

pub(super) fn budget(act: impl FnOnce(&mut Budget, std::time::Instant) -> bool) -> bool {
    let now = std::time::Instant::now();
    let mut held = BUDGET
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    act(held.get_or_insert_with(|| Budget::new(now)), now)
}

/// Whether a connection to an awake container tries the NAT road first. Many connections at once are what the
/// dial port is best at, and they would spend the NAT budget that a lone one (a download, say) needs: NAT only
/// for a connection the container has alone.
pub(super) fn nat_first(alone: bool) -> bool {
    alone && budget(Budget::take)
}

#[cfg(test)]
mod tests {
    use super::{Budget, NAT_BURST, NAT_PAUSE, NAT_RATE};
    use std::time::{Duration, Instant};

    #[test]
    fn the_nat_road_takes_a_burst_then_a_rate_and_nothing_after_two_unanswered_connections() {
        let start = Instant::now();
        let mut budget = Budget::new(start);
        let burst = (0..10_000).take_while(|_| budget.take(start)).count();
        assert_eq!(burst as f64, NAT_BURST);
        assert!(!budget.take(start));
        // A second later, the rate's worth; never more than the burst however long it was quiet.
        let later = start + Duration::from_secs(1);
        let refilled = (0..10_000).take_while(|_| budget.take(later)).count();
        assert_eq!(refilled as f64, NAT_RATE);
        let quiet = later + Duration::from_secs(3_600);
        assert_eq!(
            (0..10_000).take_while(|_| budget.take(quiet)).count() as f64,
            NAT_BURST
        );
        // A connection that was not answered may be a lost packet; two in a row pause the road, then the budget
        // is there again. An answer in between starts the count again.
        let mut budget = Budget::new(start);
        budget.unanswered(start);
        assert!(budget.take(start));
        budget.answered();
        budget.unanswered(start);
        assert!(budget.take(start));
        budget.unanswered(start);
        assert!(!budget.take(start + NAT_PAUSE - Duration::from_millis(1)));
        assert!(budget.take(start + NAT_PAUSE));
        // At 10,000 connections a second for a minute, the NAT road takes at most the burst and the rate.
        let mut budget = Budget::new(start);
        let nat = (0..600_000u64)
            .filter(|n| budget.take(start + Duration::from_micros(n * 100)))
            .count();
        assert!(nat as f64 <= NAT_BURST + NAT_RATE * 60.0 + 1.0, "{nat}");
    }
}
