//! A server and a client against frames that break RFC 9113's rules: which end the connection (a GOAWAY with
//! the rule's code), which end only the stream (an RST_STREAM), and which are ignored.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::{client, events, frames, go_away, raw, request, resets, server, written};
use doze_h2::frame::{self, write};
use doze_h2::hpack::Encoder;
use doze_h2::{Config, Endpoint, Event, Reason, Role};

/// HEADERS that open `stream` with a request.
fn open(stream: u32, end_stream: bool) -> Vec<u8> {
    let (mut block, mut out) = (Vec::new(), Vec::new());
    Encoder::new().encode(&request(), &mut block);
    write::headers(&mut out, stream, &block, end_stream, 16_384);
    out
}

/// What a fresh server answers to `bytes` after an ordinary start: the GOAWAY's code if it ended the
/// connection, and the streams it reset.
fn served(bytes: &[u8]) -> (Option<Reason>, Vec<(u32, Reason)>) {
    let mut s = server(Config::default());
    let failed = s.receive(bytes).err().map(|e| e.reason);
    let out = written(&mut s);
    assert_eq!(
        go_away(&out).map(Reason),
        failed,
        "a failed connection says so in its GOAWAY"
    );
    (
        failed,
        resets(&out)
            .into_iter()
            .map(|(s, c)| (s, Reason(c)))
            .collect(),
    )
}

fn ends_connection(bytes: &[u8], reason: Reason) {
    assert_eq!(served(bytes), (Some(reason), vec![]));
}

fn ends_stream(bytes: &[u8], stream: u32, reason: Reason) {
    assert_eq!(served(bytes), (None, vec![(stream, reason)]));
}

fn ignored(bytes: &[u8]) {
    assert_eq!(served(bytes), (None, vec![]));
}

/// 3.4: a server reads the client's preface, and the first frame is SETTINGS.
#[test]
fn the_start_of_a_connection() {
    let mut s = Endpoint::new(Role::Server, Config::default());
    assert_eq!(
        s.receive(b"GET / HTTP/1.1\r\n\r\n").unwrap_err().reason,
        Reason::PROTOCOL
    );
    assert_eq!(go_away(&written(&mut s)), Some(1));

    // The preface in pieces, then a frame that is not SETTINGS.
    let mut s = Endpoint::new(Role::Server, Config::default());
    s.receive(b"PRI * HTTP/2.0\r\n").unwrap();
    s.receive(b"\r\nSM\r\n\r\n").unwrap();
    assert_eq!(
        s.receive(&raw(frame::PING, 0, 0, &[0; 8]))
            .unwrap_err()
            .reason,
        Reason::PROTOCOL
    );

    // A SETTINGS acknowledgement is not the first frame either.
    let mut c = Endpoint::new(Role::Client, Config::default());
    assert_eq!(
        c.receive(&raw(frame::SETTINGS, frame::ACK, 0, &[]))
            .unwrap_err()
            .reason,
        Reason::PROTOCOL
    );
}

/// What each end says first: a client its preface, both their SETTINGS and the connection's window.
#[test]
fn the_first_frames() {
    let mut c = Endpoint::new(Role::Client, Config::default());
    let out = written(&mut c);
    let (preface, rest) = out.split_at(24);
    assert_eq!(preface, doze_h2::endpoint::PREFACE);
    let got = frames(rest);
    assert_eq!(got[0].0.kind, frame::SETTINGS);
    // INITIAL_WINDOW_SIZE 1 MiB, MAX_HEADER_LIST_SIZE 1 MiB, ENABLE_PUSH 0.
    assert_eq!(
        got[0].1,
        [0, 4, 0, 0x10, 0, 0, 0, 6, 0, 0x10, 0, 0, 0, 2, 0, 0, 0, 0]
    );
    assert_eq!((got[1].0.kind, got[1].0.stream), (frame::WINDOW_UPDATE, 0));
    assert_eq!(got[1].1, ((16u32 << 20) - 65_535).to_be_bytes());

    let mut s = Endpoint::new(Role::Server, Config::default());
    let got = frames(&written(&mut s));
    // A server sets MAX_CONCURRENT_STREAMS and never ENABLE_PUSH.
    assert_eq!(
        got[0].1,
        [0, 4, 0, 0x10, 0, 0, 0, 6, 0, 0x10, 0, 0, 0, 3, 0, 0, 1, 0]
    );
}

