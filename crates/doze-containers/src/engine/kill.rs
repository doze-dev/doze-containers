//! `container.signal` and Docker's `kill`: a signal to a container's first process, and who sent it when it stops it.

use std::sync::Arc;

use doze_containers_proto::guest::Op;
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::parse_signal;

use super::{Engine, fault};
use crate::state::{ContainerRecord, Phase};

/// The signal's number.
fn number(signal: &str) -> Result<i32, Fault> {
    Ok(i32::from(
        parse_signal(signal)
            .map_err(|e| fault(ErrorCode::Invalid, e.to_string()))?
            .number(),
    ))
}

impl<F: Fs> Engine<F> {
    /// `container.signal`.
    ///
    /// # Errors
    /// `invalid` for a signal that is not one, `conflict` for a container that is not running.
    pub fn kill(self: &Arc<Self>, name: &str, signal: &str) -> Result<(), Fault> {
        self.kill_by(name, signal, None)
    }

    /// Whether `signal` is one that asks `record` to stop: SIGINT, SIGQUIT, SIGKILL, SIGTERM or its own stop signal.
    /// Another (`docker kill -s HUP`, a reload) is not a stop.
    ///
    /// # Errors
    /// `invalid` for a signal that is not one.
    pub(crate) fn signal_stops(
        &self,
        record: &ContainerRecord,
        signal: &str,
    ) -> Result<bool, Fault> {
        let number = number(signal)?;
        Ok(matches!(number, 2 | 3 | 9 | 15) || number == self.stop_rule(record).signal)
    }

    /// [`Engine::kill`], saying who, when the signal stops it (`by`, else the control client, else the engine).
    ///
    /// # Errors
    /// As [`Engine::kill`].
    pub fn kill_by(
        self: &Arc<Self>,
        name: &str,
        signal: &str,
        by: Option<String>,
    ) -> Result<(), Fault> {
        let number = number(signal)?;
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
        if self.signal_stops(&record, signal)? {
            // On the record as it is now: it may have ended by itself since it was read.
            let by = Some(super::stacked::who(by));
            let stopping = self.change(&record.id, false, |record, _| {
                if !Self::is_up(record) {
                    return false;
                }
                record.user_stopped = true;
                record.stopped_by = by;
                true
            })?;
            record = stopping.ok_or_else(|| refused(&record))?;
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
