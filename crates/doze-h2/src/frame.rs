//! HTTP/2 frames (RFC 9113, sections 4 and 6): the 9-byte head, each type's payload read with its size and
//! stream rules, and the writers of the frames this crate sends.

pub mod write;

use crate::error::{Error, Fault, Reason};

/// Bytes of a frame's head.
pub const HEAD_LEN: usize = 9;
/// The largest payload a peer may send before it is told otherwise, and the largest this crate ever accepts.
pub const DEFAULT_MAX_FRAME: u32 = 16_384;
/// The largest value SETTINGS_MAX_FRAME_SIZE may take.
pub const MAX_MAX_FRAME: u32 = (1 << 24) - 1;
/// The largest flow-control window.
pub const MAX_WINDOW: i64 = (1 << 31) - 1;

pub const DATA: u8 = 0;
pub const HEADERS: u8 = 1;
pub const PRIORITY: u8 = 2;
pub const RST_STREAM: u8 = 3;
pub const SETTINGS: u8 = 4;
pub const PUSH_PROMISE: u8 = 5;
pub const PING: u8 = 6;
pub const GOAWAY: u8 = 7;
pub const WINDOW_UPDATE: u8 = 8;
pub const CONTINUATION: u8 = 9;

pub const END_STREAM: u8 = 0x1;
pub const ACK: u8 = 0x1;
pub const END_HEADERS: u8 = 0x4;
pub const PADDED: u8 = 0x8;
pub const PRIORITY_FLAG: u8 = 0x20;

pub const SETTINGS_HEADER_TABLE_SIZE: u16 = 1;
pub const SETTINGS_ENABLE_PUSH: u16 = 2;
pub const SETTINGS_MAX_CONCURRENT_STREAMS: u16 = 3;
pub const SETTINGS_INITIAL_WINDOW_SIZE: u16 = 4;
pub const SETTINGS_MAX_FRAME_SIZE: u16 = 5;
pub const SETTINGS_MAX_HEADER_LIST_SIZE: u16 = 6;

/// A frame's head.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Head {
    pub length: u32,
    pub kind: u8,
    pub flags: u8,
    /// The stream, without the reserved bit.
    pub stream: u32,
}

impl Head {
    #[must_use]
    pub fn parse(bytes: &[u8; HEAD_LEN]) -> Head {
        let [l0, l1, l2, kind, flags, s0, s1, s2, s3] = *bytes;
        Head {
            length: u32::from_be_bytes([0, l0, l1, l2]),
            kind,
            flags,
            stream: u32::from_be_bytes([s0, s1, s2, s3]) & 0x7fff_ffff,
        }
    }

    fn has(self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

/// A frame, its payload borrowed. Padding and the priority fields of HEADERS are already taken off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame<'a> {
    Data {
        stream: u32,
        data: &'a [u8],
        end_stream: bool,
        /// What the frame counts against the flow-control windows: its whole payload, padding included.
        flow: u32,
    },
    Headers {
        stream: u32,
        fragment: &'a [u8],
        end_stream: bool,
        end_headers: bool,
    },
    /// Read for its size and stream only: priorities are not kept.
    Priority {
        stream: u32,
    },
    RstStream {
        stream: u32,
        reason: Reason,
    },
    Settings {
        ack: bool,
        entries: Vec<(u16, u32)>,
    },
    PushPromise {
        stream: u32,
    },
    Ping {
        ack: bool,
        payload: [u8; 8],
    },
    /// The debug data is dropped.
    GoAway {
        last_stream: u32,
        reason: Reason,
    },
    WindowUpdate {
        stream: u32,
        increment: u32,
    },
    Continuation {
        stream: u32,
        fragment: &'a [u8],
        end_headers: bool,
    },
    /// A type this crate does not know: to be ignored (RFC 9113, 4.1).
    Unknown {
        kind: u8,
        stream: u32,
    },
}

fn frame_size(what: &'static str) -> Fault {
    Fault::Connection(Error::new(Reason::FRAME_SIZE, what))
}

fn be32(bytes: &[u8]) -> Option<u32> {
    bytes.first_chunk::<4>().map(|b| u32::from_be_bytes(*b))
}

/// The payload without its padding (RFC 9113, 6.1): the first byte says how many bytes at the end are padding.
fn unpad(head: Head, payload: &[u8]) -> Result<&[u8], Fault> {
    if !head.has(PADDED) {
        return Ok(payload);
    }
    let Some((&pad, rest)) = payload.split_first() else {
        return Err(frame_size("a padded frame with no pad length"));
    };
    let keep = rest
        .len()
        .checked_sub(usize::from(pad))
        .ok_or(Error::protocol("more padding than payload"))?;
    Ok(rest.get(..keep).unwrap_or_default())
}

/// Reads the frame `head` announces from its whole `payload` (`head.length` bytes; the caller has checked the
/// length against its own limit).
///
/// # Errors
/// A size, a stream number or a value RFC 9113 forbids for the frame's type.
// fuzz:parser fuzz_frame
pub fn parse(head: Head, payload: &[u8]) -> Result<Frame<'_>, Fault> {
    let stream = head.stream;
    placed(head)?;
    match head.kind {
        DATA => Ok(Frame::Data {
            stream,
            data: unpad(head, payload)?,
            end_stream: head.has(END_STREAM),
            flow: head.length,
        }),
        HEADERS => headers(head, payload),
        PRIORITY if payload.len() != 5 => Err(Fault::Stream {
            stream,
            reason: Reason::FRAME_SIZE,
        }),
        PRIORITY => Ok(Frame::Priority { stream }),
        RST_STREAM => match (payload.len(), be32(payload)) {
            (4, Some(code)) => Ok(Frame::RstStream {
                stream,
                reason: Reason(code),
            }),
            _ => Err(frame_size("RST_STREAM is 4 bytes")),
        },
        SETTINGS => settings(head, payload),
        PUSH_PROMISE => Ok(Frame::PushPromise { stream }),
        PING => match <[u8; 8]>::try_from(payload) {
            Ok(payload) => Ok(Frame::Ping {
                ack: head.has(ACK),
                payload,
            }),
            Err(_) => Err(frame_size("PING is 8 bytes")),
        },
        GOAWAY => go_away(payload),
        WINDOW_UPDATE => window_update(stream, payload),
        CONTINUATION => Ok(Frame::Continuation {
            stream,
            fragment: payload,
            end_headers: head.has(END_HEADERS),
        }),
        kind => Ok(Frame::Unknown { kind, stream }),
    }
}

