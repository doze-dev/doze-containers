//! Giving the host back the memory the guest has freed (`spikes/e0-containers/engine/memory/REPORT.md`).
//!
//! The guest frees pages and the host keeps them: nothing tells Virtualization.framework that a page is free
//! again (its balloon does not offer free page reporting). The balloon does, but only in part: inflated, it takes
//! free pages from the guest, and the framework frees those of them that macOS has **compressed or swapped out**;
//! one still in RAM stays the VM's (measured 1 Dec: 800 MB ballooned and resident, footprint unchanged even with the
//! Mac at "warn" pressure; the same 800 MB once compressed, 896 -> 97 MB in a second). So a cycle is worth it only
//! for the VM's footprint beyond its resident size, which the helper reports ([`VmStatus::returnable_mb`]), and a
//! Mac with free memory gets nothing back from a warm VM: only its sleep returns that ([`Engine::sleep_if_heavy`],
//! off unless `Config::sleep_heavy_ms` is set). One cycle is a reclaim. Three moments call for one:
//!
//! - **Idle**: the VM has had nothing running for `reclaim_idle_ms` and something ran since the last reclaim.
//!   The balloon goes to the floor: everything free comes back.
//! - **Idle, later**: every `reclaim_check_ms` a VM with nothing running is looked at; once macOS has compressed
//!   at least [`RETURNABLE_MB`] of it (it does so when it needs memory), the balloon goes to the floor again.
//! - **Under load**: containers run, and the VM holds much more than they use. Checked every
//!   `reclaim_check_ms`; the balloon goes to what they use plus [`HEADROOM_MB`], so that nothing running is pressed.
//!
//! The same look tells the warm window the Mac's memory pressure (the helper's `pressure`): at "warn" an idle VM
//! stays up a quarter of its window, at "critical" it sleeps at once (`doze_containers_policy::Pressure`).
//!
//! Never while a start is in flight (a start lets an inflated balloon go first), never more often than
//! [`MIN_GAP`], and let go at once when the agent reports memory pressure. `DEFLATE_ON_OOM` is on in the device,
//! so the guest's kernel takes pages back from the balloon itself before it would kill anything.

use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_policy::{Pressure, VmAction, WarmWindow};
use doze_containers_proto::control::ReclaimView;
use doze_containers_proto::guest::{Answer, Op};
use doze_fs::fs::Fs;

use super::Engine;
use crate::config::Config;
use crate::util::now_ms;
use crate::vmm::VmStatus;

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
/// A cycle is worth its cost (about a second of the VM's CPU, and the guest's page cache) when it can give back
/// at least this much: MiB of the VM that macOS has compressed or swapped out.
pub(crate) const RETURNABLE_MB: u64 = 32;
/// A VM that holds this much more than a fresh one when it goes idle is heavy: `Config::sleep_heavy_ms` puts it
/// to sleep (a VM that ran only small containers stays warm: about 100 to 190 MB at 2 GB, against 300 MB after a
/// postgres with 300,000 rows and 2 GB after the head-to-head's soak).
pub(crate) const HEAVY_MB: u64 = 128;
/// The least time between two reclaims.
pub(crate) const MIN_GAP: Duration = Duration::from_secs(60);
/// What the guest's kernel and the agent use, beside what containers use (guest `MemTotal - MemFree` of a fresh VM is
/// about 50 MB; this leaves room above it).
const KERNEL_MB: u64 = 128;
/// A reclaim under load is worth it when the VM holds this much more than a fresh VM and its containers.
const SLACK_MB: u64 = 128;

/// What a fresh VM holds of the Mac's memory, in MiB: about 50 MB per GB of guest (99, 198, 288 MB at 2, 4, 8 GB).
/// A reclaim cannot go below it.
pub(crate) fn fresh_mb(config: &Config) -> u64 {
    u64::from(config.memory_mb) / 20
}

/// Whether an idle reclaim would give anything back: the VM holds more than a fresh one, and (when the helper says)
/// at least [`RETURNABLE_MB`] of it is compressed or swapped out, the part the balloon can free.
pub(crate) fn worth_reclaiming(status: Option<VmStatus>, config: &Config) -> bool {
    let Some(status) = status else {
        return false;
    };
    let held = status.footprint_bytes >> 20;
    held > fresh_mb(config) + 48 && status.returnable_mb().is_none_or(|mb| mb >= RETURNABLE_MB)
}

