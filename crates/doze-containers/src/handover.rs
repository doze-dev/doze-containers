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

use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, recvmsg};

/// Fewer idle (and asked for) than this, and as many again are asked for.
pub(crate) const LOW: usize = 8;
/// More idle than this, and one given back is closed instead.
const MOST_IDLE: usize = 64;
/// Failed hand-overs in a row, with none ever made, after which the road is taken for absent: an agent without
/// the port (an older one) refuses every connection to it.
const NEVER_MADE: u32 = 8;

#[derive(Debug, Default)]
struct State {
    /// Made and not taken, each with its number.
    idle: Vec<(UnixStream, u64)>,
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
    stream: Option<UnixStream>,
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
        self.stream.as_ref().expect("a handed connection has its socket")
    }

    /// The session ended whole (both end frames): the connection waits for the next one, unless enough wait.
    pub fn give_back(mut self) {
        let mut state = self.shared.lock();
        if state.idle.len() < MOST_IDLE && !state.gone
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
            let line = format!("c {}\n", self.number);
            let _ = self
                .requests
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .write_all(line.as_bytes());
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

/// One answer of the helper: `Some(Some((connection, its number)))`, `Some(None)` for a connection it could not
/// make, `None` at the end of its socket. The descriptor comes with the answer's first byte.
fn answer(socket: &UnixStream) -> Option<Option<(UnixStream, u64)>> {
    let mut byte = [0u8; 1];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let got = loop {
        match recvmsg(
            socket,
            &mut [IoSliceMut::new(&mut byte)],
            &mut control,
            RecvFlags::empty(),
        ) {
            Err(rustix::io::Errno::INTR) => {}
            other => break other.ok()?,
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
        return Some(None);
    }
    let mut number = [0u8; 8];
    std::io::Read::read_exact(&mut &*socket, &mut number).ok()?;
    Some(handed.map(|connection| (connection, u64::from_be_bytes(number))))
}

fn receive(socket: &UnixStream, shared: &Shared) {
    while let Some(handed) = answer(socket) {
        let mut state = shared.lock();
        state.asked = state.asked.saturating_sub(1);
        match handed {
            Some(connection) => {
                if let Some(bytes) = std::env::var("DOZE_VSOCK_BUF").ok().and_then(|v| v.parse::<usize>().ok()) {
                    let socket = socket2::SockRef::from(&connection.0);
                    let _ = socket.set_recv_buffer_size(bytes);
                    let _ = socket.set_send_buffer_size(bytes);
                }
                state.made += 1;
                state.failed_in_a_row = 0;
                state.idle.push(connection);
            }
            None => {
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
    /// (an older helper).
    #[must_use]
    pub fn open(path: &Path, port: u32) -> Option<Self> {
        let socket = UnixStream::connect(path).ok()?;
        let reading = socket.try_clone().ok()?;
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            ready: Condvar::new(),
        });
        let theirs = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("handover".into())
            .stack_size(128 * 1024)
            .spawn(move || receive(&reading, &theirs))
            .ok()?;
        let handover = Self {
            shared,
            requests: Arc::new(Mutex::new(socket)),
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
    /// `patience`. `None` without the helper's socket (an older helper) or when none was made in that time.
    #[must_use]
    pub fn connect(path: &Path, port: u32, patience: Duration) -> Option<(UnixStream, Self)> {
        let until = Instant::now() + patience;
        let mut client = UnixStream::connect(path).ok()?;
        loop {
            client.write_all(format!("{port} 1\n").as_bytes()).ok()?;
            match answer(&client)? {
                Some((stream, _)) => return Some((stream, Self { _client: client })),
                None if Instant::now() < until => std::thread::sleep(Duration::from_millis(2)),
                None => return None,
            }
        }
    }
}

impl Drop for Handover {
    /// The helper sees the end of the requests, answers what was asked, and closes; the idle connections close
    /// with this.
    fn drop(&mut self) {
        let _ = self
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .shutdown(std::net::Shutdown::Both);
    }
}

/// A helper's `vsock.sock` in a thread, for tests: each connection asked for is one end of a socket pair, handed
/// over with its number; the other end, the guest's, goes to `guest`. The numbers it is told are done with go to
/// `released`.
#[cfg(test)]
pub(crate) mod fake {
    use std::io::{BufRead, BufReader, IoSlice, Write};
    use std::mem::MaybeUninit;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::{Receiver, Sender, channel};

    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};

    pub(crate) struct Helper {
        pub(crate) path: PathBuf,
        pub(crate) guest: Receiver<UnixStream>,
        pub(crate) released: Receiver<u64>,
    }

    fn hand(socket: &UnixStream, made: Option<(&UnixStream, u64)>) -> std::io::Result<()> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        let mut bytes = vec![b'x'];
        let fds;
        if let Some((end, number)) = made {
            bytes = vec![b'k'];
            bytes.extend_from_slice(&number.to_be_bytes());
            fds = [std::os::fd::AsFd::as_fd(end)];
            control.push(SendAncillaryMessage::ScmRights(&fds));
        }
        sendmsg(socket, &[IoSlice::new(&bytes)], &mut control, SendFlags::empty())?;
        Ok(())
    }

    fn serve(
        client: UnixStream,
        make: bool,
        late: std::time::Duration,
        guest: &Sender<UnixStream>,
        released: &Sender<u64>,
    ) {
        let Ok(reading) = client.try_clone() else { return };
        let mut number = 0u64;
        // Our end of every pair stays open here, as the real helper keeps the framework's descriptor until it is
        // told the connection is done with: a socket that is only in flight (SCM_RIGHTS), its sender's descriptor
        // closed, is now and then flushed by macOS's collector of descriptors in flight while other Unix
        // sockets close (its receiver then reads its end at once; measured with descriptors opened and closed
        // on other threads).
        let mut kept = std::collections::HashMap::new();
        for line in BufReader::new(reading).lines() {
            let Ok(line) = line else { return };
            let words: Vec<&str> = line.split(' ').collect();
            match words.as_slice() {
                ["c", n] => {
                    let n = n.parse().unwrap_or(0);
                    kept.remove(&n);
                    let _ = released.send(n);
                }
                [_, count] => {
                    for _ in 0..count.parse().unwrap_or(0) {
                        number += 1;
                        if number > super::LOW as u64 {
                            std::thread::sleep(late);
                        }
                        let pair = if make { UnixStream::pair().ok() } else { None };
                        let sent = match &pair {
                            Some((ours, _)) => hand(&client, Some((ours, number))),
                            None => hand(&client, None),
                        };
                        if sent.is_err() {
                            return;
                        }
                        if let Some((ours, theirs)) = pair {
                            kept.insert(number, ours);
                            let _ = guest.send(theirs);
                        }
                    }
                }
                _ => return,
            }
        }
        let _ = (&client).flush();
    }

    /// `make`: whether it makes connections, or fails every one (an agent without the port).
    pub(crate) fn helper(dir: &Path, make: bool) -> Helper {
        helper_late(dir, make, std::time::Duration::ZERO)
    }

    /// As [`helper`], each connection after the first [`super::LOW`] handed over `late` after it was asked for (a
    /// loaded machine's helper: a connection given back by then is idle before the new ones).
    pub(crate) fn helper_late(dir: &Path, make: bool, late: std::time::Duration) -> Helper {
        let path = dir.join("vsock.sock");
        let listener = UnixListener::bind(&path).unwrap_or_else(|e| panic!("{e}"));
        let (guest, guest_end) = channel();
        let (released, released_end) = channel();
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                serve(client, make, late, &guest, &released);
            }
        });
        Helper {
            path,
            guest: guest_end,
            released: released_end,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::time::Duration;

    use super::{Handover, NEVER_MADE};

    fn dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("dzc-handover-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        dir
    }

    #[test]
    #[allow(clippy::unwrap_used)] // WHY: a test
    fn a_connection_is_handed_over_used_again_after_a_whole_session_and_released_when_dropped() {
        let dir = dir("reuse");
        let helper = super::fake::helper(&dir, true);
        let handover = Handover::open(&helper.path, 10_242).unwrap();
        let first = handover.take(Duration::from_secs(5)).unwrap();
        // The helper made a few ahead; find the guest's end of the one taken by talking over it.
        let ends: Vec<_> = (0..super::LOW)
            .map(|_| helper.guest.recv_timeout(Duration::from_secs(5)).unwrap())
            .collect();
        first.stream().write_all(b"one").unwrap();
        let mut guest = None;
        for end in &ends {
            end.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
            let mut got = [0u8; 3];
            if (&*end).read_exact(&mut got).is_ok() {
                assert_eq!(&got, b"one");
                guest = end.try_clone().ok();
            }
        }
        let mut guest = guest.unwrap();
        // Given back, it is the next one taken: the same guest end hears the next session.
        first.give_back();
        let second = handover.take(Duration::from_secs(5)).unwrap();
        second.stream().write_all(b"two").unwrap();
        let mut got = [0u8; 3];
        guest.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"two");
        assert!(helper.released.try_recv().is_err(), "nothing released yet");
        // Dropped, the helper is told its number, and once it has closed its own the guest's end reads its end.
        drop(second);
        let number = helper.released.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(number >= 1);
        // (macOS refuses the option on a socket whose peer is gone; the read below needs none then.)
        let _ = guest.set_read_timeout(Some(Duration::from_secs(5)));
        assert_eq!(guest.read(&mut got).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[allow(clippy::unwrap_used)] // WHY: a test
    fn a_port_nobody_listens_on_makes_the_road_absent_at_once() {
        let dir = dir("absent");
        let helper = super::fake::helper(&dir, false);
        let handover = Handover::open(&helper.path, 10_242).unwrap();
        let began = std::time::Instant::now();
        assert!(handover.take(Duration::from_secs(10)).is_none());
        assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
        assert!(NEVER_MADE as usize <= 2 * super::LOW);
        assert!(Handover::open(&dir.join("none.sock"), 10_242).is_none(), "an older helper");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

