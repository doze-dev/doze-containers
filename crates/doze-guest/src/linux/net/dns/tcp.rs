//! The server over TCP: one thread per client (at most [`MAX_TCP_CLIENTS`]), each message length-prefixed,
//! and a question the view does not answer asked of the resolvers over TCP too.

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use doze_runspec::net::{MAX_TCP, Query, Rcode, build_response};
use rustix::event::{PollFd, PollFlags, poll};

use super::{Shared, UPSTREAM_WAIT, Way, declined, inside, random_u16};

/// The most TCP clients served at once, per container.
const MAX_TCP_CLIENTS: usize = 16;

fn read_message(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut length = [0u8; 2];
    stream.read_exact(&mut length)?;
    let mut packet = vec![0u8; usize::from(u16::from_be_bytes(length))];
    stream.read_exact(&mut packet)?;
    Ok(packet)
}

fn write_message(stream: &mut TcpStream, packet: &[u8]) -> io::Result<()> {
    let length = u16::try_from(packet.len()).map_err(|_| io::ErrorKind::InvalidData)?;
    let mut framed = length.to_be_bytes().to_vec();
    framed.extend_from_slice(packet);
    stream.write_all(&framed)
}

/// Asks the resolvers over TCP, each for 4 s, under a random id. One that refuses or fails is passed over, and its
/// reply is the answer when none after it has a better one; `None` when none answered.
fn ask_tcp(packet: &[u8], query: &Query, resolvers: &[IpAddr], shared: &Shared) -> Option<Vec<u8>> {
    let mut last = None;
    for resolver in resolvers {
        let way = shared.way(*resolver);
        if let Way::Mac(host) = way {
            match host.ask_wait(query, UPSTREAM_WAIT, shared.router) {
                Some(reply) if declined(&reply) => last = Some(reply),
                Some(reply) => return Some(reply),
                None => {}
            }
            continue;
        }
        let sent_id = random_u16().to_be_bytes();
        let mut ours = packet.to_vec();
        ours.get_mut(..2)?.copy_from_slice(&sent_id);
        let to = SocketAddr::new(*resolver, 53);
        let connect = || super::super::marked::tcp(to, UPSTREAM_WAIT);
        let asked = match way {
            Way::Inside(netns) => inside(netns, connect),
            _ => connect(),
        }
        .and_then(|mut stream| {
            stream.set_read_timeout(Some(UPSTREAM_WAIT))?;
            stream.set_write_timeout(Some(UPSTREAM_WAIT))?;
            write_message(&mut stream, &ours)?;
            read_message(&mut stream)
        });
        if let Ok(mut reply) = asked
            && reply.get(..2) == Some(&sent_id[..])
        {
            reply.get_mut(..2)?.copy_from_slice(packet.get(..2)?);
            if !declined(&reply) {
                return Some(reply);
            }
            last = Some(reply);
        }
    }
    last
}

fn tcp_client(mut stream: TcpStream, shared: &Shared) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    while let Ok(packet) = read_message(&mut stream) {
        let response = match shared.decide(&packet, MAX_TCP) {
            Ok(response) => response,
            Err((query, view)) => {
                // In the VM the Mac answers what goes to the VM's resolvers (`hostdns`).
                let host = view
                    .upstream
                    .is_empty()
                    .then(super::super::hostdns::host)
                    .flatten()
                    .filter(|h| h.available());
                let asked = match host {
                    Some(host) => host.ask_wait(&query, UPSTREAM_WAIT, shared.router),
                    None => ask_tcp(&packet, &query, &shared.upstream(&view), shared),
                };
                asked.unwrap_or_else(|| build_response(&query, Rcode::ServFail, &[], MAX_TCP))
            }
        };
        if write_message(&mut stream, &response).is_err() {
            break;
        }
    }
}

/// Serves the DNS listener, and the listener of connections to the Mac (`hostloop`) when there is one: one
/// thread for both, which waits in `poll` while nothing comes.
pub(super) fn serve_tcp(
    listener: &TcpListener,
    host: Option<&(TcpListener, Ipv4Addr)>,
    shared: &Arc<Shared>,
    stop: &OwnedFd,
) {
    loop {
        let mut fds = vec![
            PollFd::new(stop, PollFlags::IN),
            PollFd::new(listener, PollFlags::IN),
        ];
        if let Some((host, _)) = host {
            fds.push(PollFd::new(host, PollFlags::IN));
        }
        if poll(&mut fds, None).is_err() {
            continue;
        }
        let ready: Vec<bool> = fds.iter().map(|fd| !fd.revents().is_empty()).collect();
        if ready.first() == Some(&true) {
            return;
        }
        if let Some((host, mac)) = host
            && ready.get(2) == Some(&true)
            && let Ok((stream, _)) = host.accept()
        {
            super::super::hostloop::carry(stream, *mac);
        }
        if ready.get(1) != Some(&true) {
            continue;
        }
        let Ok((stream, _)) = listener.accept() else {
            continue;
        };
        if shared.tcp_clients.fetch_add(1, Ordering::SeqCst) >= MAX_TCP_CLIENTS {
            shared.tcp_clients.fetch_sub(1, Ordering::SeqCst);
            continue; // Dropped: the client sees the connection close and asks again.
        }
        let shared = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("dns-tcp-client".into())
            .spawn(move || {
                tcp_client(stream, &shared);
                shared.tcp_clients.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            // The closure was dropped with its count taken; give it back.
        }
    }
}
