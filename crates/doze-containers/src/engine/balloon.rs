//! The continuous balloon (Kiri's way, `Config::balloon_continuous`): while the VM is up, every
//! `balloon_tick_ms` the guest is let keep what its containers use plus [`HEADROOM_MB`] (never under [`FLOOR_MB`]);
//! the balloon grows towards that a step of [`STEP_MB`] at a time (so the guest gives memory back gradually and
//! nothing it is using is pulled from under it), and is let go at once, and kept let go for [`HOLD_OFF`], when the
//! guest is short of memory. The other way (the default) is `reclaim.rs`: inflate to a floor when idle, and let go.

use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, Op};
use doze_fs::fs::Fs;

use super::Engine;

/// Memory the guest keeps above what its containers use.
pub(crate) const HEADROOM_MB: u64 = 256;
/// The least the guest is left.
pub(crate) const FLOOR_MB: u64 = 256;
/// The most the balloon takes in one tick.
pub(crate) const STEP_MB: u64 = 256;
/// After a pressure event, how long the balloon stays let go.
pub(crate) const HOLD_OFF: Duration = Duration::from_secs(60);

/// What the guest is let keep next: a step towards the target when shrinking, the target at once when growing.
/// `None` is all of it.
#[must_use]
pub(crate) fn next_target(current_mb: u64, used_mb: u64, whole_mb: u64) -> Option<u64> {
    let target = (used_mb + HEADROOM_MB).max(FLOOR_MB).min(whole_mb);
    let next = if target < current_mb {
        current_mb - STEP_MB.min(current_mb - target)
    } else {
        target
    };
    (next < whole_mb).then_some(next)
}

impl<F: Fs> Engine<F> {
    /// Starts the ticks for this wake, if the setting is on and they are not running.
    pub(crate) fn start_balloon(self: &Arc<Self>, inner: &mut super::Inner<F>) {
        if !self.config.balloon_continuous || std::mem::replace(&mut inner.ballooning, true) {
            return;
        }
        let engine = Arc::clone(self);
        self.timers.after(
            Duration::from_millis(self.config.balloon_tick_ms),
            move || engine.balloon_tick(),
        );
    }

    fn balloon_tick(self: &Arc<Self>) {
        let (agent, current, held_off) = {
            let inner = self.lock();
            (
                inner.agent.clone(),
                inner.balloon_mb,
                inner
                    .balloon_hold_off
                    .is_some_and(|until| Instant::now() < until),
            )
        };
        let Some(agent) = agent else {
            let mut inner = self.lock();
            inner.ballooning = false;
            inner.balloon_mb = None;
            return;
        };
        let whole = u64::from(self.config.memory_mb);
        if !held_off {
            let used: u64 = match agent.call(Op::Stats) {
                Ok(Answer::Stats(all)) => all.iter().map(|s| s.memory_bytes >> 20).sum(),
                _ => whole,
            };
            let next = next_target(current.unwrap_or(whole), used, whole);
            if next != current {
                self.vmm
                    .balloon(next.map(|mb| u32::try_from(mb).unwrap_or(u32::MAX)));
                self.lock().balloon_mb = next;
            }
        }
        let engine = Arc::clone(self);
        self.timers.after(
            Duration::from_millis(self.config.balloon_tick_ms),
            move || engine.balloon_tick(),
        );
    }

    /// The guest is short of memory: all of it back, at once, and no shrinking for a while.
    pub(crate) fn balloon_pressure(&self) {
        let was = {
            let mut inner = self.lock();
            inner.balloon_hold_off = Some(Instant::now() + HOLD_OFF);
            inner.balloon_mb.take()
        };
        if was.is_some() {
            self.vmm.balloon(None);
        }
    }
}
