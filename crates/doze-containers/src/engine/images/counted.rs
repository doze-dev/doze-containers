//! How far the download of each layer is: counted where its bytes go by, and told now and then while they come. One
//! large layer is most of an image, and a pull that said nothing of it until it was whole looked frozen for minutes.
//!
//! Told to whoever follows the pull ([`Run::moved`], which keeps the last count and not every one) and to whoever
//! listens to the engine's events now. It has no place in the event log: that is kept for who comes back later, and
//! a long download would push everything else out of it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_oci::{Descriptor, Digest};

use super::pulls::Run;
use super::{LayerStep, PullEvent};

/// How often at most one layer's count is told.
const EVERY: Duration = Duration::from_millis(500);

/// Tells a step to who listens to the engine's events now.
pub(super) type Tell = Arc<dyn Fn(PullEvent) + Send + Sync>;

/// One attempt at a layer: another begins at nothing again.
pub(super) struct Counted {
    run: Arc<Run>,
    tell: Tell,
    digest: Digest,
    size: u64,
    done: u64,
    told: Instant,
}

impl Counted {
    pub(super) fn new(run: &Arc<Run>, tell: &Tell, layer: &Descriptor) -> Self {
        Self {
            run: Arc::clone(run),
            tell: Arc::clone(tell),
            digest: layer.digest.clone(),
            size: layer.size,
            done: 0,
            told: Instant::now(),
        }
    }

    /// So many bytes more.
    pub(super) fn add(&mut self, bytes: usize) {
        self.done += bytes as u64;
        if self.told.elapsed() >= EVERY {
            self.told = Instant::now();
            self.say();
        }
    }

    /// The layer is whole. Said whatever the time: it is reported fetched only once every layer below it is.
    pub(super) fn whole(self) {
        self.say();
    }

    fn say(&self) {
        // Never more than the layer: a registry may send too much, which fails the attempt at its end.
        let done = self.done.min(self.size);
        self.run.moved(&self.digest, done, self.size);
        (self.tell)(PullEvent::Layer {
            digest: self.digest.clone(),
            state: LayerStep::Fetching,
            done,
            size: self.size,
        });
    }
}
