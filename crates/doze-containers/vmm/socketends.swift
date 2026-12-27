// Reading a socket to its end, and ending a connection: macOS's two faults that `crates/doze-session/src/unix.rs`
// describes, for the helper's own sockets.

import Foundation

/// `read`, asleep in `poll` until there is something: a `read` that goes to sleep on a Unix socket at the instant it is
/// shut down is not woken.
func readWaiting(_ fd: Int32, _ buffer: UnsafeMutableRawPointer, _ count: Int) -> Int {
    var waiting = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
    while poll(&waiting, 1, -1) < 0 && errno == EINTR {}
    return read(fd, buffer, count)
}

/// Ends each way by itself: `SHUT_RDWR` is refused once either has ended, and the peer then sees no end.
func endBothWays(_ fd: Int32) {
    shutdown(fd, SHUT_WR)
    shutdown(fd, SHUT_RD)
}
