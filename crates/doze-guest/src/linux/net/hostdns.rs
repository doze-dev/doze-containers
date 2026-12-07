//! The VM's names, resolved by the Mac: the questions containers pass on go over vsock to the helper (`doze-vmm`),
//! which asks the Mac's own resolver and sends back its whole answer.
//!
//! Why: the Mac's DNS proxy behind Virtualization.framework's NAT (the router the lease names) answers nothing for
//! about 2.3 s after every boot of the VM, so the first container after a wake waited 2.5 s for its first name.
//! The Mac's resolver also knows what the VM cannot: split DNS, a VPN's domains, `/etc/resolver` (`.doze` names),
//! search domains. Nothing of the VM's network is needed, so a question asked at the first moment of a boot is
//! answered then.
//!
//! The wire, one connection kept, both ways frames of a 2-byte big-endian length and that many bytes:
//!
//! - a question: tag (2 bytes, ours, to match the answer), type (2), class (2), then the name, dotted, in
//!   printable ASCII, at most 253 bytes;
//! - an answer: tag (2), then a whole DNS message (any id: ours is put in its place).
//!
//! The helper answers every question it reads, SERVFAIL if its resolver has not answered within its deadline.
//! A connection that ends ends the questions waiting on it: each is answered SERVFAIL by its own deadline here.
//! When there is no helper to connect to (an agent outside a VM, an older helper) nothing is sent this way, and
//! questions go to the VM's resolvers as before.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::net::{SocketAddr, UdpSocket};
use std::os::fd::AsFd;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use doze_runspec::net::Query;

/// The helper's vsock port for questions.
pub(crate) const PORT: u32 = 10_243;
/// The longest name sent.
const MOST_NAME: usize = 253;

/// Where an answer goes: a forward's own socket, and the id the forward sent under.
struct Waiting {
    reply_to: SocketAddr,
    id: u16,
}

#[derive(Default)]
struct Inner {
    conn: Option<Arc<File>>,
    /// No helper answered a connection: questions go to the VM's resolvers.
    absent: bool,
    next: u16,
    waiting: HashMap<u16, Waiting>,
}

/// The connection to the helper, shared by every container's DNS server.
pub(crate) struct HostDns {
    inner: Mutex<Inner>,
    /// What answers are handed to forwards from (loopback, in the agent's namespace).
    /// Made with the first connection: an agent with no helper keeps no descriptor for it.
    sender: OnceLock<UdpSocket>,
}

static HOST: OnceLock<Option<HostDns>> = OnceLock::new();

/// The helper's resolver, in the VM; `None` on a Linux host.
pub(crate) fn host() -> Option<&'static HostDns> {
    HOST.get_or_init(|| {
        if crate::linux::on_host() {
            return None;
        }
        Some(HostDns {
            inner: Mutex::default(),
            sender: OnceLock::new(),
        })
    })
    .as_ref()
}

/// A question as the helper reads it, or `None` for a name that cannot be sent (too long, not printable).
#[must_use]
pub(crate) fn question(tag: u16, query: &Query) -> Option<Vec<u8>> {
    let name = query.name.as_bytes();
    let printable = name.iter().all(|b| b.is_ascii_graphic());
    if name.len() > MOST_NAME || !printable {
        return None;
    }
    let body = 6 + name.len();
    let mut out = Vec::with_capacity(2 + body);
    out.extend_from_slice(&u16::try_from(body).ok()?.to_be_bytes());
    out.extend_from_slice(&tag.to_be_bytes());
    out.extend_from_slice(&query.qtype.to_be_bytes());
    out.extend_from_slice(&query.qclass.to_be_bytes());
    out.extend_from_slice(name);
    Some(out)
}

fn connect() -> Option<File> {
    let socket = rustix::net::socket(
        rustix::net::AddressFamily::VSOCK,
        rustix::net::SocketType::STREAM,
        None,
    )
    .ok()?;
    crate::sys::vsock_connect_host(socket.as_fd(), PORT).ok()?;
    Some(File::from(socket))
}

