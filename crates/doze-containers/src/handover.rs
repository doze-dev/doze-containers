//! vsock connections to the guest that the VMM helper makes and hands over whole (its `vsock.sock`): the
//! helper's part ends with the hand-over, so the bytes go between this process and the VM with no copy in
//! between, and no request to the agent is made per connection.
//!
//! A few are kept made in advance, so that taking one costs nothing on a connection's path, and a connection
//! whose session ended whole is given back and used again: making one costs the helper and the VM's process
//! about 0.3 ms of CPU, which at thousands of connections a second is most of their work. The helper makes them
//! as fast as it is asked (measured: 26,800 a second with 32 asked for at once; 9,700 one at a time). Each idle
//! one is a thread of the agent waiting for its next line.

use std::io::{IoSliceMut, Write};
use std::mem::MaybeUninit;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use doze_session::unix::{end, read, wait};
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, recvmsg};

/// Fewer idle (and asked for) than this, and as many again are asked for.
pub(crate) const LOW: usize = 8;
/// More idle than this, and one given back is closed instead.
const MOST_IDLE: usize = 64;
/// Failed hand-overs in a row, with none ever made, after which the port is taken for absent (the agent is not
/// listening: it failed, or the VM is going), so that a caller does not wait out its whole patience each time.
const NEVER_MADE: u32 = 8;

#[derive(Debug, Default)]
struct State {
    /// Made and not taken, each with its number.
    idle: Vec<(Arc<UnixStream>, u64)>,
    /// Asked of the helper and not answered yet.
    asked: usize,
    made: u64,
    failed_in_a_row: u32,
    /// The helper's socket ended, or the port is not there.
    gone: bool,
}

#[derive(Debug)]
struct Shared {
    state: Mutex<State>,
    ready: Condvar,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The connections to one vsock port of the guest, made by the helper.
pub struct Handover {
    shared: Arc<Shared>,
    requests: Arc<Mutex<UnixStream>>,
    port: u32,
}

/// A connection the helper handed over, for one session. Dropped, it is closed and the helper is told that it
/// may close its own object of the connection (closing that while the connection is in use breaks it now and
/// then); given back, it waits for the next session.
#[derive(Debug)]
pub struct Handed {
    stream: Option<Arc<UnixStream>>,
    number: u64,
    shared: Arc<Shared>,
    requests: Arc<Mutex<UnixStream>>,
}

impl Handed {
    /// The connection's socket.
    ///
    /// # Panics
    /// Never: the socket is taken out only by `give_back` and `drop`, which consume the value.
    #[must_use]
    #[allow(clippy::expect_used)] // WHY: an invariant of the type, stated above
    pub fn stream(&self) -> &UnixStream {
        self.stream
            .as_ref()
            .expect("a handed connection has its socket")
    }

    /// The connection's socket for another holder, which may end it while this one reads: no descriptor more.
    ///
    /// # Panics
    /// Never, as [`Handed::stream`].
    #[must_use]
    #[allow(clippy::expect_used)] // WHY: an invariant of the type, stated there
    pub fn shared(&self) -> Arc<UnixStream> {
        let stream = self.stream.as_ref();
        Arc::clone(stream.expect("a handed connection has its socket"))
    }

