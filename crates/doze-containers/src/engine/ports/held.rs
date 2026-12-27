//! Clients that wait for a container: for its wake, for the probe it names, for its program to listen.
//!
//! The wait for the port itself is the agent's (`dialwait.rs` in the guest), for as long as the engine said. What ends
//! one sooner is here. A container whose process ends will not listen, so its waiting connections are closed a moment
//! after the exit rather than at the bound; the moment is for an answer already on its way, of a program that answered
//! one connection and ended. A client that has left ends its own wait. A program that listens on the container's loopback
//! alone will not be reached, however long its clients wait. And at most [`MOST_HELD`] wait for one container:
//! each takes descriptors of this process, whose limit is 256 where nobody raised it.

use std::collections::HashSet;
use std::net::{Shutdown, TcpStream};
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_session::unix::end;
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use crate::engine::{Engine, fault};

/// The most clients that wait for one container at a time; more are closed.
pub(crate) const MOST_HELD: usize = 64;
/// How long after its container's exit a connection that has heard nothing yet is closed.
const LAST_ANSWER: Duration = Duration::from_secs(1);
/// How often the waiting clients are looked at, while there are any.
const LOOK: Duration = Duration::from_millis(250);
/// How long a client that sent something and then ended its writing still waits. Whether it is gone or only done
/// writing (`printf … | nc`) cannot be told from here: its machine says the same of both.
const DONE_WRITING: Duration = Duration::from_secs(10);

/// How often the agent is asked what a container with waiting clients listens on, unless it was asked since.
const LISTENS: Duration = Duration::from_secs(2);

/// Why a wait ended before its time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Why {
    /// The client has left.
    Left,
    /// The port listens on the container's loopback alone.
    Loopback,
}

/// Ends one connection's wait.
pub(crate) type End = Box<dyn Fn() + Send>;

/// One client that waits.
struct Held {
    number: u64,
    id: String,
    port: u16,
    client: Arc<TcpStream>,
    /// The client has sent something.
    sent: Arc<AtomicBool>,
    /// Why the wait is over, though the thread that waits may not have heard yet.
    over: Arc<OnceLock<Why>>,
    /// When its input was first seen to have ended.
    ended: Option<Instant>,
    /// What ends a wait that is the agent's; none while the engine itself makes it wait.
    end: Option<End>,
}

impl Held {
    fn end(&self) {
        if let Some(end) = &self.end {
            end();
        }
    }

    /// Ends the wait early; whether it had not ended yet.
    fn over(&self, why: Why) -> bool {
        let first = self.over.set(why).is_ok();
        if first {
            self.end();
        }
        first
    }
}

#[derive(Default)]
struct All {
    last: u64,
    held: Vec<Held>,
    /// A thread looks at them.
    watched: bool,
}

/// Every client that waits, of every container. Taken after the engine's own lock, never before it.
#[derive(Default)]
pub(crate) struct Holds(Mutex<All>);

impl Holds {
    fn lock(&self) -> MutexGuard<'_, All> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The numbers of the clients of `id` that wait in the agent now, for its program to listen.
    pub(crate) fn waiting(&self, id: &str) -> Vec<u64> {
        let all = self.lock();
        let waiting = all.held.iter().filter(|h| h.id == id && h.end.is_some());
        waiting.map(|h| h.number).collect()
    }

    /// How many clients of `id` wait, for whatever.
    #[cfg(test)]
    pub(crate) fn count(&self, id: &str) -> usize {
        self.lock().held.iter().filter(|h| h.id == id).count()
    }
}

/// A client's place among those that wait, given up when it is dropped.
pub(crate) struct Place<F: Fs> {
    engine: Arc<Engine<F>>,
    number: u64,
    sent: Arc<AtomicBool>,
    over: Arc<OnceLock<Why>>,
}

impl<F: Fs> Place<F> {
    /// Its client has sent something.
    pub(super) fn has_sent(&self) {
        self.sent.store(true, Ordering::Relaxed);
    }

    /// Why the wait is over with nothing to carry, if it is.
    pub(crate) fn over(&self) -> Option<Why> {
        self.over.get().copied()
    }

    /// From now on it waits in the agent, and `end` ends that; at once if it is over already, or the container's
    /// process ended between the look that said to wait and now (nothing will listen).
    pub(super) fn ends_by(&self, id: &str, end: End) {
        let runs = {
            let inner = self.engine.lock();
            inner.runtime.get(id).is_some_and(|r| r.ticket.is_some())
        };
        // Under the lock that ends waits, so that this one is not ended between the look and the note of how.
        let mut all = self.engine.holds.lock();
        if !runs || self.over().is_some() {
            end();
        }
        if let Some(held) = all.held.iter_mut().find(|h| h.number == self.number) {
            held.end = Some(end);
        }
    }

    /// The program took the connection: it waits no longer.
    pub(super) fn let_through(&self) {
        let mut all = self.engine.holds.lock();
        all.held.retain(|h| h.number != self.number);
    }
}

impl<F: Fs> Drop for Place<F> {
    fn drop(&mut self) {
        self.let_through();
    }
}

