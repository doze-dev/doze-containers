//! Whether the client of an upload that is stuck has gone.
//!
//! A program that takes a connection and does not read it stops the upload, and then nothing of ours reads the client
//! either: if it left, nobody saw it, and its threads stayed and its container could not sleep for as long as that
//! program ran. So a write that waits long looks.

use std::net::TcpStream;
use std::time::Duration;

use super::held::{Input, input};

/// How long an upload's write waits before it looks, and between looks.
pub(super) const LOOK: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 5_000 });

/// Whether `client` has gone altogether. One that only ended its sending (`printf … | nc`) has not, and its upload must
/// arrive. Both send the same end; on macOS the two differ about a minute later, when the system of a client that closed
/// gives up waiting for ours and drops the connection.
///
/// Not to be asked once our own sending has ended: then a client that ended its own looks the same as one that is gone.
pub(super) fn gone(client: &TcpStream) -> bool {
    // On macOS that end is not even seen while the client's system still holds bytes for us, and it holds them for as long
    // as we have no room. So room is made: more than it may hold (`net.inet.tcp.autosndbufmax`, 4 MiB). Linux gives such a
    // connection up by itself.
    #[cfg(not(target_os = "linux"))]
    let _ = rustix::net::sockopt::set_socket_recv_buffer_size(client, 6 << 20);
    input(client) == Input::Broken || client.peer_addr().is_err()
}
