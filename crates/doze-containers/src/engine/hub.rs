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
/// What clients may type before the process exists: past it they are held back until it does.
const EARLY: usize = 256 * 1024;

/// The process's standard input. A writer has it locked for as long as the process does not read; whoever ends it has a
/// handle of its own (`Inner::ending`).
struct Input(Mutex<Box<dyn Duplex>>);

impl Input {
    fn lock(&self) -> MutexGuard<'_, Box<dyn Duplex>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Default)]
struct Inner {
    next: u64,
    subscribers: Vec<(u64, SyncSender<Arc<[u8]>>)>,
    /// The running process's input, and a second handle on it to end it with.
    input: Option<Arc<Input>>,
    ending: Option<Box<dyn Duplex>>,
    /// Somebody writes to the input (`Hub::my_turn`).
    typing: bool,
    typed_early: Vec<u8>,
    eof_early: bool,
    /// The container is removed.
    closed: bool,
    /// How many processes have come and gone.
    runs: u64,
    running: bool,
}

impl Inner {
    /// Whether what a client typed for process number `run` still has somewhere to go.
    fn for_run(&self, run: u64) -> bool {
        self.runs == run && !self.closed
    }
}

/// See the module documentation.
#[derive(Default)]
pub struct Hub {
    inner: Mutex<Inner>,
    /// A process started or ended, or a write to its input did.
    changed: Condvar,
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

    /// Hands on what process number `run` printed; `false` once that process is over for this hub ([`Hub::end_of`]):
    /// whoever is attached now is not here for it.
    fn publish(&self, run: u64, bytes: &[u8]) -> bool {
        let subscribers = {
            let inner = self.lock();
            if inner.runs != run {
                return false;
            }
            inner.subscribers.clone()
        };
        if subscribers.is_empty() {
            return true;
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
        true
    }

    /// Bytes for the process's standard input; kept if the process has not started yet, as far as there is room
    /// (256 KiB): then this waits for the start, and the client is held back. The write itself waits for as long as
    /// the process does not read, with nothing locked: its output goes on meanwhile, or a process that writes back what it
    /// reads (`docker run -i … cat`) would wait for this and this for it.
    ///
    /// `run` is what [`Hub::runs`] said when the client attached. `false` once that process has ended (or the container is
    /// removed): what the client still sends is for nobody, and never for the next process.
    pub fn write_stdin(&self, run: u64, bytes: &[u8]) -> bool {
        let mut inner = self.my_turn();
        while inner.for_run(run) && inner.input.is_none() && inner.typed_early.len() >= EARLY {
            drop(self.wait(inner));
            inner = self.my_turn();
        }
        if !inner.for_run(run) {
            return false;
        }
        let Some(input) = inner.input.clone() else {
            inner.typed_early.extend_from_slice(bytes);
            return true;
        };
        inner.typing = true;
        drop(inner);
        let _ = input.lock().write_all(bytes);
        self.typed();
        true
    }

    /// The end of standard input, as [`Hub::write_stdin`].
    pub fn close_stdin(&self, run: u64) {
        let mut inner = self.my_turn();
        if !inner.for_run(run) {
            return;
        }
        let Some(input) = inner.input.clone() else {
            inner.eof_early = true;
            return;
        };
        inner.typing = true;
        drop(inner);
        input.lock().close_write();
        self.typed();
    }

    fn wait<'a>(&self, inner: MutexGuard<'a, Inner>) -> MutexGuard<'a, Inner> {
        self.changed
            .wait(inner)
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The state once nobody else writes to the process's input: what each client typed goes in whole and in order.
    fn my_turn(&self) -> MutexGuard<'_, Inner> {
        let mut inner = self.lock();
        while inner.typing {
            inner = self.wait(inner);
        }
        inner
    }

    fn typed(&self) {
        self.lock().typing = false;
        self.changed.notify_all();
    }

    /// The container is removed: no process will come for what was typed, and nobody waits for one.
    pub fn close(&self) {
        let mut inner = self.lock();
        inner.closed = true;
        inner.typed_early = Vec::new();
        drop(inner);
        self.changed.notify_all();
    }

    /// A process has been started and its stream is about to be carried: from now until [`Hub::end`], whoever
    /// waits for the process's last output waits. Returns the number [`Hub::wait_run`] takes.
    pub fn expect(&self) -> u64 {
        let mut inner = self.lock();
        inner.running = true;
        inner.runs
    }

