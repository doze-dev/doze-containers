//! Error codes (RFC 9113, section 7) and the two kinds of failure: of the connection, and of one stream.

use std::fmt;

/// An HTTP/2 error code. Codes this crate does not name are kept as they came.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Reason(pub u32);

impl Reason {
    pub const NO_ERROR: Reason = Reason(0);
    pub const PROTOCOL: Reason = Reason(1);
    pub const INTERNAL: Reason = Reason(2);
    pub const FLOW_CONTROL: Reason = Reason(3);
    pub const STREAM_CLOSED: Reason = Reason(5);
    pub const FRAME_SIZE: Reason = Reason(6);
    pub const REFUSED_STREAM: Reason = Reason(7);
    pub const CANCEL: Reason = Reason(8);
    pub const COMPRESSION: Reason = Reason(9);
    pub const ENHANCE_YOUR_CALM: Reason = Reason(11);

    fn name(self) -> Option<&'static str> {
        Some(match self.0 {
            0 => "NO_ERROR",
            1 => "PROTOCOL_ERROR",
            2 => "INTERNAL_ERROR",
            3 => "FLOW_CONTROL_ERROR",
            4 => "SETTINGS_TIMEOUT",
            5 => "STREAM_CLOSED",
            6 => "FRAME_SIZE_ERROR",
            7 => "REFUSED_STREAM",
            8 => "CANCEL",
            9 => "COMPRESSION_ERROR",
            10 => "CONNECT_ERROR",
            11 => "ENHANCE_YOUR_CALM",
            12 => "INADEQUATE_SECURITY",
            13 => "HTTP_1_1_REQUIRED",
            _ => return None,
        })
    }
}

impl fmt::Debug for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.name() {
            Some(name) => f.write_str(name),
            None => write!(f, "error code {:#x}", self.0),
        }
    }
}

/// A failure of the whole connection: the peer is sent a GOAWAY with `reason` and nothing more is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub reason: Reason,
    /// What was wrong, for a log.
    pub what: &'static str,
}

impl Error {
    pub(crate) const fn new(reason: Reason, what: &'static str) -> Error {
        Error { reason, what }
    }

    pub(crate) const fn protocol(what: &'static str) -> Error {
        Error::new(Reason::PROTOCOL, what)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "HTTP/2 {:?}: {}", self.reason, self.what)
    }
}

impl std::error::Error for Error {}

/// What a frame that cannot be taken does: ends the connection, or only its stream (an RST_STREAM is sent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    Connection(Error),
    Stream { stream: u32, reason: Reason },
}

impl From<Error> for Fault {
    fn from(e: Error) -> Fault {
        Fault::Connection(e)
    }
}
