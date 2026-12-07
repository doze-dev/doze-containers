//! HTTP/2 for a relay, by hand and blocking: frames (RFC 9113), HPACK (RFC 7541), one connection's state with
//! its flow control ([`Endpoint`], no I/O), and that state driven over a byte stream by the caller's own
//! threads ([`io`]). See `NOTES.md` for what is left out.

pub mod endpoint;
pub mod error;
pub mod frame;
pub mod grpc;
pub mod hpack;
pub mod io;
pub mod relay;

pub use endpoint::{Config, Endpoint, Event, Refused, Role, Sent};
pub use error::{Error, Reason};
pub use hpack::Field;
