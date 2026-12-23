//! A `dial` that waits for its port to begin listening.
//!
//! The engine asks for it right after a container starts or the VM wakes, when the server inside may not
//! have called `listen` yet. The agent answers `dial` at once and connects in a thread of its own: a refused
//! connection is tried again after 2 ms, then 4, 8, up to 100 ms between tries, until it connects or the
//! engine's bound has passed. The engine's stream connection under the ticket waits for the outcome, and its
//! one-line answer says it: the agent's hello (connected) or an `err` (the last refusal, with the time it
//! waited). No polling is left to the engine, and the agent's lock is never held while it waits.
//!
//! The wait ends early once nobody wants its connection: the container's process ended, its port is no longer
//! published, or the engine closed the connection it would be carried on. The address may be another container's by
//! then, and what the client sent must not reach that one.

use std::io;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use doze_containers_proto::{ErrorCode, Fault};

/// The first pause between tries, and the longest.
const FIRST: Duration = Duration::from_millis(2);
const LONGEST: Duration = Duration::from_millis(100);
/// The most a single attempt may take (a port behind no firewall answers at once either way).
const ATTEMPT: Duration = Duration::from_secs(1);

/// Whether a failed attempt is worth another: nobody listens yet, or the attempt was not answered in time.
fn again(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused | io::ErrorKind::TimedOut | io::ErrorKind::HostUnreachable
    )
}

/// The answer to a dial whose connection nobody wants any more.
pub(super) fn unwanted(to: SocketAddr) -> Fault {
    let message = format!("connecting to {to}: given up, the container or the client is gone");
    Fault::new(ErrorCode::Host, message)
}

/// Connects to `to`, trying again while nobody listens, for at most `bound` and for as long as it is `wanted`. Gives
/// the connection, or the last refusal and how many attempts were made.
pub(super) fn connect(
    to: SocketAddr,
    bound: Duration,
    wanted: &dyn Fn() -> bool,
) -> Result<TcpStream, Fault> {
    let deadline = Instant::now() + bound;
    let mut pause = FIRST;
    let mut tries = 0u32;
    loop {
        if !wanted() {
            return Err(unwanted(to));
        }
        tries += 1;
        let left = deadline.saturating_duration_since(Instant::now());
        let attempt = left.min(ATTEMPT).max(Duration::from_millis(1));
        match TcpStream::connect_timeout(&to, attempt) {
            // Whose address it is may have changed while the attempt was made.
            Ok(stream) if wanted() => return Ok(stream),
            Ok(_) => return Err(unwanted(to)),
            // The pause is cut short at the deadline, so the last try is made at the bound and not a pause before it.
            Err(error) if again(&error) && Instant::now() < deadline => {
                std::thread::sleep(pause.min(deadline.saturating_duration_since(Instant::now())));
                pause = (pause * 2).min(LONGEST);
            }
            Err(error) => {
                let waited =
                    bound.saturating_sub(deadline.saturating_duration_since(Instant::now()));
                let message = format!(
                    "connecting to {to}: {error} (tried {tries} times in {} ms)",
                    waited.as_millis()
                );
                return Err(Fault::new(ErrorCode::Host, message));
            }
        }
    }
}

/// The outcome of a waiting dial, for the stream connection that comes for it.
#[derive(Default)]
pub(crate) struct Pending {
    outcome: Mutex<Option<Result<(), Fault>>>,
    settled: Condvar,
    /// Nobody wants the connection any more.
    over: AtomicBool,
}

impl Pending {
    /// Records the outcome and wakes whoever waits for it.
    pub(super) fn settle(&self, outcome: Result<(), Fault>) {
        *self.outcome.lock().unwrap_or_else(PoisonError::into_inner) = Some(outcome);
        self.settled.notify_all();
    }

    /// The dial is to end: its container, or whoever asked for it, is gone.
    pub(super) fn give_up(&self) {
        self.over.store(true, Ordering::Release);
    }

    /// Whether the connection is still wanted.
    pub(super) fn wanted(&self) -> bool {
        !self.over.load(Ordering::Acquire)
    }

    /// Waits for the outcome, for at most `bound`; the dial is given up when `gone` says that whoever waits has left.
    pub(super) fn wait(
        self: &Arc<Self>,
        bound: Duration,
        gone: &dyn Fn() -> bool,
    ) -> Result<(), Fault> {
        let until = Instant::now() + bound;
        let mut guard = self.outcome.lock().unwrap_or_else(PoisonError::into_inner);
        while guard.is_none() && Instant::now() < until {
            if gone() {
                self.give_up();
            }
            guard = self
                .settled
                .wait_timeout(guard, LONGEST)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        guard.clone().unwrap_or_else(|| {
            Err(Fault::new(
                ErrorCode::Cancelled,
                "the connection was not made in time",
            ))
        })
    }
}
