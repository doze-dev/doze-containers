//! Connections from containers to the Mac's own loopback, as Docker Desktop and OrbStack give them: a container's
//! TCP connection to the Mac's address in the VM (the router: what `host.docker.internal` and `host-gateway` are)
//! reaches a server on the Mac's bridge address or on every address through the VM's NAT, as it always did, and
//! when nothing there accepts it, a server on the Mac's 127.0.0.1 (or `::1`).
//!
//! How: the container's DNS server has a third socket in the container's namespace, a TCP listener on
//! 127.0.0.11, and a rule in the same namespace moves the container's TCP connections to the router there (port
//! 53 goes to the DNS server itself, as 127.0.0.11:53 does). Its TCP thread accepts them (`dns/tcp.rs`); each is carried by a
//! thread of its own: the connection's original destination is read from the kernel (`SO_ORIGINAL_DST`), and the
//! agent connects to that port of the router itself, through the NAT. NAT first because it is the fast road (3 to
//! 8 GB/s for one transfer through the agent, against well under 1 GB/s by vsock) and most servers listen on every
//! address. Only when that connect fails (refused, or nothing answers within [`NAT_CONNECT`]: a firewall that
//! drops) is the helper (`doze-vmm`) asked over vsock port [`PORT`] to connect to that port on the Mac's loopback.
//!
//! The wire, on a connection of its own per carried connection: the agent sends 3 bytes, [`VERSION`] and the
//! port (big-endian); the helper answers 1 byte, [`CONNECTED`], [`REFUSED`] (nothing listens on loopback) or
//! anything else (it could not try: too many connections). After [`CONNECTED`] the bytes go both ways as the dial
//! port's frames (`doze_containers_proto::frames`: a 4-byte big-endian length and that many bytes, at most 1 MiB,
//! and an empty frame for the end of a direction): Virtualization.framework does not pass a guest's half-close on
//! to the Mac (here it never did: a client that half-closed and waited for the reply got nothing), so the end of
//! each direction is a frame. A loopback request names no address: the helper dials the Mac's loopback.
//!
//! A container's TCP connection to the doze zone's block on a Mac (198.19.0.0/17: [`crate::zone`]) comes here by
//! a rule of its own and goes to the helper at once, with the address: request [`VERSION_ZONE`], the address and
//! the port (7 bytes). The helper connects to that address from the Mac, where doze's network daemon answers it as
//! it answers any program on the Mac, and to no address outside the block. The NAT is not tried for it: the network
//! daemon drops a packet whose source is not the Mac's own, so a container waited for its connect to time out.
//!
//! So when one server listens on the bridge address (or every address) and another on loopback at the same port,
//! the first answers. When both roads fail (or there is no helper to ask: an older one), the container's
//! connection is closed: it was accepted already, so the container sees it end rather than be refused.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpStream};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use doze_containers_proto::frames::{Deframer, push_frame};

use crate::linux::conn::Conn;
use crate::linux::net::dial;

/// The helper's vsock port for connections to the Mac's loopback.
pub(crate) const PORT: u32 = 10_244;
/// The first byte of a request.
pub(crate) const VERSION: u8 = 1;
/// The first byte of a request for an address in the doze zone's block.
pub(crate) const VERSION_ZONE: u8 = 2;
/// The helper's answer when it connected.
pub(crate) const CONNECTED: u8 = 0;
/// The helper's answer when nothing listens on the Mac's loopback at that port.
pub(crate) const REFUSED: u8 = 1;
/// How long the helper's answer is waited for (a connect to loopback is answered at once).
const ANSWER_WAIT: Duration = Duration::from_secs(2);
/// How long a connect to the router through the NAT may take before the loopback road is tried. A closed port
/// answers at once (a reset, in about a millisecond); this bounds only a Mac whose firewall drops instead.
const NAT_CONNECT: Duration = Duration::from_millis(500);
/// What one connection to the helper may have on its way (the kernel gives 256 KiB).
const VSOCK_BUFFER: u64 = 2 << 20;
/// The most read at once from the container, and so the longest frame sent (under `frames::MAX_FRAME`).
const CHUNK: usize = 256 * 1024;
/// The most connections carried at once, for the whole agent: each is two threads and two 256 KiB buffers. Every
/// connection to the Mac now passes through the agent (the NAT road too), so this is a ceiling on them all; past
/// it a connection is closed at once.
const MOST: usize = 1024;

static LIVE: AtomicUsize = AtomicUsize::new(0);

/// What the agent sends the helper for `port`.
#[must_use]
pub(crate) fn request(port: u16) -> [u8; 3] {
    let [high, low] = port.to_be_bytes();
    [VERSION, high, low]
}

/// What the agent sends the helper for `port` of `ip`, an address in the doze zone's block.
#[must_use]
pub(crate) fn request_zone(ip: Ipv4Addr, port: u16) -> [u8; 7] {
    let [a, b, c, d] = ip.octets();
    let [high, low] = port.to_be_bytes();
    [VERSION_ZONE, a, b, c, d, high, low]
}

/// What the helper said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Said {
    /// Connected: the bytes follow.
    Connected,
    /// Nothing listens on the Mac's loopback.
    Refused,
    /// It could not try.
    Failed,
}

#[must_use]
pub(crate) fn said(answer: u8) -> Said {
    match answer {
        CONNECTED => Said::Connected,
        REFUSED => Said::Refused,
        _ => Said::Failed,
    }
}

