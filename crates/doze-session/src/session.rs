//! One side of a session: reads, writes, the two ends, and the window between them.

use std::collections::VecDeque;
use std::io;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use doze_containers_proto::frames::header;

use crate::incoming::{Incoming, Item, bad, mark};
use crate::wire::Wire;
use crate::{Room, WINDOW};

/// The most sent in one frame (under `frames::MAX_FRAME`).
const CHUNK: usize = 256 * 1024;
/// The most we have on the way, whatever the other side says it took.
const MOST: usize = WINDOW as usize;
/// A frame's header, which counts against the window as its payload does.
const HEAD: usize = 4;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Default)]
struct State {
    /// What we may send before the other side takes some.
    room: usize,
    /// What the other side may have on its way here.
    take: usize,
    /// Payload read before our reader asked for it: at most `take` of it.
    held: VecDeque<u8>,
    /// Everything sent and everything come, frame headers counted.
    sent: usize,
    came: usize,
    /// How much each way is worth a word about it (see [`Framed::finish`]).
    worth_sent: usize,
    worth_came: usize,
    /// Bytes our reader took that the other side has not been told of.
    owed: usize,
    /// Somebody is reading the connection.
    reading: bool,
    sent_end: bool,
    far_ended: bool,
    far_done: bool,
    /// Something failed or was cut short: the connection carries no other session.
    broken: bool,
}

impl State {
    /// Whether what our reader took is worth a word to the other side.
    fn due(&self, windowed: bool) -> bool {
        windowed && !self.far_ended && self.owed >= worth(self.take)
    }
}

/// One side of a session on `wire`, after its opening line. One thread may read while another writes; a thread that
/// does both in turn is served too, because a write that has to wait for room reads the connection itself.
///
/// Without a window (`None`: the other side is from before them) the frames are the same and nothing is held back.
#[derive(Debug)]
pub struct Framed<W: Wire> {
    wire: W,
    windowed: bool,
    state: Mutex<State>,
    /// The state changed in a way somebody may wait for.
    changed: Condvar,
    /// The parser: used only by whoever set `State::reading`.
    incoming: Mutex<Incoming>,
    /// Held while one frame or word is written, so that two never mix; in it, what goes before the next one.
    writing: Mutex<Vec<u8>>,
}

impl<W: Wire> Framed<W> {
    /// A session; `first` is what was read of it with the opening line.
    pub fn new(wire: W, first: &[u8], room: Option<Room>) -> Self {
        let bytes = |n: u32| usize::try_from(n).unwrap_or(usize::MAX);
        Self {
            wire,
            windowed: room.is_some(),
            state: Mutex::new(State {
                room: room.map_or(0, |r| bytes(r.send)),
                take: room.map_or(0, |r| bytes(r.take)),
                worth_sent: room.map_or(0, |r| worth(bytes(r.send))),
                worth_came: room.map_or(0, |r| worth(bytes(r.take))),
                ..State::default()
            }),
            changed: Condvar::new(),
            incoming: Mutex::new(Incoming::new(first)),
            writing: Mutex::new(Vec::new()),
        }
    }

    /// `payload` bytes went as a frame in the same write as the opening line: they count against the window.
    #[must_use]
    pub fn having_sent(self, payload: usize) -> Self {
        if payload > 0 {
            let mut state = lock(&self.state);
            state.room = state.room.saturating_sub(HEAD + payload);
            state.sent += HEAD + payload;
        }
        self
    }

    /// The other side says something of its own before its first frame: [`Framed::answer`] must be called to read it, and
    /// until then nobody else reads the connection.
    #[must_use]
    pub fn awaiting_answer(self) -> Self {
        lock(&self.state).reading = true;
        self
    }

