//! One end of an HTTP/2 connection as a state machine with no I/O: bytes from the peer go in
//! ([`Endpoint::receive`]), events come out ([`Endpoint::event`]), what the caller wants sent is queued
//! (`open`, `send_headers`, `send_data`, `reset`), and the bytes to write are asked for ([`Endpoint::write`]),
//! which hands out DATA only as far as the peer's windows allow.
//!
//! Flow control, receiving: the connection's window is given back as DATA arrives, so one slow stream never
//! stops the others; a stream's window is given back only when the caller says the bytes went on
//! ([`Endpoint::release`]). What a peer can make this end hold is then one stream window per open stream.

mod receive;
mod send;
mod stream;

use std::collections::{BTreeMap, VecDeque};

use crate::error::{Error, Reason};
use crate::frame::{self, DEFAULT_MAX_FRAME};
use crate::hpack::{Decoder, Encoder, Field};
use stream::Stream;

/// The client's first bytes (RFC 9113, 3.4).
pub const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
/// The window every stream and the connection start with (RFC 9113, 6.9.2).
const DEFAULT_WINDOW: i64 = 65_535;
/// The dynamic table this end's decoder allows: the protocol's default, so no setting is sent for it.
const HEADER_TABLE: usize = 4_096;
/// Answers owed to the peer (acknowledgements, resets) that may wait unwritten: a peer that asks faster than
/// it reads is cut off (ENHANCE_YOUR_CALM).
const MAX_OWED: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Opens streams; writes the preface.
    Client,
    /// Is sent streams; reads the preface.
    Server,
}

/// This end's limits, told to the peer in its first SETTINGS.
#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// DATA a peer may send on one stream before the caller releases any: what one stream can make this end
    /// hold.
    pub stream_window: u32,
    /// DATA a peer may have under way on the whole connection.
    pub connection_window: u32,
    /// The largest header block taken, coded or decoded.
    pub max_header_bytes: usize,
    /// Streams a peer may have open at once (a server's limit; a client is sent none).
    pub max_streams: u32,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            stream_window: 1 << 20,
            connection_window: 16 << 20,
            max_header_bytes: 1 << 20,
            max_streams: 256,
        }
    }
}

/// What the peer did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A header block: a new stream's (to a server), a response's, or trailers.
    Headers {
        stream: u32,
        fields: Vec<Field>,
        end_stream: bool,
    },
    /// DATA. The stream's window stays taken by `data.len()` until [`Endpoint::release`].
    Data {
        stream: u32,
        data: Vec<u8>,
        end_stream: bool,
    },
    /// The stream is over before its end: the peer reset it, or broke a rule on it and was sent a reset. It
    /// is gone from this end.
    Reset { stream: u32, reason: Reason },
    /// The peer will take no stream above `last_stream`. Streams this end opened above it were reported as
    /// [`Event::Reset`] with REFUSED_STREAM first.
    GoAway { last_stream: u32, reason: Reason },
}

/// DATA of a stream that [`Endpoint::write`] put in the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sent {
    pub stream: u32,
    pub bytes: usize,
}

/// A new stream cannot be opened: the connection is over, the peer said to stop, or it has as many streams
/// as it allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refused;

#[derive(Debug)]
struct Peer {
    initial_window: i64,
    max_frame: usize,
    max_streams: u32,
}

/// A header block that began in one frame and has not ended.
#[derive(Debug)]
struct Partial {
    stream: u32,
    end_stream: bool,
    block: Vec<u8>,
}

#[derive(Debug)]
pub struct Endpoint {
    role: Role,
    config: Config,
    /// Bytes of a frame not yet whole.
    inbuf: Vec<u8>,
    /// Bytes of the client's preface a server still waits for.
    preface_left: usize,
    /// The peer's first frame, which must be SETTINGS, has not come.
    first_frame: bool,
    decoder: Decoder,
    encoder: Encoder,
    peer: Peer,
    streams: BTreeMap<u32, Stream>,
    /// The highest stream the peer opened.
    last_peer: u32,
    /// The next stream this end opens.
    next_local: u32,
    send_window: i64,
    recv_window: i64,
    recv_unacked: u32,
    /// Frames that go out before any DATA: settings, acknowledgements, window updates, resets, header blocks.
    control: Vec<u8>,
    /// How much of `control` answers the peer's own frames.
    owed: usize,
    partial: Option<Partial>,
    events: VecDeque<Event>,
    failed: Option<Error>,
    /// The peer's GOAWAY: no new stream.
    peer_went_away: bool,
    went_away: bool,
    /// The stream DATA was last written for: the next is taken after it.
    cursor: u32,
}

impl Endpoint {
    #[must_use]
    pub fn new(role: Role, config: Config) -> Endpoint {
        // No window is over 2^31-1 (RFC 9113, 6.9.1).
        let config = Config {
            stream_window: config.stream_window.min(i32::MAX.unsigned_abs()),
            ..config
        };
        let mut control = Vec::new();
        let mut settings = vec![
            (frame::SETTINGS_INITIAL_WINDOW_SIZE, config.stream_window),
            (
                frame::SETTINGS_MAX_HEADER_LIST_SIZE,
                u32::try_from(config.max_header_bytes).unwrap_or(u32::MAX),
            ),
        ];
        match role {
            Role::Client => {
                control.extend_from_slice(PREFACE);
                settings.push((frame::SETTINGS_ENABLE_PUSH, 0));
            }
            Role::Server => {
                settings.push((frame::SETTINGS_MAX_CONCURRENT_STREAMS, config.max_streams))
            }
        }
        frame::write::settings(&mut control, &settings);
        let window = i64::from(config.connection_window).clamp(DEFAULT_WINDOW, frame::MAX_WINDOW);
        if window > DEFAULT_WINDOW {
            let more = u32::try_from(window - DEFAULT_WINDOW).unwrap_or(0);
            frame::write::window_update(&mut control, 0, more);
        }
        Endpoint {
            role,
            config,
            inbuf: Vec::new(),
            preface_left: if role == Role::Server {
                PREFACE.len()
            } else {
                0
            },
            first_frame: true,
            decoder: Decoder::new(HEADER_TABLE),
            encoder: Encoder::new(),
            peer: Peer {
                initial_window: DEFAULT_WINDOW,
                max_frame: DEFAULT_MAX_FRAME as usize,
                max_streams: u32::MAX,
            },
            streams: BTreeMap::new(),
            last_peer: 0,
            next_local: 1,
            send_window: DEFAULT_WINDOW,
            recv_window: window,
            recv_unacked: 0,
            control,
            owed: 0,
            partial: None,
            events: VecDeque::new(),
            failed: None,
            peer_went_away: false,
            went_away: false,
            cursor: 0,
        }
    }

    /// The next thing the peer did, oldest first.
    pub fn event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    /// Why the connection is over, if a rule was broken on it.
    #[must_use]
    pub fn failed(&self) -> Option<&Error> {
        self.failed.as_ref()
    }

    /// Streams neither side has ended.
    #[must_use]
    pub fn open_streams(&self) -> usize {
        self.streams.len()
    }

    fn new_stream(&self) -> Stream {
        Stream::new(
            self.peer.initial_window,
            i64::from(self.config.stream_window),
        )
    }

    /// The stream is over on both sides, or reset: forget it.
    fn drop_if_done(&mut self, id: u32) {
        if self
            .streams
            .get(&id)
            .is_some_and(|s| s.local_closed && s.remote_closed)
        {
            self.streams.remove(&id);
        }
    }
}
