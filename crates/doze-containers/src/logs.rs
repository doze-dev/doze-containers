//! Containers' output, kept on the host: readable while the VM sleeps and after the container is gone.
//!
//! ```text
//! <logs>/<container id>/current    the newest records
//! <logs>/<container id>/previous   the segment before it, when there is one
//! ```
//!
//! A record is `[stream: 1 byte (1 stdout, 2 stderr, 3 the engine's own line, read as stderr)] [unix nanoseconds: 8 bytes BE] [length: 4 bytes BE] [bytes]`.
//! Output is cut into records at line ends, as Docker's json-file log is: a line is one record with its newline;
//! a line longer than [`MAX_RECORD`] is cut there; what is left without a newline when the process ends is a
//! record too. So `--tail` counts what Docker counts and `--timestamps` stamps what Docker stamps.
//!
//! The bound: when `current` passes half of it, `previous` is thrown away, `current` becomes `previous`, and a
//! new `current` begins. A container therefore never holds more than the bound, and always its newest half.
//! Nothing here is flushed to stable storage: a log line lost to a power cut is lost.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use doze_fs::fs::{Fs, FsFile};

mod all;

pub use all::Logs;

/// The longest record's payload: Docker's own limit for one log entry.
pub const MAX_RECORD: usize = 16 * 1024;
const HEADER: usize = 13;
/// The stream byte of a line the engine wrote ([`ContainerLog::say`]).
const OWN: u8 = 3;
/// Pending bytes are written to the file once there are this many, and whenever a reader asks.
const FLUSH_AT: usize = 256 * 1024;

/// Where a reader is: which segment (they are numbered as they are made) and how far into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Position {
    segment: u64,
    offset: u64,
}

struct Inner<F: Fs> {
    current: F::File,
    /// Bytes of `current` on disk.
    written: u64,
    /// Records not yet written to `current`.
    pending: Vec<u8>,
    /// The number of the `current` segment; `previous`, if any, is one less.
    segment: u64,
    has_previous: bool,
    /// Bytes without a newline yet, per stream (index 0: stdout, 1: stderr), and when their first byte came.
    partial: [(Vec<u8>, u64); 2],
    /// A process is writing; when false a follower has nothing more to wait for.
    live: bool,
    /// How many runs of the container are over: nothing more is taken from those (they are numbered from 0, as by
    /// `engine::hub`, while the engine lives).
    over: u64,
    /// How many times the followers were told to look ([`ContainerLog::nudge`]).
    nudges: u64,
}

/// One container's log.
pub struct ContainerLog<F: Fs> {
    fs: F,
    dir: PathBuf,
    half: u64,
    inner: Mutex<Inner<F>>,
    changed: Condvar,
}

impl<F: Fs> std::fmt::Debug for ContainerLog<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContainerLog")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

fn header(stream: u8, at_nanos: u64, len: usize) -> [u8; HEADER] {
    let size = u32::try_from(len).unwrap_or(u32::MAX).to_be_bytes();
    let [t0, t1, t2, t3, t4, t5, t6, t7] = at_nanos.to_be_bytes();
    let [s0, s1, s2, s3] = size;
    [stream, t0, t1, t2, t3, t4, t5, t6, t7, s0, s1, s2, s3]
}

impl<F: Fs> Inner<F> {
    fn record(&mut self, stream: u8, at_nanos: u64, data: &[u8]) {
        self.pending
            .extend_from_slice(&header(stream, at_nanos, data.len()));
        self.pending.extend_from_slice(data);
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.pending.is_empty() {
            self.current.write_all_at(&self.pending, self.written)?;
            self.written += self.pending.len() as u64;
            self.pending.clear();
        }
        Ok(())
    }
}