    /// Waits for the other side's answer to the opening line: `None` if it is the byte `ok`, after which its frames come;
    /// otherwise the line it wrote instead (at most 4 KiB of it), and the session is over.
    ///
    /// # Errors
    /// The connection failed or ended first.
    pub fn answer(&self, ok: u8) -> io::Result<Option<Vec<u8>>> {
        let answer = answer_from(&mut lock(&self.incoming), ok, |space| self.wire.read(space));
        let mut state = lock(&self.state);
        state.reading = false;
        state.broken |= !matches!(answer, Ok(None));
        drop(state);
        self.changed.notify_all();
        answer
    }

    /// Sends `bytes`, which are no frame, in one write with whatever is sent next.
    pub fn before_next(&self, bytes: &[u8]) {
        lock(&self.writing).extend_from_slice(bytes);
    }

    /// Writes a frame's header (or a word) and its payload, after what was to go before them.
    fn put(&self, before: &mut Vec<u8>, head: [u8; HEAD], payload: &[u8]) -> io::Result<()> {
        let wrote = if before.is_empty() {
            self.wire.write_two(&head, payload)
        } else {
            before.extend_from_slice(&head);
            self.wire.write_two(before, payload)
        };
        before.clear();
        wrote.map_err(|e| self.broke(e))
    }

    /// The connection.
    pub fn wire(&self) -> &W {
        &self.wire
    }

    /// Whether the other side's end has been read.
    pub fn far_ended(&self) -> bool {
        lock(&self.state).far_ended
    }

    /// Whether [`Framed::finish`] has nothing to wait for: the other side has ended and owes no last word, and what we
    /// still write has room. Never without a window.
    pub fn settled(&self) -> bool {
        let state = lock(&self.state);
        let owes = state.sent >= state.worth_sent && !state.far_done;
        self.windowed && state.far_ended && !owes
    }

    /// Whether the session failed or was cut short.
    pub fn broken(&self) -> bool {
        lock(&self.state).broken
    }

    /// Cuts the session short: whoever reads or writes it is woken with an error, and the connection is of no more use.
    pub fn cut(&self) {
        lock(&self.state).broken = true;
        self.wire.close();
        self.changed.notify_all();
    }

    fn broke(&self, e: io::Error) -> io::Error {
        lock(&self.state).broken = true;
        self.changed.notify_all();
        e
    }

    /// The other side's bytes; 0 at its end (and after). It is told of the room this makes, which may wait for the connection
    /// to take the word.
    ///
    /// # Errors
    /// The connection failed or ended inside the session, or what came is not a session's.
    pub fn read(&self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.read_untold(out)?;
        self.tell();
        Ok(n)
    }

    /// [`Framed::read`] without telling the other side: for a reader that must not wait while nobody else reads. It calls
    /// [`Framed::tell_at_once`] next, or [`Framed::tell`].
    ///
    /// # Errors
    /// As [`Framed::read`].
    pub fn read_untold(&self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            let mut state = lock(&self.state);
            if !state.held.is_empty() {
                let n = give(&mut state.held, out);
                state.owed += n;
                return Ok(n);
            }
            if state.far_ended {
                return Ok(0);
            }
            if state.reading {
                drop(self.wait(state));
                continue;
            }
            let n = self.arrive(state, Some(out))?;
            if n > 0 {
                lock(&self.state).owed += n;
                return Ok(n);
            }
        }
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.changed
            .wait(state)
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the connection, which nobody else does (`state` says so and is let go meanwhile), until there is something
    /// to tell: payload into `out`, whose length is the answer; or, with no `out`, one thing of any kind (payload is held).
    fn arrive(
        &self,
        mut state: MutexGuard<'_, State>,
        out: Option<&mut [u8]>,
    ) -> io::Result<usize> {
        state.reading = true;
        drop(state);
        let got = {
            let mut incoming = lock(&self.incoming);
            match out {
                Some(out) => self.payload_into(&mut incoming, out),
                None => self.one(&mut incoming).map(|()| 0),
            }
        };
        let mut state = lock(&self.state);
        state.reading = false;
        state.broken |= got.is_err();
        drop(state);
        self.changed.notify_all();
        got
    }

