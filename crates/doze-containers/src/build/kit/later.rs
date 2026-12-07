//! A connection to the builder that is there later: the CLI's connection is taken over at once, and what it sends
//! waits in the relay until the builder is up.
//!
//! buildx gives a Docker engine's `/grpc` a few seconds to answer; one that does not is taken to have no BuildKit,
//! and buildx falls back to running its own (the `docker-container` driver), whose image goes nowhere. A builder
//! that has to be fetched, or started after a sleep, takes longer than that. So the engine answers `101` at once
//! and starts the builder meanwhile: until it is there, the relay's writer to the builder waits on [`Later`] and
//! its reader reads nothing yet. A builder that cannot be had ends the connection.

use std::io::{self, Read, Write};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use crate::agent::Duplex;

/// What a connection closed before the builder came says.
const CLOSED: &str = "closed";

enum Slot {
    Waiting,
    Ready(Box<dyn Duplex>),
    Failed(String),
}

/// The builder's connection, once it is had.
pub struct Later {
    slot: Mutex<Slot>,
    changed: Condvar,
}

impl std::fmt::Debug for Later {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Later").finish_non_exhaustive()
    }
}

impl Later {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            slot: Mutex::new(Slot::Waiting),
            changed: Condvar::new(),
        })
    }

    /// The builder answered (or could not be had: `Err` with why).
    pub fn set(&self, connection: Result<Box<dyn Duplex>, String>) {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        *slot = match connection {
            Ok(c) => Slot::Ready(c),
            Err(why) => Slot::Failed(why),
        };
        self.changed.notify_all();
    }

    /// Why the builder could not be had, if it could not (not when the connection was only closed first).
    pub fn failure(&self) -> Option<String> {
        match &*self.slot.lock().unwrap_or_else(PoisonError::into_inner) {
            Slot::Failed(why) if why != CLOSED => Some(why.clone()),
            _ => None,
        }
    }

    /// A handle of its own on the connection, once it is there.
    fn take(&self) -> io::Result<Box<dyn Duplex>> {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            match &*slot {
                Slot::Ready(c) => return c.split(),
                Slot::Failed(why) => return Err(io::Error::other(why.clone())),
                Slot::Waiting => {
                    slot = self
                        .changed
                        .wait(slot)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            }
        }
    }

    /// Ends the connection both ways, whether or not it has come.
    pub fn close(&self) {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        match &*slot {
            Slot::Ready(c) => c.close(),
            Slot::Waiting => *slot = Slot::Failed(CLOSED.into()),
            Slot::Failed(_) => {}
        }
        self.changed.notify_all();
    }
}

/// One direction of a [`Later`]: waits for the connection at its first use.
pub struct Side {
    later: Arc<Later>,
    connection: Option<Box<dyn Duplex>>,
}

impl std::fmt::Debug for Side {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Side").finish_non_exhaustive()
    }
}

impl Side {
    #[must_use]
    pub fn of(later: &Arc<Later>) -> Self {
        Self {
            later: Arc::clone(later),
            connection: None,
        }
    }

    fn connection(&mut self) -> io::Result<&mut Box<dyn Duplex>> {
        if self.connection.is_none() {
            self.connection = Some(self.later.take()?);
        }
        self.connection
            .as_mut()
            .ok_or_else(|| io::Error::other("no connection"))
    }
}

impl Read for Side {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.connection()?.read(buffer)
    }
}

impl Write for Side {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.connection()?.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.connection()?.flush()
    }
}