/// 4.2: a frame over SETTINGS_MAX_FRAME_SIZE (this end never raises it) is FRAME_SIZE_ERROR, on its head alone.
#[test]
fn a_frame_over_the_size_limit() {
    ends_connection(
        &[0x00, 0x40, 0x01, frame::DATA, 0, 0, 0, 0, 1],
        Reason::FRAME_SIZE,
    );
}

/// 5.1.1: a client's streams are odd and rise.
#[test]
fn stream_numbers() {
    ends_connection(&open(2, true), Reason::PROTOCOL);
    // A lower number than one already used is a stream that is over: its frames are ignored.
    let mut both = open(5, true);
    both.extend(open(3, true));
    let mut s = server(Config::default());
    s.receive(&both).unwrap();
    assert_eq!(events(&mut s).len(), 1);
    // To a client, HEADERS on a stream it never opened.
    let mut c = client(Config::default());
    assert_eq!(
        c.receive(&open(1, true)).unwrap_err().reason,
        Reason::PROTOCOL
    );
}

/// 5.1: frames on a stream nobody opened end the connection; on one that is over they are ignored.
#[test]
fn frames_on_idle_and_closed_streams() {
    ends_connection(&raw(frame::DATA, 0, 1, b"x"), Reason::PROTOCOL);
    ends_connection(&raw(frame::RST_STREAM, 0, 1, &[0; 4]), Reason::PROTOCOL);
    ends_connection(
        &raw(frame::WINDOW_UPDATE, 0, 1, &[0, 0, 0, 1]),
        Reason::PROTOCOL,
    );
    let mut after = open(1, false);
    after.extend(raw(frame::RST_STREAM, 0, 1, &[0, 0, 0, 8]));
    after.extend(raw(frame::DATA, 0, 1, b"late"));
    after.extend(raw(frame::WINDOW_UPDATE, 0, 1, &[0, 0, 0, 1]));
    after.extend(raw(frame::RST_STREAM, 0, 1, &[0, 0, 0, 8]));
    ignored(&after);
    // PRIORITY may come for any stream, and is dropped.
    ignored(&raw(frame::PRIORITY, 0, 99, &[0; 5]));
}

/// 5.1 and 8.1: after END_STREAM the peer sends no more on the stream; a second header block must end it.
#[test]
fn a_half_closed_stream() {
    let mut more = open(1, true);
    // Kept open by this end's unsent answer; the peer's DATA after its END_STREAM is STREAM_CLOSED.
    more.extend(raw(frame::DATA, 0, 1, b"x"));
    ends_stream(&more, 1, Reason::STREAM_CLOSED);
    let mut trailers = open(1, false);
    trailers.extend(open(1, false));
    ends_stream(&trailers, 1, Reason::PROTOCOL);
}

/// 6.2 and 6.10: a header block is whole before any other frame, on any stream.
#[test]
fn a_header_block_is_not_cut() {
    let mut block = Vec::new();
    Encoder::new().encode(&request(), &mut block);
    let (a, b) = block.split_at(10);
    let mut whole = raw(frame::HEADERS, 0, 1, a);
    whole.extend(raw(frame::CONTINUATION, frame::END_HEADERS, 1, b));
    let mut s = server(Config::default());
    s.receive(&whole).unwrap();
    assert_eq!(
        events(&mut s),
        [Event::Headers {
            stream: 1,
            fields: request(),
            end_stream: false
        }]
    );

    for between in [
        raw(frame::PING, 0, 0, &[0; 8]),
        raw(frame::CONTINUATION, 0, 3, b""),
        raw(0xee, 0, 0, b""),
    ] {
        let mut cut = raw(frame::HEADERS, 0, 1, a);
        cut.extend(between);
        ends_connection(&cut, Reason::PROTOCOL);
    }
    ends_connection(
        &raw(frame::CONTINUATION, frame::END_HEADERS, 1, b),
        Reason::PROTOCOL,
    );
}

