//! Giving the host back the memory the guest has freed (`spikes/e0-containers/engine/memory/REPORT.md`).
//!
//! The guest frees pages and the host keeps them: nothing tells Virtualization.framework that a page is free
//! again (its balloon does not offer free page reporting). The balloon does: inflated, it takes free pages from
//! the guest and the host lets them go; let go a few seconds later, the guest has them back without the host
//! having to give it the old ones. One such cycle is a reclaim. Two moments call for one:
//!
//! - **Idle**: the VM has had nothing running for `reclaim_idle_ms` and something ran since the last reclaim.
//!   The balloon goes to the floor: everything free comes back.
//! - **Under load**: containers run, and the VM holds much more than they use. Checked every
//!   [`LOAD_CHECK`]; the balloon goes to what they use plus [`HEADROOM_MB`], so that nothing running is pressed.
//!
//! Never while a start is in flight (a start lets an inflated balloon go first), never more often than
//! [`MIN_GAP`], and let go at once when the agent reports memory pressure. `DEFLATE_ON_OOM` is on in the device,
//! so the guest's kernel takes pages back from the balloon itself before it would kill anything.

use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::control::ReclaimView;
use doze_containers_proto::guest::{Answer, Op};
use doze_fs::fs::Fs;

use super::Engine;
use crate::util::now_ms;

/// The balloon's target when nothing runs: what the kernel and the agent need, and a little more.
pub(crate) const FLOOR_MB: u32 = 128;
/// The longest the balloon is held. It is let go sooner, once the footprint has stopped falling for [`SETTLED`]:
/// how fast the guest fills the balloon depends on the guest's size and on how busy the Mac is (measured: under a
/// load average of 35, a hold of 1 or 3 s returned a fifth of what 6 s did; `memory/REPORT.md`, "Tuning").
pub(crate) const HOLD: Duration = Duration::from_secs(12);
/// The footprint has not fallen for this long: the balloon has what it will get.
const SETTLED: Duration = Duration::from_millis(1500);
/// What a reclaim under load leaves free above what the containers use.
pub(crate) const HEADROOM_MB: u64 = 256;
/// How often a reclaim under load is considered.
pub(crate) const LOAD_CHECK: Duration = Duration::from_secs(30);
/// The least time between two reclaims.
pub(crate) const MIN_GAP: Duration = Duration::from_secs(60);
/// What the guest's kernel and the agent use, beside what containers use (guest `MemTotal - MemFree` of a fresh VM is
/// about 50 MB; this leaves room above it).
const KERNEL_MB: u64 = 128;
/// A reclaim under load is worth it when the VM holds this much more than a fresh VM and its containers.
const SLACK_MB: u64 = 128;

