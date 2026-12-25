//! Told when a client has gone, without looking: a thread asleep in `poll(2)` on the connection.
//!
//! A stream that waits on something of the engine's (the next event) has nothing to read from its client, so it
//! cannot see the client leave. It used to wake several times a second to ask the socket. Here one thread
//! sleeps on the connection and on a socket pair of its own: the connection becoming readable is the client's end (or bytes
//! nobody expected), that pair's end is the stream's own end.

use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::thread::JoinHandle;

use rustix::event::{PollFd, PollFlags, poll};

use super::http::peer_gone;
use crate::cancel::Cancel;

/// The watch on one connection. Dropped, it ends the watching thread and waits for it, so that the thread never
/// reads a connection that has gone back to serving requests.
pub(crate) struct Watch {
    stop: Option<UnixStream>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Our end of the pair closes: the thread's `poll` returns.
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A cancel that is set if the peer of `stream` closes it while the watch beside it is held.
pub(crate) fn cancel_of(stream: &UnixStream) -> (Arc<Cancel>, Option<Watch>) {
    let cancel = Arc::new(Cancel::default());
    let set = Arc::clone(&cancel);
    (cancel, when_gone(stream, move || set.cancel()))
}

/// Runs `then` once, on a thread of its own, if the peer of `stream` closes it while the watch is held. `None`
/// if the watch could not be set up: the stream then learns of a gone client at its next write.
pub(crate) fn when_gone(
    stream: &UnixStream,
    then: impl FnOnce() + Send + 'static,
) -> Option<Watch> {
    let stream = stream.try_clone().ok()?;
    let (stopped, stop) = UnixStream::pair().ok()?;
    let thread = std::thread::Builder::new()
        .name("client-gone".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            loop {
                let mut fds = [
                    PollFd::new(&stream, PollFlags::IN),
                    PollFd::new(&stopped, PollFlags::IN),
                ];
                match poll(&mut fds, None) {
                    Err(rustix::io::Errno::INTR) => continue,
                    Err(_) => return,
                    Ok(_) => {}
                }
                let [client, stop] = fds;
                // The stream ended first, or the client sent bytes: either way this thread's work is over.
                if stop.revents().is_empty() && !client.revents().is_empty() && peer_gone(&stream) {
                    then();
                }
                return;
            }
        })
        .ok()?;
    Some(Watch {
        stop: Some(stop),
        thread: Some(thread),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::os::unix::net::UnixStream;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use super::when_gone;

    #[test]
    fn a_client_that_closes_is_told_and_a_watch_let_go_tells_nothing() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let (tx, rx) = channel();
        let watch = when_gone(&ours, move || {
            let _ = tx.send(());
        })
        .unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
        drop(theirs);
        rx.recv_timeout(crate::testkit::PATIENCE).unwrap();
        drop(watch);

        let (ours, _theirs) = UnixStream::pair().unwrap();
        let (tx, rx) = channel::<()>();
        let watch = when_gone(&ours, move || {
            let _ = tx.send(());
        })
        .unwrap();
        // Dropping the watch joins its thread, which never calls `then`: the sender goes with it.
        drop(watch);
        assert!(rx.recv().is_err(), "nothing was told");
    }
}
