//! `flush-failed`: macOS could not put what the guest wrote on the medium of the Mac's drive. The helper does not try again
//! by itself, for a second flush may answer "done" without what the first one lost.

use std::collections::BTreeMap;
use std::sync::Arc;

use doze_containers_proto::ErrorCode;
use doze_fs::fs::Fs;

use super::super::{Engine, fault};

/// A full flush of the containers' disk failed.
pub const FLUSH_FAILED: &str = "flush-failed";

impl<F: Fs> Engine<F> {
    /// Has the helper of the VM that is up say when a flush fails. What was said of the VM before is over with it.
    pub(crate) fn watch_flushes(self: &Arc<Self>, existed: bool) {
        if !existed {
            self.need_over(&mut self.lock(), FLUSH_FAILED, "");
        }
        let engine = Arc::downgrade(self);
        self.vmm.when_a_flush_fails(Box::new(move |why| {
            let Some(engine) = engine.upgrade() else {
                return;
            };
            let message = format!(
                "The Mac's drive did not take what containers wrote ({why}): the latest of it may be lost at a power cut or \
                 a crash of macOS"
            );
            eprintln!("disk: {message}");
            let mut fault = fault(ErrorCode::Host, message);
            fault.hint = Some(
                "copy what matters out of your containers, check the drive with Disk Utility, then stop the engine's \
                 virtual machine (dzc sleep) and start it again"
                    .to_owned(),
            );
            engine.need(
                &mut engine.lock(),
                (FLUSH_FAILED, ""),
                fault,
                BTreeMap::new(),
            );
        }));
    }
}
