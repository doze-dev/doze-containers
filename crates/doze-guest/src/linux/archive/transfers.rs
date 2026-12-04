//! The transfers: what a request found, held under its ticket until the engine comes for it, and then carried
//! over the stream connection the engine opened.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, Frame};
use doze_containers_proto::{ErrorCode, Fault, wire};

use super::{get, put};
use crate::linux::conn::Conn;

/// How long what a request found waits for the engine to come for it.
const UNCLAIMED: Duration = Duration::from_secs(30);
/// How long `release` waits for a container's transfers to let go of its files.
const LET_GO: Duration = Duration::from_secs(5);

pub(super) enum Job {
    Get(get::Job),
    Put(put::Job),
    /// Bytes ready to send: a list of changes.
    Lines(Vec<u8>),
}

#[derive(Default)]
struct Inner {
    /// What waits for the engine, by ticket, with its container.
    waiting: HashMap<String, (Job, String, Instant)>,
    /// The connection of every transfer under way, by ticket, with its container.
    live: Vec<(String, String, Conn)>,
}

/// The transfers: promised and under way.
#[derive(Clone, Default)]
pub(crate) struct Transfers(Arc<(Mutex<Inner>, Condvar)>);

/// What a transfer goes over: a stream connection (or a stream session's end of its socket pair), or a stream
/// session's frames taken straight off the dial-port connection ([`crate::session::Framed`]).
pub(crate) trait Pipe {
    /// What the engine sent; 0 at its end.
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize>;
    /// Writes all of `bytes`.
    fn write_all(&self, bytes: &[u8]) -> io::Result<()>;
    /// The end of what this side sends.
    fn close_write(&self);
}

impl Pipe for Conn {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        Conn::read(self, buffer)
    }
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        Conn::write_all(self, bytes)
    }
    fn close_write(&self) {
        Conn::close_write(self);
    }
}

impl Pipe for crate::session::Framed<'_, Conn> {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        crate::session::Framed::read(self, buffer)
    }
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        crate::session::Framed::write_all(self, bytes)
    }
    fn close_write(&self) {
        crate::session::Framed::close_write(self);
    }
}

struct ToConn<'a>(&'a dyn Pipe);

impl io::Write for ToConn<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write_all(bytes).map(|()| bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Reads and throws away what the engine still sends, to the end of its side of the connection.
fn drain(conn: &dyn Pipe) {
    let mut buffer = vec![0u8; 64 * 1024];
    while conn.read(&mut buffer).is_ok_and(|read| read > 0) {}
}

/// Unpacks as a container would be let write: without the blocks the data disk keeps in reserve for the
/// agent (`volume::without_the_reserve` has the reason). This thread serves one connection and ends.
fn put_down_the_reserve() {
    use rustix::thread::{CapabilitySet, capabilities, set_capabilities};
    if let Ok(mut sets) = capabilities(None) {
        sets.effective.remove(CapabilitySet::SYS_RESOURCE);
        let _ = set_capabilities(None, sets);
    }
}

impl Transfers {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn offer(&self, ticket: &str, container: &str, job: Job) -> Result<(), Fault> {
        let mut inner = self.lock();
        inner
            .waiting
            .retain(|_, (_, _, since)| since.elapsed() < UNCLAIMED);
        if inner.waiting.contains_key(ticket)
            || inner.live.iter().any(|(live, _, _)| live == ticket)
        {
            return Err(Fault::new(
                ErrorCode::Conflict,
                "the stream ticket is in use",
            ));
        }
        let held = (job, container.to_owned(), Instant::now());
        inner.waiting.insert(ticket.to_owned(), held);
        Ok(())
    }

    /// Whether something waits under `ticket`.
    pub(crate) fn holds(&self, ticket: &str) -> bool {
        self.lock().waiting.contains_key(ticket)
    }

    /// The engine came with `ticket`: after `greeting`, the archive goes over `conn`. Returns `false` (and
    /// leaves `conn` alone) if nothing waits under the ticket. Blocks until the transfer is over.
    pub(crate) fn serve(&self, ticket: &str, conn: &Conn, greeting: &[u8]) -> bool {
        let served = self.serve_over(ticket, conn, conn, greeting);
        if served {
            conn.close();
        }
        served
    }

    /// As [`Transfers::serve`], over `pipe`; `under` is the connection it is carried on, which is closed both
    /// ways to cut the transfer short (`release`, the engine gone). `under` is left open: the caller ends the
    /// stream.
    pub(crate) fn serve_over(
        &self,
        ticket: &str,
        pipe: &dyn Pipe,
        under: &Conn,
        greeting: &[u8],
    ) -> bool {
        let Some((job, container, _)) = self.lock().waiting.remove(ticket) else {
            return false;
        };
        let Ok(held) = under.try_clone() else {
            return true;
        };
        self.lock().live.push((ticket.to_owned(), container, held));
        if pipe.write_all(greeting).is_ok() {
            carry(&job, pipe);
        }
        // What the job held of the container is let go before anyone waiting for that is told.
        drop(job);
        self.lock().live.retain(|(live, _, _)| live != ticket);
        self.0.1.notify_all();
        true
    }

    /// The engine has gone: nothing waits for it any more, and what was under way ends.
    pub(crate) fn close_all(&self) {
        let mut inner = self.lock();
        inner.waiting.clear();
        for (_, _, conn) in &inner.live {
            conn.close();
        }
    }

    /// A container is being released: its transfers end, and this returns when they hold nothing of it.
    pub(super) fn end(&self, container: &str) {
        let mut inner = self.lock();
        inner.waiting.retain(|_, (_, of, _)| of != container);
        for (_, _, conn) in inner.live.iter().filter(|(_, of, _)| of == container) {
            conn.close();
        }
        let began = Instant::now();
        while inner.live.iter().any(|(_, of, _)| of == container) && began.elapsed() < LET_GO {
            let waited = self.0.1.wait_timeout(inner, Duration::from_millis(100));
            inner = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

/// One transfer, on the connection the engine opened for it.
fn carry(job: &Job, conn: &dyn Pipe) {
    match job {
        Job::Get(job) => {
            // An archive that could not be finished is one without its end marker.
            let _ = get::write(job, ToConn(conn));
            conn.close_write();
            drain(conn);
        }
        Job::Lines(bytes) => {
            let _ = conn.write_all(bytes);
            conn.close_write();
            drain(conn);
        }
        Job::Put(job) => {
            put_down_the_reserve();
            let outcome = put::unpack(job, &mut |buffer| conn.read(buffer));
            if outcome.is_err() {
                // The engine may still be writing; its answer is read after its last byte.
                drain(conn);
            }
            let frame = match outcome {
                Ok(()) => Frame::Ok {
                    id: 0,
                    answer: Answer::Done {},
                },
                Err(fault) => Frame::Err { id: 0, fault },
            };
            if let Ok(line) = wire::encode(&frame) {
                let _ = conn.write_all(&line);
            }
            conn.close_write();
        }
    }
}
