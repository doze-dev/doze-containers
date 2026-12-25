//! `.doze` names for containers where there are none (Linux: the registry is one person's, and the Linux engine is a
//! system service; INTEGRATION-PLAN W10). The same calls as `names.rs`, each doing nothing, so the engine's code is one
//! on both systems and doze-names (with doze-os and tokio behind it) is not in the Linux tree.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use doze_containers_proto::control::NameView;
use doze_runspec::net::Published;

/// The hello's client name that asks for an early wake; never sent here, as no name carries this engine's socket.
pub(crate) const PREWAKE_CLIENT: &str = "dns";

/// The label a doze stack puts on its containers (as on macOS).
pub(crate) const STACK_LABEL: &str = doze_containers_proto::labels::STACK;

/// Whether a container asked for no names: there are none to ask about here.
pub(crate) fn names_off(_labels: &BTreeMap<String, String>) -> bool {
    false
}

/// No names.
#[derive(Debug, Default)]
pub(crate) struct Names;

/// Nothing to listen on.
#[derive(Debug)]
pub(crate) struct Plan;

impl Names {
    pub(crate) fn new(_home: Option<&Path>, _wake: &Path) -> Self {
        Self
    }

    #[allow(clippy::unused_self)] // WHY: the same call as on macOS
    pub(crate) fn on(&self) -> bool {
        false
    }

    #[allow(clippy::unused_self)] // WHY: the same call as on macOS
    pub(crate) fn host_of(&self, _id: &str) -> Option<String> {
        None
    }

    #[allow(clippy::unused_self)] // WHY: the same call as on macOS
    pub(crate) fn views_of(&self, _id: &str) -> Vec<NameView> {
        Vec::new()
    }

    #[allow(clippy::unused_self)] // WHY: the same call as on macOS
    pub(crate) fn claim(
        &mut self,
        _id: &str,
        _name: &str,
        _labels: &BTreeMap<String, String>,
        _ports: (&[Published], &[u16]),
    ) -> Option<Plan> {
        None
    }

    #[allow(clippy::unused_self)] // WHY: the same call as on macOS
    pub(crate) fn release(&mut self, _id: &str) {}
}

impl<F: doze_fs::fs::Fs> super::Engine<F> {
    /// The names, under their own lock.
    pub(crate) fn names_lock(&self) -> std::sync::MutexGuard<'_, Names> {
        self.names
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// No doze root to trust on Linux yet (stack containers bring it, with S1).
    #[allow(clippy::unused_self)] // WHY: the same call as on macOS
    pub(crate) fn root_to_trust(&self, _labels: &BTreeMap<String, String>) -> Option<String> {
        None
    }

    #[allow(clippy::unused_self)] // WHY: the same call as on macOS
    pub(crate) fn exposed_tcp(&self, _id: &str) -> Vec<u16> {
        Vec::new()
    }

    #[allow(clippy::unused_self)] // WHY: the same call as on macOS
    pub(crate) fn name_listeners(
        self: &Arc<Self>,
        _id: &str,
        _plan: &Plan,
    ) -> Vec<super::listen::Bound> {
        Vec::new()
    }

    /// No names to claim again.
    #[allow(clippy::unused_self)] // WHY: the same call as on macOS
    pub(crate) fn renew_names(self: &Arc<Self>) {}

    /// No names to listen at.
    #[allow(clippy::unused_self)] // WHY: the same call as on macOS
    pub(crate) fn listen_learned(self: &Arc<Self>, _id: &str, _listening: &[u16]) {}
}
