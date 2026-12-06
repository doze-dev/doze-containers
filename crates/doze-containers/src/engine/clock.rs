//! The clock the engine reads for what it reports as a wake's length and its stages.

use std::sync::OnceLock;
use std::time::Instant;

type Reads = Box<dyn Fn() -> Instant + Send + Sync>;

/// The monotonic clock, or one put in its place before the engine is used: a test's, so that a wake takes
/// exactly what the test says it took. Only a wake's own timing reads it; timers and deadlines do not.
#[derive(Default)]
pub struct Clock(OnceLock<Reads>);

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.get().is_some() {
            "Clock(injected)"
        } else {
            "Clock(monotonic)"
        })
    }
}

impl Clock {
    /// Now.
    #[must_use]
    pub fn now(&self) -> Instant {
        self.0.get().map_or_else(Instant::now, |read| read())
    }

    /// Puts `read` in the monotonic clock's place, once: a second injection changes nothing.
    pub fn inject(&self, read: impl Fn() -> Instant + Send + Sync + 'static) {
        let _ = self.0.set(Box::new(read));
    }
}

/// Whole milliseconds from `from` to `to`; none when `to` is the earlier.
#[must_use]
pub fn millis(from: Instant, to: Instant) -> u64 {
    u64::try_from(to.saturating_duration_since(from).as_millis()).unwrap_or(u64::MAX)
}