impl<F: Fs> Engine<F> {
    /// `client` begins to wait for `port` of `id` (0: whichever port is its web one). When too many do already it is refused, and the container's log says so once
    /// in each of its runs.
    ///
    /// # Errors
    /// `cancelled`: no place is left.
    pub(crate) fn place(
        self: &Arc<Self>,
        id: &str,
        port: u16,
        client: &Arc<TcpStream>,
    ) -> Result<Place<F>, Fault> {
        let mut all = self.holds.lock();
        if all.held.iter().filter(|h| h.id == id).count() >= MOST_HELD {
            drop(all);
            self.say_full(id);
            return Err(fault(ErrorCode::Cancelled, "too many clients wait for it"));
        }
        all.last += 1;
        let place = Place {
            engine: Arc::clone(self),
            number: all.last,
            sent: Arc::default(),
            over: Arc::default(),
        };
        all.held.push(Held {
            number: place.number,
            id: id.to_owned(),
            port,
            client: Arc::clone(client),
            sent: Arc::clone(&place.sent),
            over: Arc::clone(&place.over),
            ended: None,
            end: None,
        });
        if !std::mem::replace(&mut all.watched, true) {
            let engine = Arc::clone(self);
            let watch = std::thread::Builder::new()
                .name("held-clients".into())
                .stack_size(128 * 1024);
            all.watched = watch.spawn(move || engine.watch_held()).is_ok();
        }
        Ok(place)
    }

    fn say_full(&self, id: &str) {
        let first = {
            let mut inner = self.lock();
            let asleep = inner.store.containers.get(id).is_some_and(|c| c.asleep);
            // A sleeper's clients wait for the run that is coming.
            inner.runtime.get_mut(id).is_some_and(|r| {
                let run = r.generation + u64::from(asleep);
                r.full_told.replace(run) != Some(run)
            })
        };
        if first {
            let line = format!(
                "doze: {MOST_HELD} connections wait for this container to be ready: more are closed until it is\n"
            );
            self.say_in_log(id, &line);
        }
    }

    /// Looks at the clients that wait, for as long as there are any, and ends the waits that are for nothing.
    fn watch_held(self: &Arc<Self>) {
        let mut listened = Instant::now();
        loop {
            std::thread::sleep(LOOK);
            if listened.elapsed() >= LISTENS {
                listened = Instant::now();
                self.look_at_awaited_ports();
            }
            let mut left = false;
            {
                let mut all = self.holds.lock();
                if all.held.is_empty() {
                    all.watched = false;
                    return;
                }
                for held in &mut all.held {
                    left |= has_left(held) && held.over(Why::Left);
                }
            }
            if left {
                // One that waits for the probe waits on the engine's condition: its lock taken first, so that it
                // cannot be between its look and its wait.
                drop(self.lock());
                self.changed.notify_all();
            }
        }
    }

    /// Asks what the containers with clients in the agent listen on, and ends the waits for a port that is on the
    /// loopback alone for good; the container's log says why, once in each of its runs.
    fn look_at_awaited_ports(self: &Arc<Self>) {
        let mut awaited: Vec<(String, u16)> = {
            let all = self.holds.lock();
            let agents = all.held.iter().filter(|h| h.end.is_some());
            agents.map(|h| (h.id.clone(), h.port)).collect()
        };
        awaited.sort_unstable();
        awaited.dedup();
        let agent = self.lock().agent.clone();
        let Some(agent) = agent.filter(|_| !awaited.is_empty()) else {
            return;
        };
        let mut ids: Vec<String> = awaited.iter().map(|(id, _)| id.clone()).collect();
        ids.dedup();
        {
            let inner = self.lock();
            let fresh = |r: &crate::engine::Runtime| {
                let heard = r.listening.as_ref();
                heard.is_some_and(|(_, at)| at.elapsed() < LISTENS)
            };
            ids.retain(|id| !inner.runtime.get(id).is_some_and(fresh));
        }
        self.look_listening(&*agent, &ids, true);
        for (id, port) in awaited {
            let first = {
                let mut inner = self.lock();
                let runtime = inner.runtime.get_mut(&id);
                let Some(r) = runtime.filter(|r| r.alone.for_good(port)) else {
                    continue;
                };
                r.alone_told.replace(r.generation) != Some(r.generation)
            };
            if first {
                let line = format!("doze: {}\n", alone(port));
                self.say_in_log(&id, &line);
            }
            let all = self.holds.lock();
            // Not those that wait for a named probe: setting itself up may take the program as long as it does.
            let agents = all.held.iter().filter(|h| h.end.is_some());
            for held in agents.filter(|h| h.id == id && h.port == port) {
                held.over(Why::Loopback);
            }
        }
    }

    /// The container's process ended while `waiting` waited: those that still do in a moment are closed.
    pub(crate) fn close_held(self: &Arc<Self>, waiting: Vec<u64>) {
        if waiting.is_empty() {
            return;
        }
        let engine = Arc::clone(self);
        let waiting: HashSet<u64> = waiting.into_iter().collect();
        self.timers.after(LAST_ANSWER, move || {
            let all = engine.holds.lock();
            for held in all.held.iter().filter(|h| waiting.contains(&h.number)) {
                held.end();
            }
        });
    }
}

