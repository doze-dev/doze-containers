//! Whether anything uses a volume, and the volumes that are being removed.
//!
//! A volume is removed in steps: nobody uses it, the guest deletes it (the VM may have to boot for that), its record
//! goes. The engine's lock is not held in between, and a container made meanwhile would start on an empty volume. So
//! whoever removes one asks [`users`] and marks it ([`Engine::mark_removing`]) in one hold of the lock, and a create
//! that names a marked volume waits until the removal has ended ([`Engine::none_removing`]): it then gets a new
//! volume of that name, as if it had come later. A start needs no wait: its container is on record, and a volume a
//! container on record mounts is never marked.

use std::sync::{MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, Mount};

use super::{Engine, Inner, fault};

/// How long a create waits for a removal. It takes a boot of the VM at the most and one request.
const PATIENCE: Duration = Duration::from_secs(60);

/// The volumes a request names.
pub(crate) fn named(request: &ContainerRequest) -> impl Iterator<Item = &String> {
    request.mounts.iter().filter_map(|m| match m {
        Mount::Volume { name: Some(n), .. } => Some(n),
        _ => None,
    })
}

/// The containers that mount `volume`, running or not, whoever it was made for: the one answer to whether a volume is
/// used. A container's own anonymous volumes are in its request by name, and so is another's it took over
/// (`--volumes-from`).
pub(crate) fn users<F: Fs>(inner: &Inner<F>, volume: &str) -> Vec<String> {
    inner
        .store
        .containers
        .values()
        .filter(|c| named(&c.request).any(|n| n == volume))
        .map(|c| c.id.clone())
        .collect()
}

/// Volumes marked as being removed, until this is dropped (never under the engine's lock).
pub(crate) struct Removing<'a, F: Fs> {
    engine: &'a Engine<F>,
    pub names: Vec<String>,
}

impl<F: Fs> Drop for Removing<'_, F> {
    fn drop(&mut self) {
        if self.names.is_empty() {
            return;
        }
        let mut inner = self.engine.lock();
        inner.removing.retain(|name| !self.names.contains(name));
        drop(inner);
        self.engine.changed.notify_all();
    }
}

impl<F: Fs> Engine<F> {
    /// Marks those of `names` that no container but `but` mounts and that nobody else is removing. The mark goes with
    /// what is returned.
    pub(crate) fn mark_removing(
        &self,
        inner: &mut Inner<F>,
        names: &[String],
        but: Option<&str>,
    ) -> Removing<'_, F> {
        let mut free = names.to_vec();
        free.retain(|name| {
            users(inner, name).iter().all(|id| Some(id.as_str()) == but)
                && inner.removing.insert(name.clone())
        });
        Removing {
            engine: self,
            names: free,
        }
    }

    /// The engine's lock, once none of the volumes `names` gives is being removed.
    ///
    /// # Errors
    /// `conflict` when a removal has not ended in [`PATIENCE`].
    pub(crate) fn none_removing(
        &self,
        names: &[String],
    ) -> Result<MutexGuard<'_, Inner<F>>, Fault> {
        let until = Instant::now() + PATIENCE;
        let mut inner = self.lock();
        while let Some(name) = names.iter().find(|n| inner.removing.contains(*n)) {
            let Some(left) = until.checked_duration_since(Instant::now()) else {
                return Err(fault(
                    ErrorCode::Conflict,
                    format!("the volume {name} is being removed and that has not ended: try again"),
                ));
            };
            inner = self
                .changed
                .wait_timeout(inner, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        Ok(inner)
    }
}
