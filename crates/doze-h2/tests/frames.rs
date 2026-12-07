//! Frames against RFC 9113, section 6: each type's size and stream rules, padding, and that what the writers
//! write reads back.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::{frames, raw};
use doze_h2::Reason;
use doze_h2::error::Fault;
use doze_h2::frame::{self, Frame, Head, parse, write};
use proptest::prelude::*;

fn read(bytes: &[u8]) -> Result<Frame<'_>, Fault> {
    let (head, payload) = bytes.split_first_chunk::<9>().unwrap();
    parse(Head::parse(head), payload)
}

fn connection_error(bytes: &[u8]) -> Reason {
    match read(bytes) {
        Err(Fault::Connection(e)) => e.reason,
        other => panic!("expected a connection error, got {other:?}"),
    }
}

fn stream_error(bytes: &[u8]) -> (u32, Reason) {
    match read(bytes) {
        Err(Fault::Stream { stream, reason }) => (stream, reason),
        other => panic!("expected a stream error, got {other:?}"),
    }
}

/// 4.1: 24 bits of length, the type, the flags, and 31 bits of stream (the reserved bit is ignored).
#[test]
fn the_head() {
    let head = Head::parse(&[0x01, 0x02, 0x03, 0x08, 0x05, 0xff, 0xff, 0xff, 0xff]);
    assert_eq!(
        head,
        Head {
            length: 0x010203,
            kind: 8,
            flags: 5,
            stream: 0x7fff_ffff
        }
    );
}

/// 6.1 DATA.
#[test]
fn data() {
    assert_eq!(
        read(&raw(frame::DATA, frame::END_STREAM, 1, b"abc")),
        Ok(Frame::Data {
            stream: 1,
            data: b"abc",
            end_stream: true,
            flow: 3
        })
    );
    // Padded: the pad length and the padding count for flow control and are not data.
    assert_eq!(
        read(&raw(frame::DATA, frame::PADDED, 1, &[2, b'a', b'b', 0, 0])),
        Ok(Frame::Data {
            stream: 1,
            data: b"ab",
            end_stream: false,
            flow: 5
        })
    );
    assert_eq!(
        read(&raw(frame::DATA, frame::PADDED, 1, &[0])),
        Ok(Frame::Data {
            stream: 1,
            data: b"",
            end_stream: false,
            flow: 1
        })
    );
    assert_eq!(
        connection_error(&raw(frame::DATA, 0, 0, b"abc")),
        Reason::PROTOCOL
    );
    // "If the length of the padding is the length of the frame payload or greater": PROTOCOL_ERROR.
    assert_eq!(
        connection_error(&raw(frame::DATA, frame::PADDED, 1, &[3, 0, 0])),
        Reason::PROTOCOL
    );
    assert_eq!(
        connection_error(&raw(frame::DATA, frame::PADDED, 1, &[])),
        Reason::FRAME_SIZE
    );
}

/// 6.2 HEADERS, with padding and the deprecated priority fields taken off.
#[test]
fn headers() {
    assert_eq!(
        read(&raw(
            frame::HEADERS,
            frame::END_HEADERS | frame::END_STREAM,
            3,
            &[0x82]
        )),
        Ok(Frame::Headers {
            stream: 3,
            fragment: &[0x82],
            end_stream: true,
            end_headers: true
        })
    );
    let both = [1, 0x80, 0, 0, 0, 255, 0x82, 0x84, 0];
    assert_eq!(
        read(&raw(
            frame::HEADERS,
            frame::PADDED | frame::PRIORITY_FLAG,
            3,
            &both
        )),
        Ok(Frame::Headers {
            stream: 3,
            fragment: &[0x82, 0x84],
            end_stream: false,
            end_headers: false
        })
    );
    assert_eq!(
        connection_error(&raw(frame::HEADERS, 0, 0, &[0x82])),
        Reason::PROTOCOL
    );
    assert_eq!(
        connection_error(&raw(frame::HEADERS, frame::PRIORITY_FLAG, 3, &[0; 4])),
        Reason::FRAME_SIZE
    );
    assert_eq!(
        connection_error(&raw(frame::HEADERS, frame::PADDED, 3, &[9, 0x82])),
        Reason::PROTOCOL
    );
}

