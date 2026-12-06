//! Reading a Unix socket to its end in a test, without a blocking read's sleep.

use std::io::Read;
use std::os::unix::net::UnixStream;

use rustix::event::{PollFd, PollFlags, Timespec, poll};

use super::PATIENCE;

/// What `stream` carries up to its end, each read waited for in `poll(2)` for at most [`PATIENCE`]; past it the
/// test fails and says `what` it waited for.
///
/// Not `read_to_end`: macOS now and then does not wake a `read` asleep on a Unix socket when the peer
/// half-closes just as the read goes to sleep (the end is there; the read sleeps on to its timeout), and `poll`
/// does not lose it (`docker::split_hijacked` has the measurements). A relay (`doze_guest::session::relay`) and
/// `Framed::unix` end a direction with a half-close, so on macOS a test's reader of one waits here. Linux, where
/// the agent's relay runs outside the tests, does wake the read.
pub fn read_to_end(stream: &UnixStream, what: &str) -> Vec<u8> {
    let limit = Timespec {
        tv_sec: i64::try_from(PATIENCE.as_secs()).unwrap_or(i64::MAX),
        tv_nsec: 0,
    };
    let (mut got, mut chunk) = (Vec::new(), [0u8; 4096]);
    loop {
        let mut fds = [PollFd::new(stream, PollFlags::IN)];
        match poll(&mut fds, Some(&limit)) {
            Err(rustix::io::Errno::INTR) => continue,
            Ok(0) => panic!("no end within {PATIENCE:?}: {what}"),
            Ok(_) => {}
            Err(e) => panic!("{what}: {e}"),
        }
        match (&mut &*stream).read(&mut chunk) {
            Ok(0) => return got,
            Ok(n) => got.extend_from_slice(&chunk[..n]),
            // Readable, then nothing there (a read timeout set by the test, a signal): wait again.
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) => {}
            Err(e) => panic!("{what}: {e}"),
        }
    }
}
