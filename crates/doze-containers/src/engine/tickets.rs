//! The control protocol's stream tickets: the right to open one stream (a log, an attach, an exec), once.

use doze_containers_proto::{Fault, StreamTicket};
use doze_fs::fs::Fs;

use super::{Engine, host};

/// What a control-protocol stream ticket opens.
#[derive(Debug, Clone)]
pub enum Ticket {
    /// A container's log.
    Logs {
        /// The container's id.
        container: String,
        /// Stay open for more.
        follow: bool,
        /// Only this many records from the end.
        tail: Option<u64>,
        /// Put each record's time in front of it.
        timestamps: bool,
    },
    /// A container's first process.
    Attach {
        /// The container's id.
        container: String,
    },
    /// An exec, by its id.
    Exec {
        /// The exec's id.
        exec: String,
    },
}

impl<F: Fs> Engine<F> {
    /// A stream ticket of the control protocol: the right to open one stream, once.
    ///
    /// # Errors
    /// The system's random generator cannot be read.
    pub fn issue(&self, ticket: Ticket) -> Result<StreamTicket, Fault> {
        let name = crate::util::random_hex(16).map_err(host)?;
        self.lock().tickets.insert(name.clone(), ticket);
        Ok(StreamTicket(name))
    }

    /// The same under a name the caller chose (an exec's own ticket, so that the event of its end names it).
    pub fn issue_as(&self, name: &StreamTicket, ticket: Ticket) {
        self.lock().tickets.insert(name.0.clone(), ticket);
    }

    /// Takes a ticket: it opens nothing a second time.
    #[must_use]
    pub fn redeem(&self, ticket: &StreamTicket) -> Option<Ticket> {
        self.lock().tickets.remove(&ticket.0)
    }
}