impl<F: Fs> ContainerLog<F> {
    pub(crate) fn open(fs: F, dir: &Path, bound: u64) -> io::Result<Self> {
        fs.create_dir_all(dir)?;
        let (current, _) = fs.open_or_create(&dir.join("current"))?;
        let written = current.size()?;
        let has_previous = fs.stat(&dir.join("previous")).is_ok();
        Ok(Self {
            fs,
            dir: dir.to_owned(),
            half: (bound / 2).max(1),
            inner: Mutex::new(Inner {
                current,
                written,
                pending: Vec::new(),
                segment: 1,
                has_previous,
                partial: [(Vec::new(), 0), (Vec::new(), 0)],
                live: false,
                over: 0,
                nudges: 0,
            }),
            changed: Condvar::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner<F>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a process is writing.
    #[cfg(test)]
    pub(crate) fn is_live(&self) -> bool {
        self.lock().live
    }

    /// The process of run number `run` starts writing: followers wait for it. Nothing if that run is over
    /// ([`ContainerLog::finish`]).
    pub fn begin(&self, run: u64) {
        let mut inner = self.lock();
        if run < inner.over {
            return;
        }
        inner.live = true;
        drop(inner);
        self.changed.notify_all();
    }

    /// Takes output of run number `run` from `stream` (1 stdout, 2 stderr), cutting it into records at line ends. What
    /// comes after the run was finished is not taken: it would stand among the next run's lines.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn write(&self, run: u64, stream: u8, mut bytes: &[u8], at_nanos: u64) -> io::Result<()> {
        let mut inner = self.lock();
        if run < inner.over {
            return Ok(());
        }
        let slot = usize::from(stream == 2);
        while !bytes.is_empty() {
            let Some(place) = inner.partial.get_mut(slot) else {
                return Ok(());
            };
            let mut held = std::mem::take(place);
            if held.0.is_empty() {
                held.1 = at_nanos;
            }
            let room = MAX_RECORD - held.0.len();
            let window = bytes.get(..room.min(bytes.len())).unwrap_or(bytes);
            let (take, whole) = match window.iter().position(|b| *b == b'\n') {
                Some(at) => (at + 1, true),
                None => (window.len(), window.len() == room),
            };
            let (head, rest) = bytes.split_at(take);
            bytes = rest;
            if whole && held.0.is_empty() {
                inner.record(stream, at_nanos, head);
            } else {
                held.0.extend_from_slice(head);
                if whole {
                    inner.record(stream, held.1, &held.0);
                    held.0.clear();
                }
            }
            if let Some(place) = inner.partial.get_mut(slot) {
                *place = held;
            }
        }
        if inner.pending.len() >= FLUSH_AT {
            inner.flush()?;
            self.rotate_if_full(&mut inner)?;
        }
        drop(inner);
        self.changed.notify_all();
        Ok(())
    }

    /// A line of the engine's own, a record by itself whatever the program has left unfinished: readers have it as
    /// standard error, and it says it is not the program's ([`Record::own`]).
    pub fn say(&self, line: &str, at_nanos: u64) {
        self.lock().record(OWN, at_nanos, line.as_bytes());
        self.changed.notify_all();
    }

    fn rotate_if_full(&self, inner: &mut Inner<F>) -> io::Result<()> {
        if inner.written < self.half {
            return Ok(());
        }
        self.fs
            .rename(&self.dir.join("current"), &self.dir.join("previous"))?;
        let (current, _) = self.fs.open_or_create(&self.dir.join("current"))?;
        inner.current = current;
        inner.written = 0;
        inner.segment += 1;
        inner.has_previous = true;
        Ok(())
    }

    /// Run number `run` is over: what its process left without a newline becomes records, and followers stop waiting.
    /// Nothing if it was finished before: a later run may write by now.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn finish(&self, run: u64) -> io::Result<()> {
        let mut inner = self.lock();
        if run < inner.over {
            return Ok(());
        }
        inner.over = run + 1;
        for (slot, stream) in [(0usize, 1u8), (1, 2)] {
            let held = inner
                .partial
                .get_mut(slot)
                .map(std::mem::take)
                .unwrap_or_default();
            if !held.0.is_empty() {
                inner.record(stream, held.1, &held.0);
            }
        }
        inner.live = false;
        let flushed = inner.flush();
        drop(inner);
        self.changed.notify_all();
        flushed
    }

    /// The position of the oldest record still kept.
    #[must_use]
    pub fn start(&self) -> Position {
        let inner = self.lock();
        Position {
            segment: inner.segment - u64::from(inner.has_previous),
            offset: 0,
        }
    }

    /// The position after the newest record.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn end(&self) -> io::Result<Position> {
        let mut inner = self.lock();
        inner.flush()?;
        Ok(Position {
            segment: inner.segment,
            offset: inner.written,
        })
    }