    /// Payload into `out`: waits for the first of it, then takes what is there already. 0 at the other side's end.
    fn payload_into(&self, incoming: &mut Incoming, out: &mut [u8]) -> io::Result<usize> {
        let mut got = 0;
        loop {
            let space = out.get_mut(got..).unwrap_or_default();
            let want = incoming.left.min(space.len());
            if want > 0 {
                let ahead = incoming.ahead();
                let n = if !ahead.is_empty() {
                    let n = want.min(ahead.len());
                    copy(space, ahead, n)
                } else if got > 0 {
                    return Ok(got);
                } else {
                    let into = space.get_mut(..want).unwrap_or_default();
                    match self.wire.read(into)? {
                        0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                        n => n,
                    }
                };
                incoming.gave(n);
                got += n;
                continue;
            }
            if space.is_empty() {
                return Ok(got);
            }
            match incoming.item(self.windowed)? {
                Some(item) => {
                    if self.noted(item)? {
                        return Ok(got);
                    }
                }
                None if got > 0 => return Ok(got),
                None => incoming.fill(|space| self.wire.read(space))?,
            }
        }
    }

    /// One thing of any kind, for a writer that waits for room or the session's end: payload is held for the reader.
    fn one(&self, incoming: &mut Incoming) -> io::Result<()> {
        loop {
            if incoming.left > 0 && !incoming.ahead().is_empty() {
                let n = incoming.left.min(incoming.ahead().len());
                let mut state = lock(&self.state);
                if state.held.len() + n > state.take {
                    return Err(bad("more on a session than its window".to_owned()));
                }
                state
                    .held
                    .extend(incoming.ahead().get(..n).unwrap_or_default());
                drop(state);
                incoming.gave(n);
                return Ok(());
            }
            if incoming.left == 0
                && let Some(item) = incoming.item(self.windowed)?
            {
                self.noted(item)?;
                return Ok(());
            }
            incoming.fill(|space| self.wire.read(space))?;
        }
    }

    /// Takes note of a word; whether it was the other side's end.
    fn noted(&self, item: Item) -> io::Result<bool> {
        let mut state = lock(&self.state);
        match item {
            Item::Frame(_) if state.far_ended => {
                return Err(bad("a frame after a session's end".to_owned()));
            }
            Item::Frame(len) => {
                state.owed += HEAD;
                state.came = state.came.saturating_add(HEAD + len);
            }
            Item::End => state.far_ended = true,
            Item::Took(bytes) => {
                // Never more than a window, whatever the other side says.
                state.room = state.room.saturating_add(bytes).min(MOST);
                drop(state);
                self.changed.notify_all();
                return Ok(false);
            }
            Item::Done => state.far_done = true,
        }
        Ok(item == Item::End)
    }

    /// Tells the other side what our reader took, once it is worth a word. Not after its end, when it needs no room any
    /// more. A word that cannot be written breaks the session for the next one, not for what is left to read.
    pub fn tell(&self) {
        let owed = self.due();
        if owed > 0 {
            let _ = self.put(&mut lock(&self.writing), mark(owed), &[]);
        }
    }

    /// [`Framed::tell`] if it need not wait: nobody else writes, and the connection `takes` a few bytes now. `false` if it
    /// would wait. The reader must then see to it that somebody else reads before it calls [`Framed::tell`]: our writer may
    /// be waiting for the connection, and the connection for a read.
    pub fn tell_at_once(&self, takes: impl FnOnce(&W) -> bool) -> bool {
        // Only the reader makes more due, so what is not due now is not due below.
        if !lock(&self.state).due(self.windowed) {
            return true;
        }
        let Ok(mut before) = self.writing.try_lock() else {
            return false;
        };
        if !takes(&self.wire) {
            return false;
        }
        let owed = self.due();
        if owed > 0 {
            let _ = self.put(&mut before, mark(owed), &[]);
        }
        true
    }

