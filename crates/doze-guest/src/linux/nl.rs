//! A route-netlink socket: requests go out, acknowledgements and answers come back. The socket belongs to the
//! network namespace of the thread that opened it, for as long as it lives.

use std::io;
use std::os::fd::OwnedFd;

use rustix::net::{
    AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, recv, send, socket_with,
};

use crate::netlink::replies::{self, Link, NLMSG_DONE, messages};
use crate::netlink::rtnl;

/// A `NETLINK_ROUTE` socket and the next sequence number.
#[derive(Debug)]
pub(crate) struct Rtnl {
    socket: OwnedFd,
    seq: u32,
}

impl Rtnl {
    /// Opens one in the calling thread's network namespace.
    pub(crate) fn open() -> io::Result<Self> {
        // Protocol 0 is NETLINK_ROUTE.
        Ok(Self {
            socket: socket_with(
                AddressFamily::NETLINK,
                SocketType::RAW,
                SocketFlags::CLOEXEC,
                None,
            )?,
            seq: 1,
        })
    }

    fn exchange(&mut self, request: &[u8], mut each: impl FnMut(u16, &[u8])) -> io::Result<()> {
        send(&self.socket, request, SendFlags::empty())?;
        let mut buffer = vec![0u8; 32 * 1024];
        loop {
            let (read, _) = recv(&self.socket, &mut buffer, RecvFlags::empty())?;
            let all = messages(buffer.get(..read).unwrap_or_default());
            if all.is_empty() {
                return Err(io::Error::other(
                    "the kernel's netlink reply could not be read",
                ));
            }
            for message in all {
                match message.ack() {
                    Some(Ok(())) => return Ok(()),
                    Some(Err(errno)) => return Err(io::Error::from_raw_os_error(errno)),
                    None if message.kind == NLMSG_DONE => return Ok(()),
                    None => each(message.kind, message.payload),
                }
            }
            // A single object (the answer to a GET without DUMP) is not followed by anything.
            let flags = request
                .get(6..8)
                .and_then(|two| two.try_into().ok())
                .map_or(0, u16::from_ne_bytes);
            if flags & (crate::netlink::NLM_F_DUMP | crate::netlink::NLM_F_ACK) == 0 {
                return Ok(());
            }
        }
    }

    /// Sends the request `build` makes for the next sequence number and waits for the kernel's verdict.
    ///
    /// # Errors
    /// The kernel's refusal, as its errno.
    pub(crate) fn call(&mut self, build: impl FnOnce(u32) -> Vec<u8>) -> io::Result<()> {
        self.seq = self.seq.wrapping_add(1);
        let request = build(self.seq);
        self.exchange(&request, |_, _| {})
    }

    /// The interface called `name`, or `None` if there is none.
    pub(crate) fn link(&mut self, name: &str) -> io::Result<Option<Link>> {
        self.seq = self.seq.wrapping_add(1);
        let mut found = None;
        match self.exchange(&rtnl::get_link(self.seq, name), |_, payload| {
            found = replies::link(payload)
        }) {
            Ok(()) => Ok(found),
            Err(error) if error.raw_os_error() == Some(19) => Ok(None), // ENODEV
            Err(error) => Err(error),
        }
    }

    /// Every interface of the namespace.
    pub(crate) fn links(&mut self) -> io::Result<Vec<Link>> {
        self.seq = self.seq.wrapping_add(1);
        let mut all = Vec::new();
        self.exchange(&rtnl::dump_links(self.seq), |_, payload| {
            all.extend(replies::link(payload))
        })?;
        Ok(all)
    }
}