    /// The position `count` records before the end: where `--tail` starts.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn tail(&self, count: u64) -> io::Result<Position> {
        let keep = usize::try_from(count).unwrap_or(usize::MAX);
        let mut ring = std::collections::VecDeque::new();
        let mut position = self.start();
        let mut buffer = Vec::new();
        if keep == 0 {
            loop {
                self.read(&mut position, &mut buffer, 4 << 20)?;
                if buffer.is_empty() {
                    return Ok(position);
                }
            }
        }
        loop {
            let before = position;
            self.read(&mut position, &mut buffer, 1 << 20)?;
            if buffer.is_empty() {
                return Ok(ring.front().copied().unwrap_or(position));
            }
            // `read` may have moved to the next segment before reading: the records begin at the end less
            // their own length.
            let mut at = Position {
                segment: position.segment,
                offset: position.offset - buffer.len() as u64,
            };
            let _ = before;
            for record in records(&buffer) {
                if ring.len() == keep {
                    ring.pop_front();
                }
                ring.push_back(at);
                at.offset += (HEADER + record.data.len()) as u64;
            }
        }
    }

    /// Reads whole records from `position` into `out` (which is emptied first), at most about `max` bytes of
    /// them, and moves `position` past them. Nothing read means the reader has everything there is right now.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn read(&self, position: &mut Position, out: &mut Vec<u8>, max: usize) -> io::Result<()> {
        out.clear();
        let mut inner = self.lock();
        inner.flush()?;
        let oldest = inner.segment - u64::from(inner.has_previous);
        if position.segment < oldest {
            *position = Position {
                segment: oldest,
                offset: 0,
            };
        }
        loop {
            let is_current = position.segment == inner.segment;
            let (file, len) = if is_current {
                (None, inner.written)
            } else {
                let file = self.fs.open_existing(&self.dir.join("previous"))?;
                let len = file.size()?;
                (Some(file), len)
            };
            let file = file.as_ref().unwrap_or(&inner.current);
            read_records(file, position, len, out, max)?;
            if !out.is_empty() || is_current {
                return Ok(());
            }
            *position = Position {
                segment: position.segment + 1,
                offset: 0,
            };
        }
    }

    /// Waits until there may be more to read after an empty [`ContainerLog::read`], for at most `patience`. `false`
    /// means the process has ended and everything was read: a follower is done.
    #[must_use]
    pub fn wait(&self, position: Position, patience: Duration) -> bool {
        let inner = self.lock();
        let has_more = |i: &Inner<F>| {
            i.segment != position.segment || i.written + i.pending.len() as u64 > position.offset
        };
        if has_more(&inner) {
            return true;
        }
        if !inner.live {
            return false;
        }
        let (inner, _) = self
            .changed
            .wait_timeout_while(inner, patience, |i| i.live && !has_more(i))
            .unwrap_or_else(PoisonError::into_inner);
        inner.live || has_more(&inner)
    }

    /// Waits until a process writes to the log again ([`ContainerLog::begin`]) or somebody says to look
    /// ([`ContainerLog::nudge`]) after `nudges` was read, for at most `patience`: a follower of a container that
    /// sleeps waits here.
    pub fn wait_begun(&self, nudges: u64, patience: Duration) {
        let inner = self.lock();
        let _ = self
            .changed
            .wait_timeout_while(inner, patience, |i| !i.live && i.nudges == nudges)
            .unwrap_or_else(PoisonError::into_inner);
    }

    /// How many times the followers were told to look, for [`ContainerLog::wait_begun`].
    #[must_use]
    pub fn nudges(&self) -> u64 {
        self.lock().nudges
    }

    /// Tells the followers that wait for a process to look now: their container has ended while it slept, or
    /// a client of theirs has left.
    pub fn nudge(&self) {
        let mut inner = self.lock();
        inner.nudges = inner.nudges.wrapping_add(1);
        drop(inner);
        self.changed.notify_all();
    }

    /// Bytes this log holds on disk.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        let inner = self.lock();
        let previous = if inner.has_previous {
            self.fs
                .stat(&self.dir.join("previous"))
                .map_or(0, |s| s.bytes)
        } else {
            0
        };
        inner.written + inner.pending.len() as u64 + previous
    }
}

/// Reads whole records of `file` (which holds `len` bytes) from `position` into `out`.
fn read_records<T: FsFile>(
    file: &T,
    position: &mut Position,
    len: u64,
    out: &mut Vec<u8>,
    max: usize,
) -> io::Result<()> {
    let want = usize::try_from(
        (len.saturating_sub(position.offset)).min(max as u64 + (MAX_RECORD + HEADER) as u64),
    )
    .unwrap_or(max);
    out.resize(want, 0);
    let mut filled = 0;
    while filled < want {
        let got = file.read_at(
            out.get_mut(filled..).unwrap_or_default(),
            position.offset + filled as u64,
        )?;
        if got == 0 {
            break;
        }
        filled += got;
    }
    let mut whole = 0;
    while let Some(&[_, _, _, _, _, _, _, _, _, a, b, c, d]) = out.get(whole..whole + HEADER) {
        let size = u32::from_be_bytes([a, b, c, d]) as usize;
        if whole + HEADER + size > filled {
            break;
        }
        whole += HEADER + size;
    }
    out.truncate(whole);
    position.offset += whole as u64;
    Ok(())
}

/// One record of a buffer [`ContainerLog::read`] filled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record<'a> {
    /// 1 for standard output, 2 for standard error.
    pub stream: u8,
    /// The engine wrote it, not the program.
    pub own: bool,
    /// When it was written: nanoseconds since the Unix epoch.
    pub at_nanos: u64,
    /// Its bytes: a line with its newline, or a piece of one.
    pub data: &'a [u8],
}

/// The records in a buffer of whole records, in order.
pub fn records(mut buffer: &[u8]) -> impl Iterator<Item = Record<'_>> {
    std::iter::from_fn(move || {
        let &[stream, t0, t1, t2, t3, t4, t5, t6, t7, a, b, c, d] = buffer.get(..HEADER)? else {
            return None;
        };
        let size = u32::from_be_bytes([a, b, c, d]) as usize;
        let at_nanos = u64::from_be_bytes([t0, t1, t2, t3, t4, t5, t6, t7]);
        let data = buffer.get(HEADER..HEADER + size)?;
        buffer = buffer.get(HEADER + size..)?;
        Some(Record {
            stream: if stream == OWN { 2 } else { stream },
            own: stream == OWN,
            at_nanos,
            data,
        })
    })
}
