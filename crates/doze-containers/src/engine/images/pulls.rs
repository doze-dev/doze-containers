//! The pulls under way. Each image is pulled by a thread of its own, and whoever asked for it follows: a second
//! asker of the same image joins the pull there is, is told what it has done so far and then each step, and has
//! its outcome. An asker that leaves (Ctrl-C, a closed connection) is answered at once, and the pull ends when
//! the last one has left. What it had fetched whole stays in the store, where the next pull starts from.
//!
//! A pull that was ended holds nobody up from that moment: its turn, and its claims on layers, count no more.
//! Its threads may still wait for a registry that does not answer, for at most the time a silent connection is
//! given (`transport.rs`).

use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use doze_containers_proto::{ErrorCode, Fault};
use doze_dockerapi::body::RegistryAuth;
use doze_oci::Digest;

use super::once::{Once, Stopped};
use super::turns::Turns;
use super::{LayerStep, PullEvent};
use crate::cancel::Cancel;
use crate::engine::fault;
use crate::state::ImageRecord;

/// What pulls share.
#[derive(Default)]
pub(crate) struct Pulls {
    under_way: Mutex<Vec<Arc<Run>>>,
    pub(super) turns: Turns,
    /// The layers being fetched, by registry and digest.
    pub(super) downloads: Arc<Once>,
    /// The layers being converted, by blob and what is under it.
    pub(in crate::engine) conversions: Arc<Once>,
    /// Held while the map of converted layers is read, added to and written.
    pub(in crate::engine) diff_ids: Mutex<()>,
}

#[derive(Default)]
struct Progress {
    steps: Vec<PullEvent>,
    /// The layers that are coming in, each with its last count: a follower is told where they are, not every count
    /// on the way.
    coming: Vec<Coming>,
    /// How many counts there were.
    counts: u64,
    ended: Option<Result<ImageRecord, Fault>>,
}

struct Coming {
    digest: Digest,
    done: u64,
    size: u64,
    /// Which of the pull's counts this was.
    count: u64,
}

/// One pull under way.
pub(crate) struct Run {
    /// The image and the platform.
    what: String,
    /// Whose login it uses: an asker with another one has a pull of its own.
    login: RegistryAuth,
    pub(super) stopped: Stopped,
    /// How many follow it; changed with `Pulls::under_way` held.
    followers: Mutex<usize>,
    progress: Mutex<Progress>,
    changed: Condvar,
}

/// What an asker whose client left is answered.
fn left() -> Fault {
    fault(ErrorCode::Cancelled, "the pull was ended")
}

impl Pulls {
    fn under_way(&self) -> MutexGuard<'_, Vec<Arc<Run>>> {
        self.under_way
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The pull of `what` to follow: the one there is, or a new one, which the caller begins (`true`).
    pub(super) fn join(&self, what: &str, login: &RegistryAuth) -> (Arc<Run>, bool) {
        let mut all = self.under_way();
        if let Some(run) = all.iter().find(|r| r.what == what && r.login == *login) {
            *run.followers() += 1;
            return (Arc::clone(run), false);
        }
        let run = Arc::new(Run {
            what: what.to_owned(),
            login: login.clone(),
            stopped: Stopped::default(),
            followers: Mutex::new(1),
            progress: Mutex::default(),
            changed: Condvar::new(),
        });
        all.push(Arc::clone(&run));
        (run, true)
    }

    /// A follower goes; with the last one the pull is told to stop.
    fn leave(&self, run: &Arc<Run>) {
        let mut all = self.under_way();
        let mut followers = run.followers();
        *followers = followers.saturating_sub(1);
        if *followers > 0 || !all.iter().any(|r| Arc::ptr_eq(r, run)) {
            return;
        }
        all.retain(|r| !Arc::ptr_eq(r, run));
        drop(followers);
        drop(all);
        run.stopped.store(true, Ordering::Relaxed);
        self.turns.look_again();
        self.downloads.look_again();
        self.conversions.look_again();
    }

    /// The pull ended: an asker from now on begins another.
    pub(super) fn end(&self, run: &Arc<Run>, ended: Result<ImageRecord, Fault>) {
        self.under_way().retain(|r| !Arc::ptr_eq(r, run));
        run.progress().ended.get_or_insert(ended);
        run.changed.notify_all();
    }

    /// Follows a pull to its end, or until `quit`: each step is handed to `step` on the caller's thread.
    pub(super) fn follow(
        &self,
        run: &Arc<Run>,
        quit: &Cancel,
        step: &mut dyn FnMut(PullEvent),
    ) -> Result<ImageRecord, Fault> {
        let woken = Arc::clone(run);
        quit.then(move || {
            drop(woken.progress());
            woken.changed.notify_all();
        });
        let (mut told, mut counted) = (0, 0);
        let outcome = loop {
            let progress = run
                .changed
                .wait_while(run.progress(), |p| {
                    p.steps.len() == told
                        && p.counts == counted
                        && p.ended.is_none()
                        && !quit.is_set()
                })
                .unwrap_or_else(PoisonError::into_inner);
            let mut new: Vec<PullEvent> = progress.steps.get(told..).unwrap_or_default().to_vec();
            told += new.len();
            new.extend(progress.counts_after(counted));
            counted = progress.counts;
            let ended = progress.ended.clone();
            drop(progress);
            if quit.is_set() {
                break Err(left());
            }
            for event in new {
                step(event);
            }
            // With the end every step is there: none comes after it.
            if let Some(ended) = ended {
                break ended;
            }
        };
        self.leave(run);
        outcome
    }
}

impl Progress {
    /// Where the layers are whose count is later than the pull's count `told`.
    fn counts_after(&self, told: u64) -> impl Iterator<Item = PullEvent> {
        let later = self.coming.iter().filter(move |c| c.count > told);
        later.map(|c| PullEvent::Layer {
            digest: c.digest.clone(),
            state: LayerStep::Fetching,
            done: c.done,
            size: c.size,
        })
    }
}

impl Run {
    fn followers(&self) -> MutexGuard<'_, usize> {
        self.followers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn progress(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A step, for everyone who follows. Returned as it was said to them.
    pub(super) fn step(&self, mut step: PullEvent) -> PullEvent {
        let mut progress = self.progress();
        if let PullEvent::Layer {
            digest,
            state,
            done,
            ..
        } = &mut step
        {
            let at = progress.coming.iter().position(|c| c.digest == *digest);
            match (state, at.and_then(|at| progress.coming.get(at))) {
                // Its bytes are counted on another thread, and may be ahead of this.
                (LayerStep::Fetching, Some(coming)) => *done = coming.done,
                (_, Some(_)) => progress.coming.retain(|c| c.digest != *digest),
                (_, None) => {}
            }
        }
        progress.steps.push(step.clone());
        drop(progress);
        self.changed.notify_all();
        step
    }

    /// So much of a layer is here.
    pub(super) fn moved(&self, digest: &Digest, done: u64, size: u64) {
        let mut progress = self.progress();
        progress.counts += 1;
        let now = Coming {
            digest: digest.clone(),
            done,
            size,
            count: progress.counts,
        };
        match progress.coming.iter_mut().find(|c| c.digest == *digest) {
            Some(coming) => *coming = now,
            None => progress.coming.push(now),
        }
        drop(progress);
        self.changed.notify_all();
    }

    pub(super) fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    /// The answer of a pull that was told to stop.
    pub(super) fn ended() -> Fault {
        left()
    }
}