    /// What the other side is to be told of now, noted as told; or 0.
    fn due(&self) -> usize {
        let mut state = lock(&self.state);
        if state.due(self.windowed) {
            std::mem::take(&mut state.owed)
        } else {
            0
        }
    }

    /// Lets the other side have `take` bytes on their way here, if it was fewer. For whoever keeps reading
    /// ([`Framed::read_ahead`]): what the connection itself does not hold must be read whether or not somebody wants it yet.
    /// Not before a quarter of the first window came: until then the other side expects no word. The next [`Framed::tell`]
    /// says it.
    pub fn widen(&self, take: u32) {
        let mut state = lock(&self.state);
        let take = usize::try_from(take).unwrap_or(usize::MAX);
        let more = take.saturating_sub(state.take);
        if self.windowed && state.came >= state.worth_came {
            state.take += more;
            state.owed += more;
        }
    }

    /// Reads what comes and holds it (never more than the window) until the other side's end, so that the connection is
    /// never left full by a reader that is slow. For a thread of its own.
    pub fn read_ahead(&self) {
        loop {
            let state = lock(&self.state);
            if state.far_ended || state.broken || !self.windowed {
                return;
            }
            if state.reading {
                drop(self.wait(state));
            } else if self.arrive(state, None).is_err() {
                return;
            }
        }
    }

