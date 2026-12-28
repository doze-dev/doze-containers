//! Names turned on while containers run (`dzc doctor`, `doze dns-setup`): a container started before has its name at
//! 127.0.0.1, where only its published ports answer. When the containers are next listed, each such name is claimed
//! again, now at an address of its own, and its ports are listened for there. Nothing is restarted, and a container
//! asleep stays asleep.
//!
//! The other way round nothing is done: with the names taken away the addresses claimed reach nothing, no surface
//! says them (doze-names' `Here`), and they work again when the names are back.

use std::path::Path;
use std::sync::Arc;

use doze_fs::fs::Fs;

use super::Names;
use crate::engine::Engine;

impl Names {
    /// The containers whose name is at 127.0.0.1 though names have addresses of their own here now. A file is read
    /// only when there is a name to renew.
    fn behind(&self) -> Vec<String> {
        let Some(registry) = &self.registry else {
            return Vec::new();
        };
        let ids: Vec<String> = self
            .held
            .iter()
            .filter(|(_, h)| !h.lease.translated())
            .map(|(id, _)| id.clone())
            .collect();
        let home = registry.path().parent().unwrap_or(Path::new("."));
        if ids.is_empty()
            || !registry.net().virtual_
            || !doze_names::zone_usable(home, registry.net())
        {
            return Vec::new();
        }
        ids
    }

    /// Whether `id`'s name is still to be renewed (another list may have done it).
    fn is_behind(&self, id: &str) -> bool {
        self.held.get(id).is_some_and(|h| !h.lease.translated())
    }
}

impl<F: Fs> Engine<F> {
    /// Claims again each name that was claimed before names worked here, and listens at it.
    pub(crate) fn renew_names(self: &Arc<Self>) {
        let behind = self.names_lock().behind();
        for id in behind {
            self.renew_name(&id);
        }
    }

    fn renew_name(self: &Arc<Self>, id: &str) {
        let (name, labels, published, heard) = {
            let inner = self.lock();
            // With no listeners it is not running to anyone, and its next start claims the name.
            let (Some(record), Some(runtime), true) = (
                inner.store.containers.get(id),
                inner.runtime.get(id),
                inner.listeners.contains_key(id),
            ) else {
                return;
            };
            (
                record.name.clone(),
                record.request.labels.clone(),
                runtime.bound.clone(),
                runtime.listening.as_ref().map(|(heard, _)| heard.clone()),
            )
        };
        let exposed = self.exposed_tcp(id);
        let plan = {
            let mut names = self.names_lock();
            if !names.is_behind(id) {
                return;
            }
            names.claim(id, &name, &labels, (&published, &exposed))
        };
        let Some(plan) = plan else { return };
        // The route's listener at 127.0.0.1 stays with the container's others until its ports close; nothing names it.
        let named = self.name_listeners(id, &plan);
        let mut inner = self.lock();
        match inner.listeners.get_mut(id) {
            Some(listeners) => listeners.extend(named),
            // Its ports closed meanwhile: these close too.
            None => named.iter().for_each(crate::engine::listen::Bound::close),
        }
        drop(inner);
        if let Some(heard) = heard {
            self.listen_learned(id, &heard.open);
        }
    }
}
