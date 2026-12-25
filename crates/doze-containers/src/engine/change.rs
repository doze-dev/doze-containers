//! One way to change a container's record: read, change and store under one hold of the engine's lock.
//!
//! A record that is cloned under one hold and written back whole under a later one undoes whatever was written
//! in between. The writer in between is the exit handler, which takes no container's lock: a container that
//! ended by itself while it was being put to sleep was stored again as running and asleep, with no listeners,
//! so nothing could wake it and no restart was tried.

use doze_containers_proto::Fault;
use doze_fs::fs::Fs;

use super::{Engine, Inner, Runtime, host};
use crate::state::ContainerRecord;

impl<F: Fs> Engine<F> {
    /// Changes the record of `id` as it is now. `change` is given the record and what the engine holds of its
    /// run, under the engine's lock, and says whether the record is to be stored (`durable`: flushed): it looks
    /// at the record it is given, not at one read earlier, and says no when the container is no longer in the
    /// state the caller acted on. The stored record is answered; `None` when nothing was stored, or there is no
    /// such container.
    ///
    /// # Errors
    /// `host` when the disk refuses the record.
    pub(crate) fn change(
        &self,
        id: &str,
        durable: bool,
        change: impl FnOnce(&mut ContainerRecord, Option<&mut Runtime>) -> bool,
    ) -> Result<Option<ContainerRecord>, Fault> {
        self.change_seeing(id, durable, |inner, record| {
            change(record, inner.runtime.get_mut(id))
        })
    }

    /// [`Engine::change`] for a change that is decided by more of the engine's state than the container's own
    /// run (what else uses it): `change` is given all of it, under the same hold of the lock.
    ///
    /// # Errors
    /// As [`Engine::change`].
    pub(crate) fn change_seeing(
        &self,
        id: &str,
        durable: bool,
        change: impl FnOnce(&mut Inner<F>, &mut ContainerRecord) -> bool,
    ) -> Result<Option<ContainerRecord>, Fault> {
        let mut inner = self.lock();
        let Some(mut record) = inner.store.containers.get(id).cloned() else {
            return Ok(None);
        };
        if !change(&mut inner, &mut record) {
            return Ok(None);
        }
        inner
            .store
            .put_container(record.clone(), durable)
            .map_err(host)?;
        Ok(Some(record))
    }
}