/// What is said of a port that no connection reaches.
fn alone(port: u16) -> String {
    format!(
        "port {port} listens on the container's loopback alone, where no connection from outside reaches it: \
         have the program listen on 0.0.0.0"
    )
}

/// What a connection whose wait ended early is told to the daemon's log; `cancelled` where there is nothing to say.
pub(super) fn ended(why: Why, port: u16) -> Fault {
    match why {
        Why::Left => fault(ErrorCode::Cancelled, "the client has left"),
        Why::Loopback => fault(ErrorCode::Conflict, alone(port)),
    }
}

/// Whether a waiting client has left, as far as can be told; notes when its input ended.
fn has_left(held: &mut Held) -> bool {
    let input = input(&held.client);
    if input == Input::Open {
        return false;
    }
    let ended = *held.ended.get_or_insert_with(Instant::now);
    let sent = held.sent.load(Ordering::Relaxed) || input == Input::Ended { unread: true };
    input == Input::Broken || !sent || ended.elapsed() >= DONE_WRITING
}

/// What is known of a client's sending side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Input {
    Open,
    /// It ended, with or without bytes still to be read here.
    Ended {
        unread: bool,
    },
    /// The connection was reset.
    Broken,
}

/// The state of a client's sending side, without taking anything of what it sent.
pub(super) fn input(client: &TcpStream) -> Input {
    #[cfg(target_os = "linux")]
    let ended = PollFlags::RDHUP;
    // macOS says HUP of a connection whose other side has ended its writing, whatever is still to be read.
    #[cfg(not(target_os = "linux"))]
    let ended = PollFlags::HUP;
    let mut one = [PollFd::from_borrowed_fd(
        client.as_fd(),
        PollFlags::IN | ended,
    )];
    let now = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if poll(&mut one, Some(&now)).is_err() {
        return Input::Open;
    }
    let events = one.first().map_or(PollFlags::empty(), PollFd::revents);
    if events.contains(PollFlags::ERR) {
        return Input::Broken;
    }
    if !events.contains(ended) {
        return Input::Open;
    }
    match client.peek(&mut [0u8; 1]) {
        Ok(read) => Input::Ended { unread: read > 0 },
        Err(_) => Input::Broken,
    }
}

/// Closes a client's connection so that it reads an end and not a reset: the writing side first, then what it sent
/// that nobody will read is taken (a socket closed with bytes unread answers them with a reset).
pub(super) fn close_cleanly(client: &TcpStream) {
    let _ = client.shutdown(Shutdown::Write);
    let mut chunk = [0u8; 16 * 1024];
    // Bounded: a client that never stops sending is reset after a megabyte.
    for _ in 0..64 {
        match rustix::net::recv(client, &mut chunk, rustix::net::RecvFlags::DONTWAIT) {
            Ok((read, _)) if read > 0 => {}
            _ => break,
        }
    }
    end(client);
}

/// How long a client that was told the end is still listened to.
const LEAVE: Duration = Duration::from_millis(500);

/// Closes a client's connection as [`close_cleanly`] does, but takes what it sends for a moment more: a request that
/// arrives just after a close is answered with a reset, and most clients send theirs as soon as they are connected.
/// Ends as soon as the client closes. For the connection's own thread: it waits.
pub(super) fn take_leave(client: &TcpStream) {
    let _ = client.shutdown(Shutdown::Write);
    let until = Instant::now() + LEAVE;
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || client.set_read_timeout(Some(left)).is_err() {
            return;
        }
        match std::io::Read::read(&mut &*client, &mut chunk) {
            Ok(read) if read > 0 => {}
            _ => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Input, input};
    use std::io::Write;
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::time::Duration;

    /// What the system says of a client that is there, is done writing, has gone, or was reset, with and without bytes
    /// still unread: the one place that leans on each system's `poll`.
    #[test]
    fn a_clients_end_is_seen_behind_what_it_sent() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let to = listener.local_addr().unwrap();
        let pair = || {
            let theirs = TcpStream::connect(to).unwrap();
            (theirs, listener.accept().unwrap().0)
        };
        let settle = || std::thread::sleep(Duration::from_millis(30));
        let (mut theirs, ours) = pair();
        assert_eq!(input(&ours), Input::Open);
        theirs.write_all(b"GET").unwrap();
        settle();
        assert_eq!(input(&ours), Input::Open);
        theirs.shutdown(Shutdown::Write).unwrap();
        settle();
        assert_eq!(input(&ours), Input::Ended { unread: true });
        let (theirs, ours) = pair();
        drop(theirs);
        settle();
        assert_eq!(input(&ours), Input::Ended { unread: false });
        let (theirs, ours) = pair();
        socket2::SockRef::from(&theirs)
            .set_linger(Some(Duration::ZERO))
            .unwrap();
        drop(theirs);
        settle();
        assert_eq!(input(&ours), Input::Broken);
    }
}