    /// A process has started and `stdin` and `ending` are two handles on its stream: what was typed early goes in now,
    /// before anything typed later, on a thread of its own, because the process may not read it until its output is
    /// read (the caller's next step).
    fn begin(self: &Arc<Self>, stdin: Box<dyn Duplex>, ending: Box<dyn Duplex>) -> io::Result<()> {
        let input = Arc::new(Input(Mutex::new(stdin)));
        let (early, eof) = {
            let mut inner = self.my_turn();
            let early = std::mem::take(&mut inner.typed_early);
            let eof = std::mem::take(&mut inner.eof_early);
            inner.input = Some(Arc::clone(&input));
            inner.ending = Some(ending);
            inner.running = true;
            inner.typing = !early.is_empty() || eof;
            (early, eof)
        };
        self.changed.notify_all();
        if early.is_empty() && !eof {
            return Ok(());
        }
        let hub = Arc::clone(self);
        std::thread::Builder::new()
            .name("typed-early".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let mut stdin = input.lock();
                let _ = stdin.write_all(&early);
                if eof {
                    stdin.close_write();
                }
                drop(stdin);
                hub.typed();
            })
            .map(drop)
            .inspect_err(|_| self.typed())
    }

    /// The process's output has ended: everyone attached is let go.
    pub fn end(&self) {
        self.end_of(self.runs());
    }

    /// [`Hub::end`] for process number `run`, unless it has ended here already: the thread that carries its output may
    /// still wait for a client that does not read, and come back when the next process runs.
    pub fn end_of(&self, run: u64) {
        let mut inner = self.lock();
        if inner.runs != run {
            return;
        }
        let let_go = (std::mem::take(&mut inner.subscribers), inner.input.take());
        let ending = inner.ending.take();
        inner.typed_early = Vec::new();
        inner.eof_early = false;
        inner.running = false;
        inner.runs += 1;
        drop(inner);
        // First of all: the last handle on a stream may wait a second or two for the agent as it is dropped, and the
        // container's exit is not to wait with it.
        self.changed.notify_all();
        // Wakes a writer that still waits for the process to read.
        if let Some(ending) = ending {
            ending.close();
        }
        drop(let_go);
    }

    /// How many processes have ended on this hub; with [`Hub::wait_run`], how the engine waits for a process's
    /// last output before it calls the container exited.
    #[must_use]
    pub fn runs(&self) -> u64 {
        self.lock().runs
    }

    /// Waits until more than `run` processes have ended, or nothing is running, for at most `patience`; whether it is so.
    pub fn wait_run(&self, run: u64, patience: Duration) -> bool {
        let inner = self.lock();
        let waited = self
            .changed
            .wait_timeout_while(inner, patience, |i| i.running && i.runs <= run)
            .unwrap_or_else(PoisonError::into_inner);
        !waited.1.timed_out()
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
    hub: &Arc<Hub>,
) -> io::Result<()> {
    let run = hub.runs();
    let result = stream.split().and_then(|stdin| {
        hub.begin(stdin, stream.split()?)?;
        log.begin();
        if tty {
            pump_raw(stream, log, (hub, run))
        } else {
            pump_frames(stream, log, (hub, run))
        }
    });
    let finished = log.finish();
    hub.end_of(run);
    result.and(finished)
}

fn stamp() -> u64 {
    u64::try_from(now_nanos()).unwrap_or(u64::MAX)
}

fn pump_raw<F: Fs>(
    mut stream: Box<dyn Duplex>,
    log: &ContainerLog<F>,
    (hub, run): (&Hub, u64),
) -> io::Result<()> {
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let n = match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return Ok(()),
            Ok(n) => n,
        };
        let chunk = buffer.get(..n).unwrap_or_default();
        if !hub.publish(run, chunk) {
            return Ok(());
        }
        log.write(1, chunk, stamp())?;
    }
}

/// Docker's framing: `[stream, 0, 0, 0, length as u32 big-endian]` and then the bytes.
fn pump_frames<F: Fs>(
    mut stream: Box<dyn Duplex>,
    log: &ContainerLog<F>,
    (hub, run): (&Hub, u64),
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
            if !hub.publish(run, frame) {
                return Ok(());
            }
            log.write(kind, frame.get(8..).unwrap_or_default(), stamp())?;
            done += 8 + size;
        }
        buffer.drain(..done);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// A stream whose close takes a second, as one does that waits for the agent's last word.
    struct Slow;
    impl io::Read for Slow {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
    }
    impl io::Write for Slow {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Duplex for Slow {
        fn split(&self) -> io::Result<Box<dyn Duplex>> {
            Ok(Box::new(Slow))
        }
        fn close_write(&self) {}
        fn close(&self) {
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    #[test]
    fn whoever_waits_for_the_last_output_is_told_before_the_streams_are_closed() {
        let hub = Arc::new(Hub::default());
        let run = hub.expect();
        hub.begin(Box::new(Slow), Box::new(Slow)).unwrap();
        let ending = Arc::clone(&hub);
        let end = std::thread::spawn(move || ending.end());
        assert!(hub.wait_run(run, Duration::from_millis(500)));
        end.join().unwrap();
    }
}
