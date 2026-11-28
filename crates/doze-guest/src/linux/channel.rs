//! The control channel as the rest of the agent writes to it: there or not.

use std::sync::{Mutex, PoisonError};

use doze_containers_proto::guest::Frame;
use doze_containers_proto::wire;

use crate::link::Outbox;
use crate::linux::conn::Conn;
use crate::linux::log;

/// The control channel as the rest of the agent writes to it: there or not.
#[derive(Debug, Default)]
pub(crate) struct Channel {
    state: Mutex<(Outbox, Option<Conn>)>,
}

impl Channel {
    fn line<T: serde::Serialize>(value: &T) -> Option<Vec<u8>> {
        wire::encode(value)
            .inspect_err(|fault| log(&format!("a frame could not be made: {}", fault.message)))
            .ok()
    }

    /// An answer: for the connection that asked, or nobody.
    pub(crate) fn answer(&self, frame: &Frame) {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let (Some(conn), Some(line)) = (&state.1, Self::line(frame)) {
            let _ = conn.write_all(&line);
        }
    }

    /// An event: written now, or kept for the next connection.
    pub(crate) fn event(&self, frame: &Frame) {
        let Some(line) = Self::line(frame) else {
            return;
        };
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(line) = state.0.event(line) else {
            return;
        };
        let sent = state
            .1
            .as_ref()
            .is_some_and(|conn| conn.write_all(&line).is_ok());
        if !sent {
            state.0.unsent(line);
            state.1 = None;
        }
    }

    /// A line that only matters to an engine that is there now.
    pub(crate) fn live(&self, line: &[u8]) {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(conn) = &state.1 {
            let _ = conn.write_all(line);
        }
    }

    /// A connection opened: the greeting, then every event kept while nobody was there.
    pub(crate) fn open(&self, conn: Conn, greeting: &[Vec<u8>]) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let kept = state.0.connect();
        let mut failed = false;
        for line in greeting.iter().chain(&kept) {
            failed = failed || conn.write_all(line).is_err();
        }
        if failed {
            for line in kept {
                state.0.unsent(line);
            }
            return;
        }
        state.1 = Some(conn);
    }

    pub(crate) fn close(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.0.disconnect();
        state.1 = None;
    }
}