/// 6.3 PRIORITY: read for its size and stream, then ignored.
#[test]
fn priority() {
    assert_eq!(
        read(&raw(frame::PRIORITY, 0, 5, &[0; 5])),
        Ok(Frame::Priority { stream: 5 })
    );
    assert_eq!(
        stream_error(&raw(frame::PRIORITY, 0, 5, &[0; 4])),
        (5, Reason::FRAME_SIZE)
    );
    assert_eq!(
        connection_error(&raw(frame::PRIORITY, 0, 0, &[0; 5])),
        Reason::PROTOCOL
    );
}

/// 6.4 RST_STREAM.
#[test]
fn rst_stream() {
    assert_eq!(
        read(&raw(frame::RST_STREAM, 0, 5, &[0, 0, 0, 8])),
        Ok(Frame::RstStream {
            stream: 5,
            reason: Reason::CANCEL
        })
    );
    assert_eq!(
        connection_error(&raw(frame::RST_STREAM, 0, 5, &[0; 5])),
        Reason::FRAME_SIZE
    );
    assert_eq!(
        connection_error(&raw(frame::RST_STREAM, 0, 0, &[0; 4])),
        Reason::PROTOCOL
    );
}

/// 6.5 SETTINGS.
#[test]
fn settings() {
    let payload = [0, 4, 0, 1, 0, 0, 0, 0x99, 0xff, 0xff, 0xff, 0xff];
    assert_eq!(
        read(&raw(frame::SETTINGS, 0, 0, &payload)),
        Ok(Frame::Settings {
            ack: false,
            entries: vec![(4, 65_536), (0x99, u32::MAX)]
        })
    );
    assert_eq!(
        read(&raw(frame::SETTINGS, frame::ACK, 0, &[])),
        Ok(Frame::Settings {
            ack: true,
            entries: vec![]
        })
    );
    assert_eq!(
        connection_error(&raw(frame::SETTINGS, frame::ACK, 0, &[0; 6])),
        Reason::FRAME_SIZE
    );
    assert_eq!(
        connection_error(&raw(frame::SETTINGS, 0, 0, &[0; 7])),
        Reason::FRAME_SIZE
    );
    assert_eq!(
        connection_error(&raw(frame::SETTINGS, 0, 1, &[])),
        Reason::PROTOCOL
    );
}

/// 6.7 PING and 6.8 GOAWAY.
#[test]
fn ping_and_go_away() {
    assert_eq!(
        read(&raw(frame::PING, frame::ACK, 0, b"12345678")),
        Ok(Frame::Ping {
            ack: true,
            payload: *b"12345678"
        })
    );
    assert_eq!(
        connection_error(&raw(frame::PING, 0, 0, b"1234567")),
        Reason::FRAME_SIZE
    );
    assert_eq!(
        connection_error(&raw(frame::PING, 0, 1, b"12345678")),
        Reason::PROTOCOL
    );
    assert_eq!(
        read(&raw(
            frame::GOAWAY,
            0,
            0,
            &[0x80, 0, 0, 7, 0, 0, 0, 2, b'w', b'h', b'y']
        )),
        Ok(Frame::GoAway {
            last_stream: 7,
            reason: Reason::INTERNAL
        })
    );
    assert_eq!(
        connection_error(&raw(frame::GOAWAY, 0, 0, &[0; 7])),
        Reason::FRAME_SIZE
    );
    assert_eq!(
        connection_error(&raw(frame::GOAWAY, 0, 3, &[0; 8])),
        Reason::PROTOCOL
    );
}

/// 6.9 WINDOW_UPDATE: an increment of 0 is an error of the stream, or of the connection on stream 0.
#[test]
fn window_update() {
    assert_eq!(
        read(&raw(frame::WINDOW_UPDATE, 0, 0, &[0x80, 0, 1, 0])),
        Ok(Frame::WindowUpdate {
            stream: 0,
            increment: 256
        })
    );
    assert_eq!(
        connection_error(&raw(frame::WINDOW_UPDATE, 0, 0, &[0; 4])),
        Reason::PROTOCOL
    );
    assert_eq!(
        stream_error(&raw(frame::WINDOW_UPDATE, 0, 9, &[0; 4])),
        (9, Reason::PROTOCOL)
    );
    assert_eq!(
        connection_error(&raw(frame::WINDOW_UPDATE, 0, 9, &[0; 3])),
        Reason::FRAME_SIZE
    );
}