impl<F: Fs> Engine<F> {
    /// One reclaim: inflate to `target_mb`, hold, let go, and note what it gave back. Returns at once if a reclaim
    /// is under way, a start is in flight, or the last one was less than [`MIN_GAP`] ago.
    #[allow(clippy::print_stderr)] // WHY: what a reclaim gave back goes to the daemon's log
    pub(crate) fn reclaim(self: &Arc<Self>, target_mb: u32, under_load: bool) {
        // A gap between starts is waited for, for at most ten seconds: the balloon is never inflated while a start
        // is in flight. Once it is inflated, a reclaim under load leaves [`HEADROOM_MB`] free and is not let go for
        // a start (under steady churn a gap is all there is); an idle one is let go at once by any start.
        let waited = Instant::now();
        loop {
            {
                let mut inner = self.lock();
                let recent = inner
                    .last_reclaim_at
                    .is_some_and(|at| at.elapsed() < MIN_GAP);
                if inner.reclaiming || inner.agent.is_none() || (recent && under_load) {
                    return;
                }
                if inner.starting == 0 {
                    inner.reclaiming = true;
                    inner.reclaim_under_load = under_load;
                    inner.last_reclaim_at = Some(Instant::now());
                    break;
                }
            }
            if waited.elapsed() > Duration::from_secs(10) {
                eprintln!(
                    "reclaim under load skipped: no moment without a start in flight in 10 s"
                );
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let before = self.vmm.status().map_or(0, |s| s.footprint_bytes);
        let began = Instant::now();
        self.vmm.balloon(Some(target_mb));
        self.hold_until_settled(began);
        if std::mem::take(&mut self.lock().reclaiming) {
            self.vmm.balloon(None);
        }
        // The host lets the pages go a little after the balloon has them: the footprint is read once it settles.
        std::thread::sleep(Duration::from_millis(500));
        let after = self.vmm.status().map_or(0, |s| s.footprint_bytes);
        let took_ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(0);
        let view = ReclaimView {
            at_ms: now_ms(),
            before_bytes: before,
            after_bytes: after,
            took_ms,
            under_load,
        };
        eprintln!(
            "reclaim{}: {} MB -> {} MB in {took_ms} ms (balloon target {target_mb} MB)",
            if under_load { " under load" } else { "" },
            before >> 20,
            after >> 20
        );
        let mut inner = self.lock();
        inner.last_reclaim = Some(view);
        if !under_load {
            inner.calibration.warm_bytes = Some(after);
            self.save_calibration(&inner);
        }
    }

    /// Waits while the footprint falls, for at most [`HOLD`]; a start or a pressure event ends it at once.
    fn hold_until_settled(&self, began: Instant) {
        let footprint = || self.vmm.status().map_or(0, |s| s.footprint_bytes >> 20);
        let (mut lowest, mut since) = (footprint(), Instant::now());
        while began.elapsed() < HOLD && self.lock().reclaiming {
            std::thread::sleep(Duration::from_millis(250));
            let now = footprint();
            if now + 1 < lowest {
                (lowest, since) = (now, Instant::now());
            } else if since.elapsed() >= SETTLED {
                return;
            }
        }
    }

    /// Considers a reclaim under load, and sets the next look.
    pub(crate) fn load_check(self: &Arc<Self>) {
        let engine = Arc::clone(self);
        self.timers.after(LOAD_CHECK, move || {
            let (agent, running) = {
                let inner = engine.lock();
                (inner.agent.clone(), inner.vm.holds() > 0)
            };
            let Some(agent) = agent else {
                return;
            };
            if running {
                let used: u64 = match agent.call(Op::Stats) {
                    Ok(Answer::Stats(all)) => all.iter().map(|s| s.memory_bytes >> 20).sum(),
                    _ => 0,
                };
                let held = engine.vmm.status().map_or(0, |s| s.footprint_bytes >> 20);
                // A fresh VM holds about 50 MB of the Mac's memory per GB of guest (99, 198, 288 MB at 2, 4, 8 GB):
                // what a reclaim cannot go below.
                let fresh = u64::from(engine.config.memory_mb) / 20;
                eprintln!("load check: footprint {held} MB, containers use {used} MB, a fresh VM {fresh} MB");
                if held > used + fresh + SLACK_MB {
                    let target = u32::try_from(used + KERNEL_MB + HEADROOM_MB)
                        .unwrap_or(u32::MAX)
                        .max(FLOOR_MB);
                    engine.reclaim(target, true);
                }
            }
            engine.load_check();
        });
    }

    /// Lets an inflated balloon go at once: the guest is short of memory.
    pub(crate) fn end_reclaim(&self) {
        if std::mem::take(&mut self.lock().reclaiming) {
            self.vmm.balloon(None);
        }
    }

    /// A start is coming: an idle reclaim's balloon is let go; one under load keeps its headroom and stays.
    pub(crate) fn before_start(&self) {
        let idle = {
            let inner = self.lock();
            inner.reclaiming && !inner.reclaim_under_load
        };
        if idle {
            self.end_reclaim();
        }
    }

    /// While the VM is up: one cheap request to the agent every `every_ms` (its `stats`), as Kiri's balloon thread
    /// does every second. Measured against the start penalty after 10 to 20 s of idle (memory/REPORT.md). Ends by
    /// itself when the VM sleeps; the next wake starts it again.
    pub(crate) fn heartbeat(self: &Arc<Self>, every_ms: u64, inner: &mut super::Inner<F>) {
        if std::mem::replace(&mut inner.heartbeating, true) {
            return;
        }
        let engine = Arc::clone(self);
        self.timers.after(Duration::from_millis(every_ms), move || {
            engine.beat(every_ms)
        });
    }

    fn beat(self: &Arc<Self>, every_ms: u64) {
        let agent = self.lock().agent.clone();
        let Some(agent) = agent else {
            self.lock().heartbeating = false;
            return;
        };
        let _ = agent.call(Op::Stats);
        let engine = Arc::clone(self);
        self.timers.after(Duration::from_millis(every_ms), move || {
            engine.beat(every_ms)
        });
    }
}