    /// The session ended whole (both end frames): the connection waits for the next one, unless enough wait.
    pub fn give_back(mut self) {
        let mut state = self.shared.lock();
        if state.idle.len() < MOST_IDLE
            && !state.gone
            && let Some(stream) = self.stream.take()
        {
            state.idle.push((stream, self.number));
            drop(state);
            self.shared.ready.notify_one();
        }
    }
}

impl Drop for Handed {
    fn drop(&mut self) {
        if let Some(stream) = self.stream.take() {
            drop(stream);
            done_with(
                &self.requests.lock().unwrap_or_else(PoisonError::into_inner),
                self.number,
            );
        }
    }
}

impl std::fmt::Debug for Handover {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handover")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

/// One answer of the helper.
enum Answer {
    /// A connection, and its number.
    Made(UnixStream, u64),
    /// It made the connection of this number, and this process had no descriptor left to take it.
    Lost(u64),
    /// It could not make one.
    Failed,
}

/// How long to wait after this process had no descriptor left.
const NO_DESCRIPTOR: Duration = Duration::from_millis(50);

/// Whether `recvmsg` failed because this process had no descriptor left. On macOS the descriptor that came is
/// gone then, and the answer's bytes are still there to be read. A full table is reported there as a message too
/// long or as too many files, by where the kernel notices it; the buffer has room for the one descriptor that an
/// answer carries, so the first has no other cause here.
fn no_descriptor(e: rustix::io::Errno) -> bool {
    use rustix::io::Errno;
    matches!(e, Errno::MFILE | Errno::NFILE | Errno::MSGSIZE)
}

/// The helper's next answer; `None` at the end of its socket. The descriptor comes with the answer's first byte.
fn answer(socket: &UnixStream) -> Option<Answer> {
    let mut byte = [0u8; 1];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let got = loop {
        // Asleep here and not in `recvmsg`, for the reason `doze_session::unix` gives.
        wait(socket, None).ok()?;
        match recvmsg(
            socket,
            &mut [IoSliceMut::new(&mut byte)],
            &mut control,
            RecvFlags::empty(),
        ) {
            Err(rustix::io::Errno::INTR) => {}
            Err(e) if no_descriptor(e) => std::thread::sleep(NO_DESCRIPTOR),
            Err(_) => return None,
            Ok(got) => break got,
        }
    };
    if got.bytes == 0 {
        return None;
    }
    let mut handed = None;
    for message in control.drain() {
        if let RecvAncillaryMessage::ScmRights(fds) = message {
            for fd in fds {
                handed.get_or_insert(UnixStream::from(fd));
            }
        }
    }
    if byte != *b"k" {
        return Some(Answer::Failed);
    }
    let mut number = [0u8; 8];
    let mut at = 0;
    while let Some(rest) = number.get_mut(at..).filter(|rest| !rest.is_empty()) {
        match read(socket, rest) {
            Ok(0) | Err(_) => return None,
            Ok(n) => at += n,
        }
    }
    let number = u64::from_be_bytes(number);
    Some(handed.map_or(Answer::Lost(number), |c| Answer::Made(c, number)))
}

/// Tells the helper that it may close its object of a connection.
fn done_with(mut requests: &UnixStream, number: u64) {
    let _ = requests.write_all(format!("c {number}\n").as_bytes());
}

fn receive(socket: &UnixStream, shared: &Shared, requests: &Mutex<UnixStream>) {
    while let Some(handed) = answer(socket) {
        if let Answer::Lost(number) = handed {
            done_with(
                &requests.lock().unwrap_or_else(PoisonError::into_inner),
                number,
            );
        }
        let mut state = shared.lock();
        state.asked = state.asked.saturating_sub(1);
        match handed {
            Answer::Made(connection, number) => {
                state.made += 1;
                state.failed_in_a_row = 0;
                state.idle.push((Arc::new(connection), number));
            }
            Answer::Lost(_) => state.made += 1,
            Answer::Failed => {
                state.failed_in_a_row += 1;
                if state.made == 0 && state.failed_in_a_row >= NEVER_MADE {
                    state.gone = true;
                }
            }
        }
        drop(state);
        shared.ready.notify_all();
    }
    shared.lock().gone = true;
    shared.ready.notify_all();
}

impl Handover {
    /// Connects to the helper's socket and asks for the first connections to `port`. `None` without the socket
    /// (the helper is gone).
    #[must_use]
    pub fn open(path: &Path, port: u32) -> Option<Self> {
        let socket = UnixStream::connect(path).ok()?;
        let reading = socket.try_clone().ok()?;
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            ready: Condvar::new(),
        });
        let requests = Arc::new(Mutex::new(socket));
        let (theirs, telling) = (Arc::clone(&shared), Arc::clone(&requests));
        std::thread::Builder::new()
            .name("handover".into())
            .stack_size(128 * 1024)
            .spawn(move || receive(&reading, &theirs, &telling))
            .ok()?;
        let handover = Self {
            shared,
            requests,
            port,
        };
        handover.top_up(&mut handover.shared.lock());
        Some(handover)
    }

    /// Asks for more when few are idle or on their way.
    fn top_up(&self, state: &mut State) {
        if state.idle.len() + state.asked >= LOW || state.gone {
            return;
        }
        let missing = LOW;
        let line = format!("{} {missing}\n", self.port);
        let sent = self
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write_all(line.as_bytes());
        match sent {
            Ok(()) => state.asked += missing,
            Err(_) => state.gone = true,
        }
    }

    /// A connection, made in advance if one is idle, else the next one the helper makes, for at most `within`.
    /// `None` when there is none in that time or the road is gone.
    #[must_use]
    pub fn take(&self, within: Duration) -> Option<Handed> {
        let until = Instant::now() + within;
        let mut state = self.shared.lock();
        loop {
            if let Some((stream, number)) = state.idle.pop() {
                self.top_up(&mut state);
                drop(state);
                return Some(Handed {
                    stream: Some(stream),
                    number,
                    shared: Arc::clone(&self.shared),
                    requests: Arc::clone(&self.requests),
                });
            }
            self.top_up(&mut state);
            let left = until.checked_duration_since(Instant::now())?;
            if state.gone {
                return None;
            }
            state = self
                .shared
                .ready
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

/// One connection to a port of the guest, handed over by the helper and kept for as long as this lives: the
/// agent's control connection. Its own client of `vsock.sock`, so that the helper keeps the framework's object
/// (and its descriptor) until this is dropped, and closes it then.
#[derive(Debug)]
pub struct Kept {
    _client: UnixStream,
}

impl Kept {
    /// A connection to `port`, asked for again every 2 ms while the guest does not listen yet, for at most
    /// `patience`. `None` without the helper's socket (the helper is gone) or when none was made in that time.
    #[must_use]
    pub fn connect(path: &Path, port: u32, patience: Duration) -> Option<(UnixStream, Self)> {
        let until = Instant::now() + patience;
        let mut client = UnixStream::connect(path).ok()?;
        loop {
            client.write_all(format!("{port} 1\n").as_bytes()).ok()?;
            match answer(&client)? {
                Answer::Made(stream, _) => return Some((stream, Self { _client: client })),
                Answer::Lost(number) => done_with(&client, number),
                Answer::Failed => {}
            }
            if Instant::now() >= until {
                return None;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Drop for Handover {
    /// The helper sees the end of the requests, answers what was asked, and closes; the idle connections close
    /// with this.
    fn drop(&mut self) {
        end(&*self.requests.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

#[cfg(test)]
pub(crate) mod fake;

#[cfg(test)]
mod tests;
