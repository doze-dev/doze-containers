//! The wake budget: what a wait feels like, and the limits a build must stay inside.

use crate::Millis;

/// How a wait for the first request after a gap is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// 100 ms or less: nothing to do.
    Instant,
    /// Up to a second: acceptable if rare and predictable.
    Noticeable,
    /// Over a second: show the waking page and offer to keep the service warm.
    NeedsFeedback,
}

/// The tier of a wait of `wait` milliseconds.
#[must_use]
pub fn tier(wait: Millis) -> Tier {
    match wait {
        0..=100 => Tier::Instant,
        101..=1000 => Tier::Noticeable,
        _ => Tier::NeedsFeedback,
    }
}

/// What a platform's build measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Measured {
    /// A cold wake from a stopped VM, in milliseconds.
    pub cold_wake_ms: u64,
    /// The warm VM's physical footprint, in bytes.
    pub warm_footprint_bytes: u64,
    /// The engine daemon's resident memory while working, in bytes.
    pub daemon_resident_bytes: u64,
    /// Processes of ours alive while idle.
    pub idle_processes: u32,
}

/// The longest a cold wake may take, in milliseconds.
pub const COLD_WAKE_MS: u64 = 400;
/// The warm VM may hold this much.
pub const WARM_FOOTPRINT_BYTES: u64 = 300 << 20;
/// The daemon may hold this much while working.
pub const DAEMON_RESIDENT_BYTES: u64 = 20 << 20;

/// The gates a build fails, each as a sentence; empty if it passes.
#[must_use]
pub fn failed_gates(m: &Measured) -> Vec<String> {
    let mut out = Vec::new();
    if m.cold_wake_ms > COLD_WAKE_MS {
        out.push(format!(
            "a cold wake took {} ms; the limit is {COLD_WAKE_MS}",
            m.cold_wake_ms
        ));
    }
    if m.warm_footprint_bytes > WARM_FOOTPRINT_BYTES {
        out.push(format!(
            "the warm VM holds {} MB; the limit is {}",
            m.warm_footprint_bytes >> 20,
            WARM_FOOTPRINT_BYTES >> 20
        ));
    }
    if m.daemon_resident_bytes > DAEMON_RESIDENT_BYTES {
        out.push(format!(
            "the daemon holds {} MB; the limit is {}",
            m.daemon_resident_bytes >> 20,
            DAEMON_RESIDENT_BYTES >> 20
        ));
    }
    if m.idle_processes > 0 {
        out.push(format!(
            "{} of our processes are alive while idle; the limit is none",
            m.idle_processes
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiers() {
        assert_eq!(tier(0), Tier::Instant);
        assert_eq!(tier(100), Tier::Instant);
        assert_eq!(tier(101), Tier::Noticeable);
        assert_eq!(tier(1000), Tier::Noticeable);
        assert_eq!(tier(1001), Tier::NeedsFeedback);
    }

    #[test]
    fn gates() {
        let good = Measured {
            cold_wake_ms: 330,
            warm_footprint_bytes: 280 << 20,
            daemon_resident_bytes: 15 << 20,
            idle_processes: 0,
        };
        assert!(failed_gates(&good).is_empty());
        let bad = Measured {
            cold_wake_ms: 770,
            warm_footprint_bytes: 2400 << 20,
            daemon_resident_bytes: 21 << 20,
            idle_processes: 1,
        };
        assert_eq!(failed_gates(&bad).len(), 4);
    }
}
