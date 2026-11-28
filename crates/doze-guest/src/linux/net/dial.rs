//! Connections the engine asks the agent to make into containers, each handed over as a stream.
//!
//! `dial` connects; the connection then waits, untouched, for the engine to open a stream connection with the
//! ticket. From then on bytes are copied both ways with nothing held in between: a slow reader on either side
//! holds the other back through TCP's own flow control. The end of one direction is passed on as a half-close
//! and the other direction goes on.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use doze_containers_proto::{ErrorCode, Fault};

use crate::linux::conn::Conn;
use crate::linux::host;

/// How long a connection waits for the engine to come for it.
const UNCLAIMED: Duration = Duration::from_secs(30);
/// How long connecting to the container's port may take.
const CONNECT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Inner {
    waiting: HashMap<String, (TcpStream, Instant)>,
    /// The two ends of every connection being copied, to close them all when the engine goes.
    live: Vec<(String, Conn, TcpStream)>,
}

/// The dialled connections, waiting and live.
#[derive(Clone, Default)]
pub(crate) struct Dials(Arc<Mutex<Inner>>);

impl Dials {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Connects to `to` and keeps the connection under `ticket`.
    pub(crate) fn dial(&self, to: SocketAddr, ticket: &str) -> Result<(), Fault> {
        let mut inner = self.lock();
        inner
            .waiting
            .retain(|_, (_, since)| since.elapsed() < UNCLAIMED);
        if inner.waiting.contains_key(ticket)
            || inner.live.iter().any(|(live, _, _)| live == ticket)
        {
            return Err(Fault::new(
                ErrorCode::Conflict,
                "the stream ticket is in use",
            ));
        }
        drop(inner);
        let stream = TcpStream::connect_timeout(&to, CONNECT)
            .map_err(|e| host(format!("connecting to {to}"), e))?;
        let _ = stream.set_nodelay(true);
        self.lock()
            .waiting
            .insert(ticket.to_owned(), (stream, Instant::now()));
        Ok(())
    }

    /// Whether a connection waits under `ticket`.
    pub(crate) fn holds(&self, ticket: &str) -> bool {
        self.lock().waiting.contains_key(ticket)
    }

    /// The engine came with `ticket`: after `greeting`, `conn` and the dialled connection are one. Returns
    /// `false` (and leaves `conn` alone) if nothing waits under that ticket. Blocks until both directions
    /// have ended.
    pub(crate) fn serve(&self, ticket: &str, conn: &Conn, greeting: &[u8]) -> bool {
        let Some((stream, _)) = self.lock().waiting.remove(ticket) else {
            return false;
        };
        let (Ok(from_engine), Ok(mut to_container), Ok(held), Ok(held_stream)) = (
            conn.try_clone(),
            stream.try_clone(),
            conn.try_clone(),
            stream.try_clone(),
        ) else {
            return true;
        };
        if conn.write_all(greeting).is_err() {
            return true;
        }
        self.lock()
            .live
            .push((ticket.to_owned(), held, held_stream));
        let upward = std::thread::spawn(move || {
            let mut buffer = vec![0u8; 64 * 1024];
            while let Ok(read) = from_engine.read(&mut buffer) {
                if read == 0
                    || to_container
                        .write_all(buffer.get(..read).unwrap_or_default())
                        .is_err()
                {
                    break;
                }
            }
            let _ = to_container.shutdown(Shutdown::Write);
        });
        let mut from_container = stream;
        let mut buffer = vec![0u8; 64 * 1024];
        while let Ok(read) = from_container.read(&mut buffer) {
            if read == 0
                || conn
                    .write_all(buffer.get(..read).unwrap_or_default())
                    .is_err()
            {
                break;
            }
        }
        conn.close_write();
        let _ = upward.join();
        conn.close();
        let _ = from_container.shutdown(Shutdown::Both);
        self.lock().live.retain(|(live, _, _)| live != ticket);
        true
    }

    /// The engine has gone: every connection made for it is closed, at both ends.
    pub(crate) fn close_all(&self) {
        let mut inner = self.lock();
        inner.waiting.clear();
        for (_, conn, stream) in inner.live.drain(..) {
            conn.close();
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}