/// A frame of the connection is on stream 0, and a frame of a stream is not (RFC 9113, 6).
fn placed(head: Head) -> Result<(), Fault> {
    let of_connection = match head.kind {
        SETTINGS | PING | GOAWAY => true,
        DATA | HEADERS | PRIORITY | RST_STREAM | CONTINUATION => false,
        _ => return Ok(()),
    };
    match of_connection == (head.stream == 0) {
        true => Ok(()),
        false => Err(Error::protocol("a frame on a stream its type may not be on").into()),
    }
}

fn headers(head: Head, payload: &[u8]) -> Result<Frame<'_>, Fault> {
    let mut fragment = unpad(head, payload)?;
    if head.has(PRIORITY_FLAG) {
        fragment = fragment
            .get(5..)
            .ok_or_else(|| frame_size("HEADERS too short for its priority"))?;
    }
    Ok(Frame::Headers {
        stream: head.stream,
        fragment,
        end_stream: head.has(END_STREAM),
        end_headers: head.has(END_HEADERS),
    })
}

fn go_away(payload: &[u8]) -> Result<Frame<'_>, Fault> {
    match (be32(payload), payload.get(4..).and_then(be32)) {
        (Some(last), Some(code)) => Ok(Frame::GoAway {
            last_stream: last & 0x7fff_ffff,
            reason: Reason(code),
        }),
        _ => Err(frame_size("GOAWAY is at least 8 bytes")),
    }
}

fn settings(head: Head, payload: &[u8]) -> Result<Frame<'_>, Fault> {
    if head.has(ACK) {
        return match payload.len() {
            0 => Ok(Frame::Settings {
                ack: true,
                entries: Vec::new(),
            }),
            _ => Err(frame_size("a SETTINGS acknowledgement with a payload")),
        };
    }
    let (entries, rest) = payload.as_chunks::<6>();
    if !rest.is_empty() {
        return Err(frame_size("SETTINGS is a multiple of 6 bytes"));
    }
    let entries = entries
        .iter()
        .map(|&[i0, i1, v0, v1, v2, v3]| {
            (
                u16::from_be_bytes([i0, i1]),
                u32::from_be_bytes([v0, v1, v2, v3]),
            )
        })
        .collect();
    Ok(Frame::Settings {
        ack: false,
        entries,
    })
}

fn window_update(stream: u32, payload: &[u8]) -> Result<Frame<'_>, Fault> {
    let increment = match (payload.len(), be32(payload)) {
        (4, Some(n)) => n & 0x7fff_ffff,
        _ => return Err(frame_size("WINDOW_UPDATE is 4 bytes")),
    };
    match (increment, stream) {
        (0, 0) => Err(Fault::Connection(Error::protocol(
            "a window increment of 0",
        ))),
        (0, _) => Err(Fault::Stream {
            stream,
            reason: Reason::PROTOCOL,
        }),
        _ => Ok(Frame::WindowUpdate { stream, increment }),
    }
}
