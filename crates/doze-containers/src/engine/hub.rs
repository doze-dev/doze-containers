//! One container's process, as seen from the host: its output to the log and to whoever is attached, and its
//! standard input from whoever is attached.
//!
//! The engine holds the one stream connection the agent allows per process. A [`Hub`] outlives the process: a
//! client may attach before the container starts (`docker run` does), and what it types before the process
//! exists is kept for it.

use std::io;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use doze_fs::fs::Fs;

use crate::agent::Duplex;
use crate::logs::ContainerLog;
use crate::util::now_nanos;

/// Chunks a slow attached client may have waiting before the process is held back, as Docker holds it.
const QUEUE: usize = 256;

#[derive(Default)]
struct Inner {
    next: u64,
    subscribers: Vec<(u64, SyncSender<Arc<[u8]>>)>,
    stdin: Option<Box<dyn Duplex>>,
    typed_early: Vec<u8>,
    eof_early: bool,
    /// How many processes have come and gone.
    runs: u64,
    running: bool,
}

/// See the module documentation.
#[derive(Default)]
pub struct Hub {
    inner: Mutex<Inner>,
    ended: Condvar,
}

impl std::fmt::Debug for Hub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hub").finish_non_exhaustive()
    }
}

impl Hub {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Output from now on, in the agent's own framing (Docker's 8-byte frames, or raw for a terminal). The
    /// channel ends when the process's output does.
    #[must_use]
    pub fn subscribe(&self) -> Receiver<Arc<[u8]>> {
        let (tx, rx) = sync_channel(QUEUE);
        let mut inner = self.lock();
        inner.next += 1;
        let id = inner.next;
        inner.subscribers.push((id, tx));
        rx
    }

    fn publish(&self, bytes: &[u8]) {
        let subscribers = self.lock().subscribers.clone();
        if subscribers.is_empty() {
            return;
        }
        let chunk: Arc<[u8]> = Arc::from(bytes);
        let gone: Vec<u64> = subscribers
            .iter()
            .filter(|(_, tx)| tx.send(Arc::clone(&chunk)).is_err())
            .map(|(id, _)| *id)
            .collect();
        if !gone.is_empty() {
            self.lock().subscribers.retain(|(id, _)| !gone.contains(id));
        }
    }

    /// Bytes for the process's standard input; kept if the process has not started yet.
    pub fn write_stdin(&self, bytes: &[u8]) {
        let mut inner = self.lock();
        match inner.stdin.as_mut() {
            Some(stdin) => {
                let _ = stdin.write_all(bytes);
            }
            None => inner.typed_early.extend_from_slice(bytes),
        }
    }

    /// The end of standard input.
    pub fn close_stdin(&self) {
        let mut inner = self.lock();
        match inner.stdin.as_ref() {
            Some(stdin) => stdin.close_write(),
            None => inner.eof_early = true,
        }
    }

    /// A process has been started and its stream is about to be carried: from now until [`Hub::end`], whoever
    /// waits for the process's last output waits. Returns the number [`Hub::wait_run`] takes.
    pub fn expect(&self) -> u64 {
        let mut inner = self.lock();
        inner.running = true;
        inner.runs
    }

    /// A process has started and this is its stream: what was typed early goes in now.
    fn begin(&self, mut stdin: Box<dyn Duplex>) {
        let mut inner = self.lock();
        let early = std::mem::take(&mut inner.typed_early);
        if !early.is_empty() {
            let _ = stdin.write_all(&early);
        }
        if std::mem::take(&mut inner.eof_early) {
            stdin.close_write();
        }
        inner.stdin = Some(stdin);
        inner.running = true;
    }

    /// The process's output has ended: everyone attached is let go.
    pub fn end(&self) {
        let mut inner = self.lock();
        inner.subscribers.clear();
        if let Some(stdin) = inner.stdin.take() {
            stdin.close();
        }
        inner.typed_early.clear();
        inner.eof_early = false;
        inner.running = false;
        inner.runs += 1;
        drop(inner);
        self.ended.notify_all();
    }

    /// How many processes have ended on this hub; with [`Hub::wait_run`], how the engine waits for a process's
    /// last output before it calls the container exited.
    #[must_use]
    pub fn runs(&self) -> u64 {
        self.lock().runs
    }

    /// Waits until more than `run` processes have ended, or nothing is running, for at most `patience`.
    pub fn wait_run(&self, run: u64, patience: Duration) {
        let inner = self.lock();
        let _ = self
            .ended
            .wait_timeout_while(inner, patience, |i| i.running && i.runs <= run)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

/// Carries one process's stream until it ends: output to the log (cut into lines) and to the attached, input
/// from the attached. Runs on its own thread.
///
/// # Errors
/// The log's disk refuses; the stream is closed and the hub ended all the same.
pub fn pump<F: Fs>(
    stream: Box<dyn Duplex>,
    tty: bool,
    log: &ContainerLog<F>,
    hub: &Hub,
) -> io::Result<()> {
    let result = stream.split().and_then(|stdin| {
        hub.begin(stdin);
        log.begin();
        if tty {
            pump_raw(stream, log, hub)
        } else {
            pump_frames(stream, log, hub)
        }
    });
    let finished = log.finish();
    hub.end();
    result.and(finished)
}

fn stamp() -> u64 {
    u64::try_from(now_nanos()).unwrap_or(u64::MAX)
}

fn pump_raw<F: Fs>(
    mut stream: Box<dyn Duplex>,
    log: &ContainerLog<F>,
    hub: &Hub,
) -> io::Result<()> {
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let n = match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return Ok(()),
            Ok(n) => n,
        };
        let chunk = buffer.get(..n).unwrap_or_default();
        hub.publish(chunk);
        log.write(1, chunk, stamp())?;
    }
}

/// Docker's framing: `[stream, 0, 0, 0, length as u32 big-endian]` and then the bytes.
fn pump_frames<F: Fs>(
    mut stream: Box<dyn Duplex>,
    log: &ContainerLog<F>,
    hub: &Hub,
) -> io::Result<()> {
    let mut buffer: Vec<u8> = Vec::with_capacity(128 * 1024);
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return Ok(()),
            Ok(n) => n,
        };
        buffer.extend_from_slice(chunk.get(..n).unwrap_or_default());
        let mut done = 0;
        while let Some(&[kind, _, _, _, a, b, c, d]) = buffer.get(done..done + 8) {
            let size = u32::from_be_bytes([a, b, c, d]) as usize;
            let Some(frame) = buffer.get(done..done + 8 + size) else {
                break;
            };
            hub.publish(frame);
            log.write(kind, frame.get(8..).unwrap_or_default(), stamp())?;
            done += 8 + size;
        }
        buffer.drain(..done);
    }
}