/// The helper's pressure level (macOS's `kern.memorystatus_vm_pressure_level`: 1 normal, 2 warn, 4 critical).
fn pressure_of(level: u8) -> Option<Pressure> {
    match level {
        1 => Some(Pressure::Normal),
        2 => Some(Pressure::Warn),
        4 => Some(Pressure::Critical),
        _ => None,
    }
}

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

    /// Considers a reclaim (under load, or of an idle VM that macOS has begun to compress), tells the warm window
    /// the Mac's memory pressure, and sets the next look.
    pub(crate) fn load_check(self: &Arc<Self>) {
        let engine = Arc::clone(self);
        let every = Duration::from_millis(self.config.reclaim_check_ms);
        self.timers.after(every, move || {
            let (agent, running) = {
                let inner = engine.lock();
                (inner.agent.clone(), inner.vm.holds() > 0)
            };
            let Some(agent) = agent else {
                return;
            };
            let status = engine.vmm.status();
            if let Some(pressure) = status.and_then(|s| pressure_of(s.pressure)) {
                engine.host_pressure(pressure);
            }
            if !running {
                let recent = engine
                    .lock()
                    .last_reclaim_at
                    .is_some_and(|at| at.elapsed() < MIN_GAP);
                let returnable = status.and_then(|s| s.returnable_mb());
                // Only on the helper's word that something is compressed: without it a cycle every look would
                // cost the VM's CPU for nothing on a Mac with free memory.
                if !recent
                    && returnable.is_some()
                    && worth_reclaiming(status, &engine.config)
                {
                    eprintln!(
                        "idle check: {} MB of the VM compressed by macOS; a reclaim gives it back",
                        returnable.unwrap_or(0)
                    );
                    engine.reclaim(FLOOR_MB, false);
                }
            } else {
                let used: u64 = match agent.call(Op::Stats) {
                    Ok(Answer::Stats(all)) => all.iter().map(|s| s.memory_bytes >> 20).sum(),
                    _ => 0,
                };
                let held = status.map_or(0, |s| s.footprint_bytes >> 20);
                let fresh = fresh_mb(&engine.config);
                let returnable = status.and_then(|s| s.returnable_mb());
                eprintln!(
                    "load check: footprint {held} MB, containers use {used} MB, a fresh VM {fresh} MB, compressed by macOS {}",
                    returnable.map_or_else(|| "unknown".to_owned(), |mb| format!("{mb} MB"))
                );
                // What is resident is not given back however much the balloon takes: a cycle only for what macOS
                // has compressed.
                if held > used + fresh + SLACK_MB && returnable.is_none_or(|mb| mb >= SLACK_MB) {
                    let target = u32::try_from(used + KERNEL_MB + HEADROOM_MB)
                        .unwrap_or(u32::MAX)
                        .max(FLOOR_MB);
                    engine.reclaim(target, true);
                }
            }
            engine.load_check();
        });
    }

    /// The Mac's memory pressure, as the warm window takes it; a "critical" one stops an idle VM now.
    fn host_pressure(self: &Arc<Self>, pressure: Pressure) {
        let action = {
            let mut inner = self.lock();
            if inner.host_pressure == Some(pressure) {
                return;
            }
            inner.host_pressure = Some(pressure);
            eprintln!("the Mac's memory pressure is now {pressure:?}");
            inner.vm.set_pressure(pressure, now_ms())
        };
        if action == Some(VmAction::Stop) {
            let _ = self.stop_vm();
        } else {
            self.schedule_vm_tick();
        }
    }

    /// `Config::sleep_heavy_ms` after the VM went idle (`deadline` is its warm window's end then: a use since
    /// moves it): a VM that still holds [`HEAVY_MB`] more than a fresh one sleeps, which gives the Mac all of it
    /// back. The next start is a cold one.
    #[allow(clippy::print_stderr)] // WHY: why the VM went to sleep early goes to the daemon's log
    pub(crate) fn sleep_if_heavy(self: &Arc<Self>, deadline: u64) {
        let idle = {
            let inner = self.lock();
            inner.agent.is_some()
                && inner.starting == 0
                && !inner.reclaiming
                && inner.vm.holds() == 0
                && inner.vm.deadline() == Some(deadline)
        };
        if !idle {
            return;
        }
        let held = self.vmm.status().map_or(0, |s| s.footprint_bytes >> 20);
        let fresh = fresh_mb(&self.config);
        if held <= fresh + HEAVY_MB {
            return;
        }
        eprintln!(
            "the VM sleeps early: idle and holding {held} MB of the Mac's memory (a fresh VM {fresh} MB)"
        );
        let action = {
            let mut inner = self.lock();
            let action = inner.vm.set_warm(WarmWindow::Off, now_ms());
            let _ = inner
                .vm
                .set_warm(WarmWindow::For(self.config.warm_ms), now_ms());
            action
        };
        if action == Some(VmAction::Stop) {
            let _ = self.stop_vm();
        }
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
