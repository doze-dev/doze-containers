//! The daemon's listeners. Every socket speaks both protocols: a connection whose first byte is `{` is the control
//! protocol (a JSON hello), anything else is HTTP (the Docker Engine API). So one listening socket is enough,
//! which is what lets launchd or systemd hold it while no daemon runs and hand it over as the daemon's standard
//! input (`--inherit`), with the Docker socket a second name for it.

use std::io::Read;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;

use doze_fs::fs::Fs;

use crate::engine::Engine;

/// A connection's work, handed to a thread.
type Work = Box<dyn FnOnce() + Send + 'static>;

/// Serves one accepted connection on a thread of its own.
pub fn connection<F: Fs>(engine: &Arc<Engine<F>>, stream: UnixStream) {
    connection_on(engine, stream, |work| {
        std::thread::Builder::new()
            .name("client".into())
            .stack_size(512 * 1024)
            .spawn(work)
            .map(drop)
    });
}

/// [`connection`], with the thread made by `spawn` (the tests' seam for a thread that cannot be made).
fn connection_on<F: Fs>(
    engine: &Arc<Engine<F>>,
    mut stream: UnixStream,
    spawn: impl FnOnce(Work) -> std::io::Result<()>,
) {
    engine.busy();
    let served = Arc::clone(engine);
    let work: Work = Box::new(move || {
        served.wait_resumed(std::time::Duration::from_secs(30));
        let mut first = [0u8; 1];
        // (A client that half-closes having sent nothing must not hold this thread and its hold: `readable`.)
        crate::readable::before_read(&stream);
        if matches!(stream.read(&mut first), Ok(1)) {
            if first == *b"{" {
                crate::control::serve(&served, stream, first.to_vec());
            } else {
                crate::docker::serve(&served, stream, first.to_vec());
            }
        }
        served.idle();
    });
    if spawn(work).is_err() {
        // The thread could not be made: the connection is dropped (with the work that owned it), and the hold
        // taken above is given back, or the daemon would never idle-exit.
        engine.idle();
    }
}

/// Accepts on `listener` for as long as it is one. A failure that passes (no descriptor or memory is left, or the client
/// went) is tried again after a moment: the connection is still there to be accepted.
pub fn accept<F: Fs>(engine: &Arc<Engine<F>>, listener: &UnixListener) {
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => connection(engine, stream),
            Err(e) if is_over(&e) => break,
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
}

/// Whether an `accept` that failed so will always fail: the socket is closed, or does not listen.
fn is_over(error: &std::io::Error) -> bool {
    use rustix::io::Errno;
    let over = [Errno::BADF, Errno::INVAL, Errno::NOTSOCK, Errno::OPNOTSUPP];
    Errno::from_io_error(error).is_some_and(|errno| over.contains(&errno))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::io::Read;
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;

    use doze_fs::sim::SimFs;

    use crate::testkit::{World, config, engine};

    #[test]
    fn a_thread_that_cannot_be_made_gives_back_its_hold_and_drops_the_connection() {
        let (fs, world) = (SimFs::new(), Arc::new(World::default()));
        let engine = engine(&fs, &world, config());
        assert!(engine.may_exit());
        let (ours, theirs) = UnixStream::pair().unwrap();
        super::connection_on(&engine, theirs, |_| {
            Err(std::io::Error::other("no thread for you"))
        });
        assert!(!engine.in_use(), "the failed spawn kept its hold");
        assert!(engine.may_exit());
        // The connection was closed: the client reads its end.
        let mut rest = Vec::new();
        assert_eq!((&ours).read_to_end(&mut rest).unwrap(), 0);
    }

    #[test]
    fn a_daemon_out_of_descriptors_accepts_again_and_a_closed_socket_ends_it() {
        use rustix::io::Errno;
        for passes in [Errno::MFILE, Errno::NFILE, Errno::NOMEM, Errno::CONNABORTED] {
            assert!(!super::is_over(&passes.into()), "{passes}");
        }
        for over in [Errno::BADF, Errno::INVAL] {
            assert!(super::is_over(&over.into()), "{over}");
        }
    }

    #[test]
    fn a_served_connection_gives_back_its_hold_when_it_ends() {
        let (fs, world) = (SimFs::new(), Arc::new(World::default()));
        let engine = engine(&fs, &world, config());
        let (ours, theirs) = UnixStream::pair().unwrap();
        super::connection(&engine, theirs);
        assert!(engine.in_use());
        drop(ours);
        crate::testkit::eventually("the connection's thread has given back its hold", || {
            engine.may_exit()
        });
    }
}
