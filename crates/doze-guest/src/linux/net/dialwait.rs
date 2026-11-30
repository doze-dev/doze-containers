//! A `dial` that waits for its port to begin listening.
//!
//! The engine asks for it right after a container starts or the VM wakes, when the server inside may not
//! have called `listen` yet. The agent answers `dial` at once and connects in a thread of its own: a refused
//! connection is tried again after 2 ms, then 4, 8, up to 100 ms between tries, until it connects or the
//! engine's bound has passed. The engine's stream connection under the ticket waits for the outcome, and its
//! one-line answer says it: the agent's hello (connected) or an `err` (the last refusal, with the time it
//! waited). No polling is left to the engine, and the agent's lock is never held while it waits.

use std::io;
use std::net::{SocketAddr, TcpStream};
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

/// Connects to `to`, trying again while nobody listens, for at most `bound`. Gives the connection, or the last
/// refusal and how many attempts were made.
pub(super) fn connect(to: SocketAddr, bound: Duration) -> Result<TcpStream, Fault> {
    let deadline = Instant::now() + bound;
    let mut pause = FIRST;
    let mut tries = 0u32;
    loop {
        tries += 1;
        let left = deadline.saturating_duration_since(Instant::now());
        let attempt = left.min(ATTEMPT).max(Duration::from_millis(1));
        match TcpStream::connect_timeout(&to, attempt) {
            Ok(stream) => return Ok(stream),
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
pub(super) struct Pending {
    outcome: Mutex<Option<Result<(), Fault>>>,
    settled: Condvar,
}

impl Pending {
    /// Records the outcome and wakes whoever waits for it.
    pub(super) fn settle(&self, outcome: Result<(), Fault>) {
        *self.outcome.lock().unwrap_or_else(PoisonError::into_inner) = Some(outcome);
        self.settled.notify_all();
    }

    /// Waits for the outcome, for at most `bound`.
    pub(super) fn wait(self: &Arc<Self>, bound: Duration) -> Result<(), Fault> {
        let guard = self.outcome.lock().unwrap_or_else(PoisonError::into_inner);
        let (guard, _) = self
            .settled
            .wait_timeout_while(guard, bound, |outcome| outcome.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        guard.clone().unwrap_or_else(|| {
            Err(Fault::new(
                ErrorCode::Cancelled,
                "the connection was not made in time",
            ))
        })
    }
}
