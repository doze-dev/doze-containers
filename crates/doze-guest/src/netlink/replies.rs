//! Reading what the kernel sends back on a netlink socket.

/// `NLMSG_ERROR`: an acknowledgement (error 0) or a refusal.
pub const NLMSG_ERROR: u16 = 2;
/// `NLMSG_DONE`: the end of a dump.
pub const NLMSG_DONE: u16 = 3;

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// One message of a reply: its type, flags, sequence number and what follows the header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reply<'a> {
    /// `nlmsg_type`.
    pub kind: u16,
    /// `nlmsg_flags`.
    pub flags: u16,
    /// `nlmsg_seq`: the request it answers.
    pub seq: u32,
    /// Everything after the 16-byte header.
    pub payload: &'a [u8],
}

impl Reply<'_> {
    /// For an `NLMSG_ERROR`: `Ok` when the error is 0 (an acknowledgement), the errno otherwise. `None` for
    /// any other message.
    #[must_use]
    pub fn ack(&self) -> Option<Result<(), i32>> {
        if self.kind != NLMSG_ERROR {
            return None;
        }
        let error = i32::from_ne_bytes(self.payload.get(..4)?.try_into().ok()?);
        Some(if error == 0 {
            Ok(())
        } else {
            Err(error.saturating_neg())
        })
    }
}

/// Splits what one `recv` returned into its messages. A truncated or nonsensical tail ends the list.
#[must_use]
pub fn messages(mut bytes: &[u8]) -> Vec<Reply<'_>> {
    let mut out = Vec::new();
    while let (Some(length), Some(kind), Some(flags), Some(seq)) = (
        u32_at(bytes, 0),
        u16_at(bytes, 4),
        u16_at(bytes, 6),
        u32_at(bytes, 8),
    ) {
        let length = length as usize;
        let Some(payload) = bytes.get(16..length) else {
            break;
        };
        out.push(Reply {
            kind,
            flags,
            seq,
            payload,
        });
        let next = length.next_multiple_of(4);
        bytes = bytes.get(next..).unwrap_or_default();
    }
    out
}

/// The attributes in `bytes`: (type without the nested and byte-order flags, value). A truncated tail ends
/// the list.
#[must_use]
pub fn attributes(mut bytes: &[u8]) -> Vec<(u16, &[u8])> {
    let mut out = Vec::new();
    while let (Some(length), Some(kind)) = (u16_at(bytes, 0), u16_at(bytes, 2)) {
        let length = usize::from(length);
        let Some(value) = bytes.get(4..length) else {
            break;
        };
        out.push((kind & 0x3fff, value));
        bytes = bytes.get(length.next_multiple_of(4)..).unwrap_or_default();
    }
    out
}

/// Reads the kernel's acknowledgement in the first message of `reply`: `Ok` for error 0, the errno otherwise,
/// and `None` for a reply that is not an acknowledgement.
#[must_use]
pub fn ack(reply: &[u8]) -> Option<Result<(), i32>> {
    messages(reply).first()?.ack()
}

/// A network interface as `RTM_NEWLINK` describes it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Link {
    /// Its index.
    pub index: u32,
    /// Its name.
    pub name: String,
    /// `IFF_*` flags; bit 0 is "up".
    pub flags: u32,
    /// Its Ethernet address, when it has one.
    pub mac: Option<[u8; 6]>,
    /// Its MTU.
    pub mtu: u32,
    /// The index of the bridge it is a port of, or 0.
    pub master: u32,
    /// Its kind (`bridge`, `veth`), when the kernel says.
    pub kind: String,
}

fn text(value: &[u8]) -> String {
    let end = value.iter().position(|b| *b == 0).unwrap_or(value.len());
    String::from_utf8_lossy(value.get(..end).unwrap_or_default()).into_owned()
}

/// Reads an `RTM_NEWLINK` payload (an `ifinfomsg` and attributes).
#[must_use]
pub fn link(payload: &[u8]) -> Option<Link> {
    let mut link = Link {
        index: u32_at(payload, 4)?,
        flags: u32_at(payload, 8)?,
        ..Link::default()
    };
    for (kind, value) in attributes(payload.get(16..)?) {
        match kind {
            1 => link.mac = value.try_into().ok(),
            3 => link.name = text(value),
            4 => link.mtu = u32_at(value, 0).unwrap_or(0),
            10 => link.master = u32_at(value, 0).unwrap_or(0),
            18 => {
                let info = attributes(value);
                link.kind = info
                    .iter()
                    .find(|(k, _)| *k == 1)
                    .map(|(_, v)| text(v))
                    .unwrap_or_default();
            }
            _ => {}
        }
    }
    Some(link)
}