impl HostDns {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether questions go to the helper: a connection is there or can be made.
    pub(crate) fn available(&'static self) -> bool {
        let mut inner = self.lock();
        if inner.conn.is_some() {
            return true;
        }
        if inner.absent {
            return false;
        }
        let sender = || {
            let bound = self.sender.get().is_some()
                || UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                    .is_ok_and(|s| self.sender.set(s).is_ok() || self.sender.get().is_some());
            bound.then_some(())
        };
        match connect().filter(|_| sender().is_some()) {
            Some(conn) => {
                let conn = Arc::new(conn);
                inner.conn = Some(Arc::clone(&conn));
                drop(inner);
                let _ = std::thread::Builder::new()
                    .name("dns-host".into())
                    .stack_size(128 * 1024)
                    .spawn(move || self.read(&conn));
                true
            }
            None => {
                inner.absent = true;
                false
            }
        }
    }

    /// Sends `query` to the helper; its answer comes to `reply_to` under `id`. `false` when it was not sent.
    pub(crate) fn ask(&'static self, query: &Query, id: u16, reply_to: SocketAddr) -> bool {
        if !self.available() {
            return false;
        }
        let mut inner = self.lock();
        let mut tag = inner.next;
        while inner.waiting.contains_key(&tag) {
            tag = tag.wrapping_add(1);
        }
        inner.next = tag.wrapping_add(1);
        let (Some(frame), Some(conn)) = (question(tag, query), inner.conn.clone()) else {
            return false;
        };
        inner.waiting.insert(tag, Waiting { reply_to, id });
        if (&*conn).write_all(&frame).is_err() {
            inner.waiting.remove(&tag);
            inner.conn = None;
            return false;
        }
        true
    }

    /// Asks and waits, at most `wait`, for the answer under the query's own id (a question over TCP).
    pub(crate) fn ask_wait(
        &'static self,
        query: &Query,
        wait: std::time::Duration,
    ) -> Option<Vec<u8>> {
        let socket = UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0)).ok()?;
        socket.set_read_timeout(Some(wait)).ok()?;
        if !self.ask(query, query.id, socket.local_addr().ok()?) {
            return None;
        }
        let mut buffer = vec![0u8; 65_536];
        let read = socket.recv(&mut buffer).ok()?;
        buffer.truncate(read);
        Some(buffer)
    }

    /// The helper's answers, each to its forward, until the connection ends.
    fn read(&self, conn: &File) {
        let mut reader = conn;
        loop {
            let mut length = [0u8; 2];
            if reader.read_exact(&mut length).is_err() {
                break;
            }
            let mut frame = vec![0u8; usize::from(u16::from_be_bytes(length))];
            if reader.read_exact(&mut frame).is_err() {
                break;
            }
            let Some((tag, message)) = frame.split_first_chunk::<2>() else {
                continue;
            };
            let waiting = self.lock().waiting.remove(&u16::from_be_bytes(*tag));
            let (Some(waiting), true) = (waiting, message.len() >= 12) else {
                continue;
            };
            let mut message = message.to_vec();
            if let Some(id) = message.get_mut(..2) {
                id.copy_from_slice(&waiting.id.to_be_bytes());
            }
            if let Some(sender) = self.sender.get() {
                let _ = sender.send_to(&message, waiting.reply_to);
            }
        }
        let mut inner = self.lock();
        inner.conn = None;
        inner.waiting.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(name: &str, qtype: u16) -> Query {
        let mut packet = vec![0, 7, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        for label in name.split('.') {
            packet.push(u8::try_from(label.len()).unwrap_or(63).min(63));
            packet.extend(label.bytes().take(63));
        }
        packet.extend([0, (qtype >> 8) as u8, qtype as u8, 0, 1]);
        match doze_runspec::net::parse_query(&packet) {
            Ok(query) => query,
            Err(_) => unreachable!("a query the test made"),
        }
    }

    #[test]
    fn a_question_is_its_length_tag_type_class_and_name() {
        let framed = question(0x0102, &query("registry-1.docker.io", 28));
        let mut want = vec![0, 26, 1, 2, 0, 28, 0, 1];
        want.extend_from_slice(b"registry-1.docker.io");
        assert_eq!(framed, Some(want));
    }

    #[test]
    fn the_longest_name_a_query_can_have_is_sent() {
        // 127 labels of one letter: 253 bytes dotted, the longest a name is (a longer one is no query at all, and
        // the query reader shows an unprintable byte as `?`, so `question` refusing either is only a guard).
        let longest = vec!["a"; 127].join(".");
        assert_eq!(longest.len(), 253);
        assert!(question(1, &query(&longest, 1)).is_some());
    }
}