    /// Room for some of `want` bytes and their header: how many. Waits for it, reading the connection if nobody does.
    fn room_for(&self, want: usize) -> io::Result<usize> {
        let want = want.min(CHUNK);
        let mut state = lock(&self.state);
        loop {
            if state.sent_end || (self.windowed && state.broken) {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            if !self.windowed {
                return Ok(want);
            }
            if state.room > HEAD {
                let n = want.min(state.room - HEAD);
                state.room -= n + HEAD;
                state.sent = state.sent.saturating_add(n + HEAD);
                return Ok(n);
            }
            if state.reading {
                state = self.wait(state);
                continue;
            }
            self.arrive(state, None)?;
            state = lock(&self.state);
        }
    }

    /// How many bytes a write would send without waiting for room, once there is some; for a session that another thread
    /// reads to its end. `still` is asked every `look` meanwhile: `None` once it says no, or the session is over. After the
    /// other side's end nobody may be reading: then, and without a window, the write itself waits.
    pub fn room(&self, look: Duration, still: &dyn Fn() -> bool) -> Option<usize> {
        let mut state = lock(&self.state);
        loop {
            if state.sent_end || state.broken {
                return None;
            }
            if !self.windowed || state.far_ended {
                return Some(usize::MAX);
            }
            if state.room > HEAD {
                return Some(state.room - HEAD);
            }
            let (waited, out) = self
                .changed
                .wait_timeout(state, look)
                .unwrap_or_else(PoisonError::into_inner);
            state = waited;
            if out.timed_out() {
                drop(state);
                if !still() {
                    return None;
                }
                state = lock(&self.state);
            }
        }
    }

    /// Writes all of `bytes`, as the other side has room for them.
    ///
    /// # Errors
    /// Our end was written already, or the connection failed.
    pub fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        let mut rest = bytes;
        while !rest.is_empty() {
            let n = self.room_for(rest.len())?;
            let (piece, after) = rest.split_at(n);
            let mut before = lock(&self.writing);
            if lock(&self.state).sent_end {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            self.put(&mut before, header(u32::try_from(n).unwrap_or(0)), piece)?;
            rest = after;
        }
        Ok(())
    }

    /// [`Framed::write_all`] and [`Framed::close_write`], in one write if there is room and `bytes` are few: most answers
    /// to a request are.
    ///
    /// # Errors
    /// As [`Framed::write_all`].
    pub fn write_last(&self, bytes: &[u8]) -> io::Result<()> {
        const FEW: usize = 16 * 1024;
        if bytes.is_empty() || bytes.len() > FEW {
            self.write_all(bytes)?;
            self.close_write();
            return Ok(());
        }
        let n = self.room_for(bytes.len())?;
        let (now, later) = bytes.split_at(n);
        if !later.is_empty() {
            let head = header(u32::try_from(n).unwrap_or(0));
            self.put(&mut lock(&self.writing), head, now)?;
            self.write_all(later)?;
            self.close_write();
            return Ok(());
        }
        let mut both = Vec::with_capacity(n + HEAD);
        both.extend_from_slice(now);
        both.extend_from_slice(&header(0));
        let mut before = lock(&self.writing);
        if std::mem::replace(&mut lock(&self.state).sent_end, true) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.put(&mut before, header(u32::try_from(n).unwrap_or(0)), &both)
    }

    /// Our end, once: the other side reads the end of the stream.
    pub fn close_write(&self) {
        let mut before = lock(&self.writing);
        if !std::mem::replace(&mut lock(&self.state).sent_end, true) {
            let _ = self.put(&mut before, header(0), &[]);
            // A writer that waits for room has nothing to wait for.
            self.changed.notify_all();
        }
    }

    /// Ends the session: our end if it was not written, what still comes read and dropped to the other side's end, and
    /// (with a window) a last word, so that no word about the window is left for the next session. A side says it only if
    /// it was sent enough for a word before it, which both sides know from the bytes: a short request has none. What was read
    /// past the session, if the session ended whole (the connection carries the next session's line); `None` if not, and the
    /// connection is then closed.
    pub fn finish(&self) -> Option<Vec<u8>> {
        self.close_write();
        let mut sink = vec![0u8; CHUNK];
        while self.read(&mut sink).is_ok_and(|n| n > 0) {}
        if self.windowed && !self.broken() {
            let (ours, theirs) = {
                let state = lock(&self.state);
                (
                    state.came >= state.worth_came,
                    state.sent >= state.worth_sent,
                )
            };
            if ours {
                let _ = self.put(&mut lock(&self.writing), mark(0), &[]);
            }
            loop {
                let state = lock(&self.state);
                if !theirs || state.far_done || state.broken {
                    break;
                }
                if state.reading {
                    drop(self.wait(state));
                } else if self.arrive(state, None).is_err() {
                    break;
                }
            }
        }
        if self.broken() || !self.far_ended() {
            self.wire.close();
            return None;
        }
        Some(std::mem::take(&mut *lock(&self.incoming)).into_rest())
    }
}

/// How many bytes taken of a window of `take` are worth telling the other side.
fn worth(take: usize) -> usize {
    take / 4
}

/// [`Framed::answer`]'s reading of the connection.
fn answer_from(
    incoming: &mut Incoming,
    ok: u8,
    mut read: impl FnMut(&mut [u8]) -> io::Result<usize>,
) -> io::Result<Option<Vec<u8>>> {
    const LINE: usize = 4096;
    if incoming.ahead().is_empty() {
        incoming.fill(&mut read)?;
    }
    if incoming.ahead().first() == Some(&ok) {
        incoming.pass(1);
        return Ok(None);
    }
    while !incoming.ahead().contains(&b'\n') && incoming.ahead().len() < LINE {
        if incoming.fill(&mut read).is_err() {
            break;
        }
    }
    let said = incoming.ahead();
    let end = said.iter().position(|b| *b == b'\n').unwrap_or(said.len());
    Ok(Some(said.get(..end.min(LINE)).unwrap_or_default().to_vec()))
}

/// Copies the first `n` of `from` into `to`; `n`.
fn copy(to: &mut [u8], from: &[u8], n: usize) -> usize {
    if let (Some(to), Some(from)) = (to.get_mut(..n), from.get(..n)) {
        to.copy_from_slice(from);
    }
    n
}

/// Moves what fits of `held` into `out`; how much.
fn give(held: &mut VecDeque<u8>, out: &mut [u8]) -> usize {
    let (front, _) = held.as_slices();
    let n = front.len().min(out.len());
    copy(out, front, n);
    held.drain(..n);
    if held.is_empty() {
        *held = VecDeque::new();
    }
    n
}
