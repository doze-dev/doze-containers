//! Connections into a container as the agent makes them: a `dial` whose stream is opened under its ticket, and sessions
//! on the dial port (the road on a Mac), each waiting for its port to listen as the real agent's do, and given up when
//! the container's process ends or the engine closes its end.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::frames::{Deframer, push_frame};
use doze_containers_proto::guest::{DIAL_CONNECTED, Frame, PortDial};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket, wire};

use super::agent::FakeAgent;
use super::{State, World};
use crate::handover::{Handover, fake};

/// One dial that waits, and until when.
#[derive(Clone)]
pub(super) struct Waits {
    container: String,
    port: u16,
    until: Instant,
}

impl Waits {
    pub(super) fn new(container: &str, port: u16, wait_ms: u64) -> Self {
        Self {
            container: container.to_owned(),
            port,
            until: Instant::now() + Duration::from_millis(wait_ms),
        }
    }

    /// Whether its container listens now. Without `State::listening` every port of one that runs does.
    pub(super) fn listens(&self, state: &State) -> bool {
        let held = state.held.get(&self.container);
        let Some(started) = held.filter(|h| h.ticket.is_some()).and_then(|h| h.started) else {
            return false;
        };
        let late = state.listens_after.is_some_and(|d| started.elapsed() < d);
        let named = state.listening.as_ref();
        !late && named.is_none_or(|ports| ports.contains(&self.port))
    }

    /// Waits until it listens; `Err` when it does not in time, its process ends, or `ended` says so.
    fn wait(&self, world: &World, ended: &dyn Fn() -> bool) -> Result<(), Fault> {
        let refused = |why: &str| Err(Fault::new(ErrorCode::Host, why));
        {
            let mut state = world.state.lock().unwrap();
            state.dialling += 1;
            state.dialling_most = state.dialling_most.max(state.dialling);
        }
        let outcome = loop {
            let state = world.state.lock().unwrap();
            if self.listens(&state) {
                break Ok(());
            }
            let held = state.held.get(&self.container);
            if ended() || held.is_none_or(|h| h.ticket.is_none()) {
                break refused("given up");
            }
            if Instant::now() >= self.until {
                break refused("connection refused");
            }
            drop(state);
            std::thread::sleep(Duration::from_millis(5));
        };
        world.state.lock().unwrap().dialling -= 1;
        outcome
    }
}

impl World {
    /// Gives the agent a dial port: sessions made by a helper's hand-over, as on a Mac, with `windows` or, as with an agent
    /// from before them, without.
    pub fn give_dial_port(self: &Arc<Self>, dir: &Path, windows: bool) {
        let helper = fake::helper(dir, true);
        {
            let mut state = self.state.lock().unwrap();
            state.dial_port = Handover::open(&helper.path, 1).map(Arc::new);
            state.windows = windows;
        }
        let world = Arc::clone(self);
        std::thread::spawn(move || {
            for guest in helper.guest {
                let world = Arc::clone(&world);
                std::thread::spawn(move || serve(&world, guest));
            }
        });
    }
}

impl World {
    /// Takes the dial port away again, which closes its connections. The threads that serve them hold this world, and it
    /// holds the port: left there, all of it stays open to the end of the test program.
    pub fn end_dial_port(&self) {
        let port = self.state.lock().unwrap().dial_port.take();
        drop(port);
    }
}

impl FakeAgent {
    /// The wait of the dial under `ticket`, if one waits there. A UDP one is made at its bound all the same.
    pub(super) fn waited(
        &self,
        ticket: &StreamTicket,
        ended: &dyn Fn() -> bool,
    ) -> Result<(), Fault> {
        let dial = self.0.state.lock().unwrap().dials.remove(&ticket.0);
        let udp = ticket.0.contains("-u");
        match dial.map(|dial| (dial.wait(&self.0, ended), dial.until)) {
            Some((Err(_), until)) if udp && Instant::now() >= until => Ok(()),
            Some((outcome, _)) => outcome,
            None => Ok(()),
        }
    }

    /// A session on the dial port, as the real link opens one.
    pub(super) fn session(
        &self,
        container: &str,
        port: u16,
        first: &[u8],
        wait_ms: u64,
    ) -> Option<crate::agent::PortSession> {
        let (sessions, windows) = {
            let state = self.0.state.lock().unwrap();
            let windows = state.windows.then_some(doze_session::Windows::ASKED);
            (state.dial_port.clone()?, windows)
        };
        let session = sessions.take(Duration::from_secs(5))?;
        let line = PortDial {
            container: container.to_owned(),
            port,
            wait_ms,
        };
        let mut opening = crate::agent::opening_line(&line, windows).unwrap();
        if !first.is_empty() {
            push_frame(&mut opening, first);
        }
        session.stream().write_all(&opening).ok()?;
        Some((session, windows))
    }
}

/// The agent's side of one connection to the dial port, a session after another: its line, the wait, then a program
/// that answers "pong" to the first bytes or the end of what the client sends.
fn serve(world: &Arc<World>, mut guest: UnixStream) {
    loop {
        let (mut line, mut byte) = (Vec::new(), [0u8; 1]);
        while !line.ends_with(b"\n") {
            if !matches!(guest.read(&mut byte), Ok(1)) {
                return;
            }
            line.push(byte[0]);
        }
        let asked: PortDial = wire::decode(&line[..line.len() - 1]).unwrap();
        // The engine asks an agent that knows windows for them, and no other. What goes each way here is too short for
        // a word about them.
        let known = world.state.lock().unwrap().windows;
        assert_eq!(doze_session::windows_of(&line).is_some(), known);
        let dial = Waits::new(&asked.container, asked.port, asked.wait_ms);
        // The engine's end: what it wrote first is kept aside meanwhile, and its close seen behind that.
        let (reading, early) = (guest.try_clone().unwrap(), Arc::default());
        let sent: Arc<std::sync::Mutex<(Vec<u8>, bool)>> = Arc::clone(&early);
        let reader = std::thread::spawn(move || {
            let (mut frames, mut chunk) = (Deframer::new(), [0u8; 4096]);
            loop {
                let n = (&reading).read(&mut chunk).unwrap_or(0);
                let mut sent = sent.lock().unwrap();
                sent.1 = n == 0;
                let fed = frames.feed(&chunk[..n], |p| -> Result<(), ()> {
                    sent.0.extend_from_slice(p);
                    Ok(())
                });
                if n == 0 || fed.is_err() || frames.ended() {
                    return n > 0;
                }
            }
        });
        let closed = || {
            // Past the client's end frame nothing is read by the thread: a close is all there is to see.
            let mut byte = [0u8; 1];
            let flags = rustix::net::RecvFlags::PEEK | rustix::net::RecvFlags::DONTWAIT;
            let next = || rustix::net::recv(&guest, &mut byte, flags);
            early.lock().unwrap().1 || reader.is_finished() && matches!({ next }(), Ok((0, _)))
        };
        if let Err(fault) = dial.wait(world, &closed) {
            let _ = guest.write_all(&wire::encode(&Frame::Err { id: 0, fault }).unwrap());
            let _ = guest.shutdown(std::net::Shutdown::Both);
            return;
        }
        while early.lock().unwrap().0.is_empty() && !reader.is_finished() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut answer = vec![DIAL_CONNECTED];
        push_frame(&mut answer, b"pong");
        push_frame(&mut answer, &[]);
        if guest.write_all(&answer).is_err() || !reader.join().unwrap() {
            return;
        }
    }
}
