//! `container.signal` and Docker's `kill`: a signal to a container's first process, and who sent it when it stops it.

use std::sync::Arc;

use doze_containers_proto::guest::Op;
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::parse_signal;

use super::{Engine, fault, host};
use crate::state::{ContainerRecord, Phase};

impl<F: Fs> Engine<F> {
    /// `container.signal`.
    ///
    /// # Errors
    /// `invalid` for a signal that is not one, `conflict` for a container that is not running.
    pub fn kill(self: &Arc<Self>, name: &str, signal: &str) -> Result<(), Fault> {
        self.kill_by(name, signal, None)
    }

    /// [`Engine::kill`], saying who, when the signal stops it.
    ///
    /// # Errors
    /// As [`Engine::kill`].
    pub fn kill_by(
        self: &Arc<Self>,
        name: &str,
        signal: &str,
        by: Option<String>,
    ) -> Result<(), Fault> {
        let number = i32::from(
            parse_signal(signal)
                .map_err(|e| fault(ErrorCode::Invalid, e.to_string()))?
                .number(),
        );
        let mut record = self.inspect(name)?;
        let refused = |record: &ContainerRecord| {
            let message = format!(
                "cannot kill container: {name}: container {} is not running",
                record.id
            );
            fault(ErrorCode::Conflict, message)
        };
        if !Self::is_up(&record) {
            return Err(refused(&record));
        }
        let agent = self.lock().agent.clone().ok_or_else(|| refused(&record))?;
        if matches!(number, 2 | 3 | 9 | 15) || number == self.stop_rule(&record).0 {
            record.user_stopped = true;
            record.stopped_by = by;
            self.lock()
                .store
                .put_container(record.clone(), false)
                .map_err(host)?;
        }
        if record.phase == Phase::Paused && number == 9 {
            let _ = agent.call(Op::Thaw {
                container: record.id.clone(),
            });
        }
        agent.call(Op::Signal {
            container: record.id.clone(),
            signal: number,
            all: number == 9,
        })?;
        self.emit_kill(&record, number);
        Ok(())
    }
}