/// 4.3: a header block that does not decode is COMPRESSION_ERROR; one over the limit ends the connection too.
#[test]
fn header_blocks_that_are_refused() {
    ends_connection(
        &raw(frame::HEADERS, frame::END_HEADERS, 1, &[0x80]),
        Reason::COMPRESSION,
    );
    let small = Config {
        max_header_bytes: 100,
        ..Config::default()
    };
    let mut s = server(small);
    let mut big = raw(frame::HEADERS, 0, 1, &[0; 60]);
    big.extend(raw(frame::CONTINUATION, 0, 1, &[0; 60]));
    assert_eq!(
        s.receive(&big).unwrap_err().reason,
        Reason::ENHANCE_YOUR_CALM
    );
}

/// 6.5: each setting's range; every SETTINGS is acknowledged; unknown settings are ignored.
#[test]
fn settings() {
    let set = |id: u16, value: u32| {
        let mut p = id.to_be_bytes().to_vec();
        p.extend(value.to_be_bytes());
        raw(frame::SETTINGS, 0, 0, &p)
    };
    ends_connection(&set(frame::SETTINGS_ENABLE_PUSH, 2), Reason::PROTOCOL);
    ends_connection(
        &set(frame::SETTINGS_INITIAL_WINDOW_SIZE, 1 << 31),
        Reason::FLOW_CONTROL,
    );
    ends_connection(
        &set(frame::SETTINGS_MAX_FRAME_SIZE, 16_383),
        Reason::PROTOCOL,
    );
    ends_connection(
        &set(frame::SETTINGS_MAX_FRAME_SIZE, 1 << 24),
        Reason::PROTOCOL,
    );
    // A server may not turn push on.
    let mut c = client(Config::default());
    assert_eq!(
        c.receive(&set(frame::SETTINGS_ENABLE_PUSH, 1))
            .unwrap_err()
            .reason,
        Reason::PROTOCOL
    );

    let mut s = server(Config::default());
    s.receive(&set(0x4242, 7)).unwrap();
    s.receive(&set(frame::SETTINGS_MAX_FRAME_SIZE, 1 << 20))
        .unwrap();
    let acks = frames(&written(&mut s));
    assert_eq!(acks.len(), 2);
    assert!(
        acks.iter()
            .all(|(h, p)| h.kind == frame::SETTINGS && h.flags == frame::ACK && p.is_empty())
    );
}

/// The peer's SETTINGS_MAX_FRAME_SIZE is used for DATA; without it frames stay at 16,384.
#[test]
fn the_peers_frame_size_is_used() {
    let mut c = client(Config::default());
    let mut p = frame::SETTINGS_MAX_FRAME_SIZE.to_be_bytes().to_vec();
    p.extend(40_000u32.to_be_bytes());
    c.receive(&raw(frame::SETTINGS, 0, 0, &p)).unwrap();
    let id = c.open(&request(), false).unwrap();
    c.send_data(id, vec![0; 50_000], true);
    let sizes: Vec<usize> = frames(&written(&mut c))
        .iter()
        .filter(|(h, _)| h.kind == 0)
        .map(|(_, p)| p.len())
        .collect();
    assert_eq!(sizes, [40_000, 10_000]);
}

/// 6.6: push is off, so PUSH_PROMISE ends the connection. 6.7: a PING is answered with its bytes.
#[test]
fn push_and_ping() {
    ends_connection(
        &raw(frame::PUSH_PROMISE, frame::END_HEADERS, 1, &[0, 0, 0, 2]),
        Reason::PROTOCOL,
    );
    let mut s = server(Config::default());
    s.receive(&raw(frame::PING, 0, 0, b"pingpong")).unwrap();
    s.receive(&raw(frame::PING, frame::ACK, 0, b"ignored!"))
        .unwrap();
    assert_eq!(
        written(&mut s),
        raw(frame::PING, frame::ACK, 0, b"pingpong")
    );
}

