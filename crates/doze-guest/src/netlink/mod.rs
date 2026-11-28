//! Netlink messages as bytes: built here, pure, so that sending them needs no unsafe code and every message is
//! tested by decoding what was built. [`Message`] is one `nlmsghdr` and what follows it; [`rtnl`] has the
//! route-netlink requests the agent makes (links, addresses, routes); [`replies`] reads what the kernel answers.
//!
//! Everything is in native byte order except where the kernel wants network order (addresses, and attributes
//! marked so).

pub mod replies;
pub mod rtnl;

pub use replies::ack;
pub use rtnl::link_up;

/// A request, as opposed to a notification.
pub const NLM_F_REQUEST: u16 = 0x01;
/// The kernel acknowledges it with an `NLMSG_ERROR` of zero.
pub const NLM_F_ACK: u16 = 0x04;
/// Every object of the kind, not one (`NLM_F_ROOT | NLM_F_MATCH`).
pub const NLM_F_DUMP: u16 = 0x300;
/// For a `NEW` request: fail if it exists.
pub const NLM_F_EXCL: u16 = 0x200;
/// For a `NEW` request: create it if it does not exist.
pub const NLM_F_CREATE: u16 = 0x400;
/// For a `NEW` request: replace it if it exists.
pub const NLM_F_REPLACE: u16 = 0x100;
/// An attribute that holds attributes.
pub const NLA_F_NESTED: u16 = 0x8000;

/// One netlink message under construction: the 16-byte header, a fixed part, then attributes, each padded to
/// four bytes. Lengths are filled in as the pieces are closed.
#[derive(Debug, Clone)]
pub struct Message {
    bytes: Vec<u8>,
}

impl Message {
    /// A message of `kind` with `flags` and sequence number `seq`, from port 0 (the kernel fills in ours).
    #[must_use]
    pub fn new(kind: u16, flags: u16, seq: u32) -> Self {
        let mut bytes = Vec::with_capacity(64);
        bytes.extend_from_slice(&0u32.to_ne_bytes()); // nlmsg_len, set by `finish`
        bytes.extend_from_slice(&kind.to_ne_bytes());
        bytes.extend_from_slice(&flags.to_ne_bytes());
        bytes.extend_from_slice(&seq.to_ne_bytes());
        bytes.extend_from_slice(&0u32.to_ne_bytes()); // nlmsg_pid
        Self { bytes }
    }

    /// Appends raw bytes (the fixed structure after the header), padded to four.
    #[must_use]
    pub fn fixed(mut self, bytes: &[u8]) -> Self {
        self.bytes.extend_from_slice(bytes);
        self.pad();
        self
    }

    fn pad(&mut self) {
        while !self.bytes.len().is_multiple_of(4) {
            self.bytes.push(0);
        }
    }

    /// Appends one attribute: length, type, value, padding. A value too long for the 16-bit length is cut
    /// (nothing the agent sends is near it).
    #[must_use]
    pub fn attr(mut self, kind: u16, value: &[u8]) -> Self {
        let value = value.get(..65_531).unwrap_or(value);
        let length = u16::try_from(value.len() + 4).unwrap_or(u16::MAX);
        self.bytes.extend_from_slice(&length.to_ne_bytes());
        self.bytes.extend_from_slice(&kind.to_ne_bytes());
        self.bytes.extend_from_slice(value);
        self.pad();
        self
    }

    /// A string attribute, with its terminating NUL.
    #[must_use]
    pub fn text(self, kind: u16, value: &str) -> Self {
        let mut bytes = value.as_bytes().to_vec();
        bytes.push(0);
        self.attr(kind, &bytes)
    }

    /// A 32-bit attribute in native order.
    #[must_use]
    pub fn u32(self, kind: u16, value: u32) -> Self {
        self.attr(kind, &value.to_ne_bytes())
    }

    /// An attribute whose value is whatever `inner` appends: its length is set when `inner` returns.
    #[must_use]
    pub fn nest(mut self, kind: u16, inner: impl FnOnce(Self) -> Self) -> Self {
        let at = self.bytes.len();
        self.bytes.extend_from_slice(&0u16.to_ne_bytes());
        self.bytes.extend_from_slice(&kind.to_ne_bytes());
        let mut done = inner(self);
        let length = u16::try_from(done.bytes.len() - at).unwrap_or(u16::MAX);
        if let Some(slot) = done.bytes.get_mut(at..at + 2) {
            slot.copy_from_slice(&length.to_ne_bytes());
        }
        done.pad();
        done
    }

    /// The finished message, its length written.
    #[must_use]
    pub fn finish(mut self) -> Vec<u8> {
        let length = u32::try_from(self.bytes.len()).unwrap_or(u32::MAX);
        if let Some(slot) = self.bytes.get_mut(0..4) {
            slot.copy_from_slice(&length.to_ne_bytes());
        }
        self.bytes
    }
}
