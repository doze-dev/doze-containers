//! What the relay asks of its caller.

use crate::Field;
use crate::grpc::Message;

/// What the relay asks of its caller about the streams it carries.
pub trait Tap: Sync {
    /// Whether the stream `stream` a client opens with `fields` is carried as messages (by its `:path`, say).
    fn wants(&self, stream: u32, fields: &[Field]) -> bool;
    /// A whole message from the client on stream `stream` (the client's number for it): what goes to the
    /// server instead.
    fn request(&self, stream: u32, message: Message) -> Message;
    /// A whole message from the server on the client's stream `stream`: what goes to the client instead. It is
    /// asked for on the thread that reads the server, unless [`Tap::slow`] says otherwise.
    fn response(&self, stream: u32, message: Message) -> Message;
    /// Whether the server's next message on the client's stream `stream` takes time to answer (an import): it is
    /// then asked for on a thread of the relay's own, and what the server sends after it on that stream waits for
    /// it there. The server's other streams go on.
    fn slow(&self, _stream: u32) -> bool {
        false
    }
    /// The server's connection has ended. A reason here answers every call the client has open, and every call it
    /// opens after, with gRPC's UNAVAILABLE and the reason, until the client goes (a server that could not be had
    /// at all); none ends the client's connection too.
    fn unavailable(&self) -> Option<String> {
        None
    }
    /// The server's trailers on the client's stream `stream` (the header block that ends it): what goes to the
    /// client instead.
    fn trailers(&self, _stream: u32, fields: Vec<Field>) -> Vec<Field> {
        fields
    }
    /// The client's stream `stream` is over, either way.
    fn ended(&self, _stream: u32) {}
    /// The longest message held for a tapped stream; a longer one resets the stream.
    fn most(&self) -> usize {
        32 << 20
    }
}

/// A tap that wants nothing: the relay carries bytes only.
#[derive(Debug)]
pub struct Bytes;

impl Tap for Bytes {
    fn wants(&self, _stream: u32, _fields: &[Field]) -> bool {
        false
    }
    fn request(&self, _stream: u32, message: Message) -> Message {
        message
    }
    fn response(&self, _stream: u32, message: Message) -> Message {
        message
    }
}