/// The connection the helper made for `request` (to the Mac's loopback, or to a zone address); `None` when it did
/// not connect.
pub(super) fn through_helper(request: &[u8]) -> Option<Conn> {
    let socket = rustix::net::socket_with(
        rustix::net::AddressFamily::VSOCK,
        rustix::net::SocketType::STREAM,
        rustix::net::SocketFlags::CLOEXEC,
        None,
    )
    .ok()?;
    let _ = crate::sys::vsock_buffer(socket.as_fd(), VSOCK_BUFFER);
    crate::sys::vsock_connect_host(socket.as_fd(), PORT).ok()?;
    let conn = Conn::from_fd(socket);
    conn.write_all(request).ok()?;
    conn.read_within(Some(ANSWER_WAIT));
    let mut answer = [0u8; 1];
    let read = conn.read(&mut answer).ok()?;
    conn.read_within(None);
    let [byte] = answer;
    (read == 1 && said(byte) == Said::Connected).then_some(conn)
}

/// Carries one accepted container connection, on a thread of its own: `router` and the zone's block are the only
/// destinations served.
pub(crate) fn carry(stream: TcpStream, router: Ipv4Addr) {
    if LIVE.fetch_add(1, Ordering::SeqCst) >= MOST {
        LIVE.fetch_sub(1, Ordering::SeqCst);
        return; // Dropped: the container sees its connection end.
    }
    let spawned = std::thread::Builder::new()
        .name("host-loop".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            serve(stream, router);
            LIVE.fetch_sub(1, Ordering::SeqCst);
        });
    if spawned.is_err() {
        LIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

fn serve(stream: TcpStream, router: Ipv4Addr) {
    // Only what the rule moved here: a connection made to 127.0.0.11 itself has no other original destination.
    let Ok(original) = rustix::net::sockopt::ip_original_dst(&stream) else {
        return;
    };
    let (ip, port) = (*original.ip(), original.port());
    if port == 0 {
        return;
    }
    if ip != router {
        if crate::zone::contains(ip)
            && let Some(conn) = through_helper(&request_zone(ip, port))
        {
            framed(&conn, &stream);
        }
        return;
    }
    let to = SocketAddr::from((router, port));
    // Marked: in the VM's namespace (a `--network host` container's) this connection to the router must not be
    // brought back here by the rule that brought the container's (`dns/sockets.rs`).
    if let Ok(out) = super::marked::tcp(to, NAT_CONNECT) {
        let _ = out.set_nodelay(true);
        return dial::copy(&Conn::from_fd(OwnedFd::from(out)), stream);
    }
    if let Some(conn) = through_helper(&request(port)) {
        framed(&conn, &stream);
    }
}

/// The helper's frames to the container; at their end frame the container's writing ends. `false` if the
/// helper's side ended or failed first.
fn upward(conn: &Conn, container: &TcpStream) -> bool {
    let mut frames = Deframer::new();
    let mut to_container = container;
    let mut buffer = vec![0u8; CHUNK];
    loop {
        let read = match conn.read(&mut buffer) {
            Ok(0) | Err(_) => return false,
            Ok(read) => read,
        };
        let data = buffer.get(..read).unwrap_or_default();
        let fed = frames.feed(data, |payload| to_container.write_all(payload));
        if !matches!(fed, Ok(Ok(_))) {
            return false;
        }
        if frames.ended() {
            let _ = container.shutdown(Shutdown::Write);
            return true;
        }
    }
}

/// The container's bytes to the helper as frames, and their end as the empty frame. Whether the end was written.
fn downward(conn: &Conn, container: &TcpStream) -> bool {
    let mut chunk = vec![0u8; CHUNK];
    let mut out = Vec::with_capacity(CHUNK + 8);
    let mut from_container = container;
    loop {
        // A failed read ends the bytes as their end does.
        let read = from_container.read(&mut chunk).unwrap_or(0);
        out.clear();
        push_frame(&mut out, chunk.get(..read).unwrap_or_default());
        if conn.write_all(&out).is_err() {
            return false;
        }
        if read == 0 {
            return true;
        }
    }
}

/// Both directions, framed, until both ended; then both ends are closed.
fn framed(conn: &Conn, container: &TcpStream) {
    std::thread::scope(|scope| {
        let up = std::thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn_scoped(scope, || {
                if !upward(conn, container) {
                    // The helper's side is gone: the container's ends too, which ends the other direction.
                    let _ = container.shutdown(Shutdown::Both);
                }
            });
        if up.is_err() {
            return;
        }
        if !downward(conn, container) {
            conn.close();
        }
    });
    conn.close();
    let _ = container.shutdown(Shutdown::Both);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_the_version_and_the_port_big_endian() {
        assert_eq!(request(8080), [1, 0x1f, 0x90]);
        assert_eq!(request(65_535), [1, 0xff, 0xff]);
    }

    #[test]
    fn a_zone_request_is_the_version_the_address_and_the_port() {
        assert_eq!(
            request_zone(Ipv4Addr::new(198, 19, 83, 116), 443),
            [2, 198, 19, 83, 116, 0x01, 0xbb]
        );
    }

    #[test]
    fn only_zero_is_connected_and_only_one_is_refused() {
        assert_eq!(said(0), Said::Connected);
        assert_eq!(said(1), Said::Refused);
        for other in 2..=255 {
            assert_eq!(said(other), Said::Failed);
        }
    }
}
