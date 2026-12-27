//! One container's process, as seen from the host: its output to the log and to whoever is attached, and its
//! standard input from whoever is attached.
//!
//! The engine holds the one stream connection the agent allows per process. A [`Hub`] outlives the process: a
//! client may attach before the container starts (`docker run` does), and what it types before the process
//! exists is kept for it.

use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use doze_fs::fs::Fs;

use crate::agent::Duplex;
use crate::logs::ContainerLog;
use crate::util::now_nanos;

mod client;

use client::Feed;
pub use client::Output;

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
    subscribers: Vec<(u64, Arc<Feed>)>,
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
    /// The running process has ended, and only the rest of its output is still on its way ([`Hub::ended`]).
    ended: bool,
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
    /// output ends when the process's does.
    #[must_use]
    pub fn subscribe(&self) -> Output {
        let (feed, output) = client::client();
        let mut inner = self.lock();
        if inner.ended {
            feed.take_all(true);
        }
        inner.next += 1;
        let id = inner.next;
        inner.subscribers.push((id, Arc::new(feed)));
        output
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
            .filter(|(_, feed)| !feed.put(&chunk))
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

    /// A process has been started and its stream is about to be carried ([`pump`]): from now until [`Hub::end`], whoever
    /// waits for the process's last output waits. Returns the process's number, which no other has: an exit is not
    /// recorded, and so no next process started, before the last one is over here.
    pub fn expect(&self) -> u64 {
        let mut inner = self.lock();
        inner.running = true;
        // Said of a process that this hub did not carry, it is not true of this one.
        if std::mem::take(&mut inner.ended) {
            for (_, feed) in &inner.subscribers {
                feed.take_all(false);
            }
        }
        inner.runs
    }

    /// Process number `run` has started and `stdin` and `ending` are two handles on its stream: what was typed early goes
    /// in now, before anything typed later, on a thread of its own, because the process may not read it until its output
    /// is read (the caller's next step).
    fn begin(
        self: &Arc<Self>,
        run: u64,
        stdin: Box<dyn Duplex>,
        ending: Box<dyn Duplex>,
    ) -> io::Result<()> {
        let input = Arc::new(Input(Mutex::new(stdin)));
        let (early, eof) = {
            let mut inner = self.my_turn();
            if inner.runs != run {
                return Err(io::Error::other("the process is over"));
            }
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

    /// Process number `run` has ended, and all of its output is in the connection to the agent: a client that does not
    /// read it holds back nothing any more, and finds it queued. What the thread that carries it still has to do takes a
    /// moment then, whoever reads.
    pub fn ended(&self, run: u64) {
        let mut inner = self.lock();
        if inner.runs == run {
            inner.ended = true;
            for (_, feed) in &inner.subscribers {
                feed.take_all(true);
            }
        }
    }

    /// [`Hub::end`] for process number `run`, unless it has ended here already: the thread that carries its output may
    /// come back when the next process runs.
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
        inner.ended = false;
        inner.runs += 1;
        drop(inner);
        // A copy of the list may be in use by one who waits for room.
        for (_, feed) in &let_go.0 {
            feed.end();
        }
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

/// Carries the stream of process number `run` ([`Hub::expect`]) until it ends: output to the log (cut into lines) and to
/// the attached, input from the attached. Runs on its own thread.
///
/// # Errors
/// The log's disk refuses; the stream is closed and the hub ended all the same.
pub fn pump<F: Fs>(
    stream: Box<dyn Duplex>,
    tty: bool,
    log: &ContainerLog<F>,
    hub: &Arc<Hub>,
    run: u64,
) -> io::Result<()> {
    let result = stream.split().and_then(|stdin| {
        hub.begin(run, stdin, stream.split()?)?;
        log.begin(run);
        if tty {
            pump_raw(stream, log, (hub, run))
        } else {
            pump_frames(stream, log, (hub, run))
        }
    });
    let finished = log.finish(run);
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
        log.write(run, 1, chunk, stamp())?;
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
            let bytes = frame.get(8..).unwrap_or_default();
            log.write(run, kind, bytes, stamp())?;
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
        hub.begin(run, Box::new(Slow), Box::new(Slow)).unwrap();
        let ending = Arc::clone(&hub);
        let end = std::thread::spawn(move || ending.end());
        assert!(hub.wait_run(run, Duration::from_millis(500)));
        end.join().unwrap();
    }

    /// An exit may be told of a process this hub never carried (one of an earlier daemon's, whose VM had gone). The next
    /// one is held back by a client that does not read, attached before or after it began: else its queue grows for ever.
    #[test]
    fn an_exit_before_a_process_began_does_not_open_the_queues_of_its_clients() {
        for early in [true, false] {
            let hub = Arc::new(Hub::default());
            let before = early.then(|| hub.subscribe());
            hub.ended(hub.runs());
            let run = hub.expect();
            let unread = before.unwrap_or_else(|| hub.subscribe());
            let printing = Arc::clone(&hub);
            let print = std::thread::spawn(move || {
                (0..=client::QUEUE).all(|_| printing.publish(run, b"more"))
            });
            std::thread::sleep(Duration::from_millis(100));
            assert!(!print.is_finished(), "attached before the start: {early}");
            drop(unread);
            crate::testkit::joined(print, "the process");
        }
    }

    /// A stream that gives one piece when it is told to, whatever was closed meanwhile.
    struct Late(std::sync::mpsc::Receiver<&'static [u8]>);
    impl io::Read for Late {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let piece = self.0.recv().unwrap_or_default();
            buffer[..piece.len()].copy_from_slice(piece);
            Ok(piece.len())
        }
    }
    impl io::Write for Late {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Duplex for Late {
        fn split(&self) -> io::Result<Box<dyn Duplex>> {
            Ok(Box::new(Slow))
        }
        fn close_write(&self) {}
        fn close(&self) {}
    }

    /// The thread of a run that was ended without it comes back when the next one runs: it does not end that one's log, and
    /// what it brings is in neither its log nor its clients.
    #[test]
    fn the_thread_of_a_run_that_is_over_leaves_the_next_one_alone() {
        let logs =
            crate::logs::Logs::open(doze_fs::sim::SimFs::new(), "/logs".as_ref(), 1 << 20).unwrap();
        let log = logs.of("c").unwrap();
        let hub = Arc::new(Hub::default());
        let (late, stream) = std::sync::mpsc::channel();
        let run = hub.expect();
        let (its_log, its_hub) = (Arc::clone(&log), Arc::clone(&hub));
        let old =
            std::thread::spawn(move || pump(Box::new(Late(stream)), true, &its_log, &its_hub, run));
        crate::testkit::eventually("its thread has begun", || log.is_live());
        log.finish(run).unwrap();
        hub.end_of(run);
        let next = hub.expect();
        assert_ne!(next, run);
        log.begin(next);
        let client = hub.subscribe();
        late.send(b"stale\n").unwrap();
        drop(late);
        let _ = crate::testkit::joined(old, "the old run's thread");
        assert!(log.is_live(), "the next run writes");
        log.write(next, 1, b"next\n", 1).unwrap();
        let (mut at, mut read) = (log.start(), Vec::new());
        log.read(&mut at, &mut read, 4096).unwrap();
        let lines: Vec<_> = crate::logs::records(&read).map(|r| r.data).collect();
        assert_eq!(lines, [b"next\n"]);
        let none = client.recv_timeout(Duration::from_millis(20));
        assert_eq!(none, Err(std::sync::mpsc::RecvTimeoutError::Timeout));
    }
}