/// 6.10 CONTINUATION, 6.6 PUSH_PROMISE (read, for the endpoint to refuse), and 4.1's unknown types.
#[test]
fn continuation_push_and_unknown() {
    assert_eq!(
        read(&raw(frame::CONTINUATION, frame::END_HEADERS, 3, &[1, 2])),
        Ok(Frame::Continuation {
            stream: 3,
            fragment: &[1, 2],
            end_headers: true
        })
    );
    assert_eq!(
        connection_error(&raw(frame::CONTINUATION, 0, 0, &[])),
        Reason::PROTOCOL
    );
    assert_eq!(
        read(&raw(frame::PUSH_PROMISE, 0, 1, &[0; 8])),
        Ok(Frame::PushPromise { stream: 1 })
    );
    assert_eq!(
        read(&raw(0xbb, 0xff, 0, b"anything")),
        Ok(Frame::Unknown {
            kind: 0xbb,
            stream: 0
        })
    );
}

#[test]
fn what_the_writers_write_reads_back() {
    let mut out = Vec::new();
    write::data(&mut out, 1, b"hello", true);
    write::rst_stream(&mut out, 3, Reason::CANCEL);
    write::settings(&mut out, &[(4, 1 << 20), (2, 0)]);
    write::settings_ack(&mut out);
    write::ping_ack(&mut out, *b"abcdefgh");
    write::go_away(&mut out, 9, Reason::PROTOCOL);
    write::window_update(&mut out, 5, 1000);
    let read: Vec<_> = frames(&out)
        .into_iter()
        .map(|(h, p)| format!("{:?}", parse(h, &p).unwrap()))
        .collect();
    assert_eq!(
        read,
        [
            "Data { stream: 1, data: [104, 101, 108, 108, 111], end_stream: true, flow: 5 }",
            "RstStream { stream: 3, reason: CANCEL }",
            "Settings { ack: false, entries: [(4, 1048576), (2, 0)] }",
            "Settings { ack: true, entries: [] }",
            "Ping { ack: true, payload: [97, 98, 99, 100, 101, 102, 103, 104] }",
            "GoAway { last_stream: 9, reason: PROTOCOL_ERROR }",
            "WindowUpdate { stream: 5, increment: 1000 }",
        ]
    );
}

/// A header block larger than a frame is HEADERS and CONTINUATIONs, END_HEADERS on the last only; an empty
/// block is one empty HEADERS.
#[test]
fn a_header_block_is_cut_at_the_frame_size() {
    let block: Vec<u8> = (0..=255).cycle().take(250).collect();
    let mut out = Vec::new();
    write::headers(&mut out, 7, &block, true, 100);
    let got = frames(&out);
    let shape: Vec<_> = got
        .iter()
        .map(|(h, p)| (h.kind, h.flags, h.stream, p.len()))
        .collect();
    assert_eq!(
        shape,
        [
            (frame::HEADERS, frame::END_STREAM, 7, 100),
            (frame::CONTINUATION, 0, 7, 100),
            (frame::CONTINUATION, frame::END_HEADERS, 7, 50)
        ]
    );
    assert_eq!(
        got.into_iter().flat_map(|(_, p)| p).collect::<Vec<_>>(),
        block
    );
    let mut out = Vec::new();
    write::headers(&mut out, 7, &[], false, 100);
    assert_eq!(out, raw(frame::HEADERS, frame::END_HEADERS, 7, &[]));
}

proptest! {
    /// Any head and payload read without a panic, and what is read stays inside the payload.
    #[test]
    fn any_frame_reads_or_is_refused(kind in 0u8..12, flags: u8, stream: u32, payload in proptest::collection::vec(any::<u8>(), 0..64)) {
        let head = Head { length: payload.len() as u32, kind, flags, stream: stream & 0x7fff_ffff };
        match parse(head, &payload) {
            Ok(Frame::Data { data, flow, .. }) => {
                prop_assert!(data.len() <= payload.len());
                prop_assert_eq!(flow as usize, payload.len());
            }
            Ok(Frame::Headers { fragment, .. } | Frame::Continuation { fragment, .. }) => prop_assert!(fragment.len() <= payload.len()),
            Ok(Frame::WindowUpdate { increment, .. }) => prop_assert!(increment > 0),
            _ => {}
        }
    }
}
