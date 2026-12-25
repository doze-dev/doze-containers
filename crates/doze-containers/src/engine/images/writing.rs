//! The fence between whoever writes an image's blobs and layers and the collector of those no image names.
//!
//! A blob is written before any image names it, and so is a converted layer; an image removed meanwhile (`docker
//! rmi`, a prune) collects whatever no image names. A writer (a pull, a load, a commit, a build step) holds
//! [`Writing`] from before its first blob until its image is recorded. While there is one, a removal takes the image
//! away and leaves the files: what is owed is collected when the last writer ends. Neither waits for the other: a
//! `docker rmi` does not wait for a pull, however long its registry takes to answer.

use doze_containers_proto::Fault;
use doze_fs::fs::Fs;

use crate::engine::{Engine, Inner};

/// The hold of a writer of blobs ([`Engine::writing`]).
pub(crate) struct Writing<'a, F: Fs>(&'a Engine<F>);

impl<F: Fs> Engine<F> {
    /// Nothing is collected until this is dropped. Taken and dropped without the engine's lock held.
    pub(crate) fn writing(&self) -> Writing<'_, F> {
        self.lock().writers += 1;
        Writing(self)
    }

    /// Images left the store: what only they used goes, now or with the last writer's end.
    pub(in crate::engine) fn collect_or_owe(&self, inner: &mut Inner<F>) -> Result<(), Fault> {
        if inner.writers > 0 {
            inner.collection_owed = true;
            return Ok(());
        }
        self.collect(inner)
    }
}

impl<F: Fs> Drop for Writing<'_, F> {
    #[allow(clippy::print_stderr)] // WHY: a collection that failed is said in the daemon's log; the next one makes it
    fn drop(&mut self) {
        let mut inner = self.0.lock();
        inner.writers = inner.writers.saturating_sub(1);
        if inner.writers == 0
            && std::mem::take(&mut inner.collection_owed)
            && let Err(why) = self.0.collect(&mut inner)
        {
            eprintln!(
                "images: what nothing names was not collected: {}",
                why.message
            );
        }
    }
}