/// 6.9: DATA over a window, and a window pushed over 2^31-1.
#[test]
fn flow_control_violations() {
    let tight = Config {
        stream_window: 10,
        ..Config::default()
    };
    let mut s = server(tight);
    let mut over = open(1, false);
    over.extend(raw(frame::DATA, 0, 1, &[0; 11]));
    s.receive(&over).unwrap();
    assert_eq!(resets(&written(&mut s)), [(1, 3)]);
    assert_eq!(
        events(&mut s).last(),
        Some(&Event::Reset {
            stream: 1,
            reason: Reason::FLOW_CONTROL
        })
    );

    // The connection's window: 65,535 here, and padding counts.
    let narrow = Config {
        connection_window: 0,
        stream_window: 1 << 20,
        ..Config::default()
    };
    let mut s = server(narrow);
    s.receive(&open(1, false)).unwrap();
    for _ in 0..3 {
        s.receive(&raw(frame::DATA, 0, 1, &[0; 16_384])).unwrap();
    }
    // 49,152 taken and given back at once: the fourth and fifth frames fit, as the window never shrank.
    s.receive(&raw(frame::DATA, 0, 1, &[0; 16_384])).unwrap();
    s.receive(&raw(frame::DATA, frame::PADDED, 1, &[9; 10]))
        .unwrap();

    let mut grow = open(1, false);
    grow.extend(raw(
        frame::WINDOW_UPDATE,
        0,
        1,
        &0x7fff_ffffu32.to_be_bytes(),
    ));
    ends_stream(&grow, 1, Reason::FLOW_CONTROL);
    ends_connection(
        &raw(frame::WINDOW_UPDATE, 0, 0, &0x7fff_ffffu32.to_be_bytes()),
        Reason::FLOW_CONTROL,
    );
}

/// Released bytes are told to the peer once half the window has gathered, and the connection's window is
/// given back as DATA arrives, with no release.
#[test]
fn window_updates_go_out_in_halves() {
    let cfg = Config {
        stream_window: 40_000,
        connection_window: 80_000,
        ..Config::default()
    };
    let mut s = server(cfg);
    s.receive(&open(1, false)).unwrap();
    s.receive(&raw(frame::DATA, 0, 1, &[0; 16_384])).unwrap();
    s.release(1, 16_384);
    assert!(written(&mut s).is_empty(), "under half of either window");
    s.receive(&raw(frame::DATA, 0, 1, &[0; 16_384])).unwrap();
    s.release(1, 16_384);
    let updates: Vec<(u32, u32)> = frames(&written(&mut s))
        .iter()
        .map(|(h, p)| (h.stream, u32::from_be_bytes(p[..4].try_into().unwrap())))
        .collect();
    assert_eq!(updates, [(1, 32_768)]);
    s.receive(&raw(frame::DATA, frame::PADDED, 1, &[0; 16_384]))
        .unwrap();
    // The connection's: 49,152 arrived. The stream's: the padded frame's pad length byte alone is released.
    let updates: Vec<(u32, u32)> = frames(&written(&mut s))
        .iter()
        .map(|(h, p)| (h.stream, u32::from_be_bytes(p[..4].try_into().unwrap())))
        .collect();
    assert_eq!(updates, [(0, 49_152)]);
}

/// A peer that asks for answers and never reads them is cut off.
#[test]
fn answers_owed_are_bounded() {
    let mut s = server(Config::default());
    let ping = raw(frame::PING, 0, 0, &[0; 8]);
    let mut result = Ok(());
    for _ in 0..100_000 {
        result = s.receive(&ping);
        if result.is_err() {
            break;
        }
    }
    assert_eq!(result.unwrap_err().reason, Reason::ENHANCE_YOUR_CALM);
    // One that reads them is not.
    let mut s = server(Config::default());
    for _ in 0..100_000 {
        s.receive(&ping).unwrap();
        written(&mut s);
    }
}

/// After its own GOAWAY a server takes no new stream, and says nothing about the ones that come.
#[test]
fn nothing_new_after_our_go_away() {
    let mut s = server(Config::default());
    s.receive(&open(1, false)).unwrap();
    s.go_away(Reason::NO_ERROR);
    s.receive(&open(3, true)).unwrap();
    assert_eq!(events(&mut s).len(), 1);
    assert_eq!(go_away(&written(&mut s)), Some(0));
    assert_eq!(s.open_streams(), 1);
}
