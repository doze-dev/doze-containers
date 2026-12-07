//! Two endpoints joined by their bytes: a request and its answer, trailers, resets, GOAWAY, and flow control
//! in both directions.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::{Wire, events, request};
use doze_h2::{Config, Event, Field, Reason, Refused, Role};
use proptest::prelude::*;

fn wire() -> Wire {
    Wire::new(Config::default(), Config::default())
}

fn data_of(events: &[Event], id: u32) -> Vec<u8> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Data { stream, data, .. } if *stream == id => Some(data.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

#[test]
fn a_request_its_answer_and_trailers() {
    let mut w = wire();
    let id = w.client.open(&request(), false).unwrap();
    assert_eq!(id, 1);
    assert!(w.client.send_data(id, b"question".to_vec(), true));
    w.pump();
    assert_eq!(
        events(&mut w.server),
        [
            Event::Headers {
                stream: 1,
                fields: request(),
                end_stream: false
            },
            Event::Data {
                stream: 1,
                data: b"question".to_vec(),
                end_stream: true
            },
        ]
    );
    let status = [
        Field::new(":status", "200"),
        Field::new("content-type", "application/grpc"),
    ];
    let trailers = [Field::new("grpc-status", "0")];
    assert!(w.server.send_headers(1, &status, false));
    assert!(w.server.send_data(1, b"answer".to_vec(), false));
    // Trailers asked for while DATA waits go out after it.
    assert!(w.server.send_headers(1, &trailers, true));
    assert!(
        !w.server.send_data(1, b"late".to_vec(), false),
        "nothing after the trailers"
    );
    w.pump();
    assert_eq!(
        events(&mut w.client),
        [
            Event::Headers {
                stream: 1,
                fields: status.to_vec(),
                end_stream: false
            },
            Event::Data {
                stream: 1,
                data: b"answer".to_vec(),
                end_stream: false
            },
            Event::Headers {
                stream: 1,
                fields: trailers.to_vec(),
                end_stream: true
            },
        ]
    );
    assert_eq!((w.client.open_streams(), w.server.open_streams()), (0, 0));
    assert_eq!(
        w.client.open(&request(), true),
        Ok(3),
        "streams are odd and rise"
    );
}

#[test]
fn a_request_with_no_body_and_an_answer_with_no_body() {
    let mut w = wire();
    let id = w.client.open(&request(), true).unwrap();
    w.pump();
    assert_eq!(
        events(&mut w.server),
        [Event::Headers {
            stream: id,
            fields: request(),
            end_stream: true
        }]
    );
    assert!(
        w.server
            .send_headers(id, &[Field::new(":status", "204")], true)
    );
    w.pump();
    assert_eq!(
        events(&mut w.client),
        [Event::Headers {
            stream: id,
            fields: vec![Field::new(":status", "204")],
            end_stream: true
        }]
    );
    assert_eq!((w.client.open_streams(), w.server.open_streams()), (0, 0));
}

/// An empty DATA frame with END_STREAM ends a body when the end is known only after its last byte.
#[test]
fn an_end_that_comes_after_the_data() {
    let mut w = wire();
    let id = w.client.open(&request(), false).unwrap();
    w.client.send_data(id, b"body".to_vec(), false);
    w.pump();
    w.client.send_data(id, Vec::new(), true);
    w.pump();
    let got = events(&mut w.server);
    assert_eq!(
        got.last(),
        Some(&Event::Data {
            stream: id,
            data: vec![],
            end_stream: true
        })
    );
}

/// A body far larger than any window arrives whole, as long as the receiver releases what it took; a
/// receiver that releases nothing is sent one stream window and no more.
#[test]
fn a_large_body_moves_as_the_receiver_releases() {
    let small = Config {
        stream_window: 100_000,
        ..Config::default()
    };
    let mut w = Wire::new(Config::default(), small);
    let id = w.client.open(&request(), false).unwrap();
    let body: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    w.client.send_data(id, body.clone(), true);
    w.pump();
    let mut got = Vec::new();
    let first = events(&mut w.server);
    got.extend(data_of(&first, id));
    assert_eq!(
        got.len(),
        100_000,
        "one stream window, with nothing released"
    );
    let mut rounds = 0;
    while got.len() < body.len() {
        let before = got.len();
        w.server.release(id, 60_000.min(body.len()));
        w.pump();
        got.extend(data_of(&events(&mut w.server), id));
        assert!(got.len() > before, "stalled at {before}");
        rounds += 1;
    }
    assert_eq!(got, body);
    assert!(rounds >= 40);
    assert_eq!(
        w.client_sent.iter().map(|s| s.bytes).sum::<usize>(),
        body.len()
    );
    assert!(
        w.client_sent
            .iter()
            .all(|s| s.stream == id && s.bytes <= 16_384)
    );
}

/// One stream whose receiver does not read holds its own window only: another stream's body still moves.
#[test]
fn a_stalled_stream_does_not_stop_the_others() {
    let mut w = wire();
    let stalled = w.client.open(&request(), false).unwrap();
    let live = w.client.open(&request(), false).unwrap();
    w.client.send_data(stalled, vec![1; 4 << 20], true);
    w.client.send_data(live, vec![2; 4 << 20], true);
    let mut got = 0;
    for _ in 0..200 {
        w.pump();
        let n = data_of(&events(&mut w.server), live).len();
        got += n;
        w.server.release(live, n);
    }
    assert_eq!(got, 4 << 20);
}

/// The streams with DATA waiting take turns, a frame each.
#[test]
fn streams_take_turns() {
    let mut w = wire();
    let a = w.client.open(&request(), false).unwrap();
    let b = w.client.open(&request(), false).unwrap();
    w.client.send_data(a, vec![1; 40_000], true);
    w.client.send_data(b, vec![2; 40_000], true);
    w.client_sent.clear();
    w.pump();
    let order: Vec<u32> = w.client_sent.iter().map(|s| s.stream).collect();
    assert_eq!(order, [a, b, a, b, a, b]);
}

/// SETTINGS_INITIAL_WINDOW_SIZE moves the send window of streams already open, down below zero too
/// (RFC 9113, 6.9.2).
#[test]
fn a_new_initial_window_moves_open_streams() {
    let mut server = common::server(Config::default());
    let mut client = common::client(Config::default());
    let id = client.open(&request(), false).unwrap();
    client.send_data(id, vec![0; 100_000], false);
    let sent = common::written(&mut client);
    let data: usize = common::frames(&sent)
        .iter()
        .filter(|(h, _)| h.kind == 0)
        .map(|(_, p)| p.len())
        .sum();
    assert_eq!(data, 65_535, "the protocol's first window");
    // The server now allows 10 bytes a stream: the stream is 65,525 in debt, and a grant of 65,526 frees 1.
    client
        .receive(&common::raw(4, 0, 0, &[0, 4, 0, 0, 0, 10]))
        .unwrap();
    assert!(
        common::frames(&common::written(&mut client))
            .iter()
            .all(|(h, _)| h.kind != 0)
    );
    client
        .receive(&common::raw(8, 0, 0, &[0, 1, 0, 0]))
        .unwrap();
    client
        .receive(&common::raw(8, 0, id, &65_526u32.to_be_bytes()))
        .unwrap();
    let sent = common::written(&mut client);
    let data: usize = common::frames(&sent)
        .iter()
        .filter(|(h, _)| h.kind == 0)
        .map(|(_, p)| p.len())
        .sum();
    assert_eq!(data, 1);
    drop(server.event());
}

#[test]
fn a_reset_ends_the_stream_at_both_ends() {
    let mut w = wire();
    let id = w.client.open(&request(), false).unwrap();
    w.client.send_data(id, vec![0; 200_000], false);
    w.pump();
    w.server.reset(id, Reason::CANCEL);
    w.pump();
    assert_eq!(
        events(&mut w.client).last(),
        Some(&Event::Reset {
            stream: id,
            reason: Reason::CANCEL
        })
    );
    assert_eq!((w.client.open_streams(), w.server.open_streams()), (0, 0));
    assert!(!w.client.send_data(id, vec![1], true));
    // The client's own reset of a stream that is gone writes nothing.
    w.client.reset(id, Reason::CANCEL);
    assert!(!w.client.wants_write());
}

#[test]
fn go_away_refuses_the_streams_above_it() {
    let mut w = wire();
    let first = w.client.open(&request(), false).unwrap();
    w.pump();
    w.server.go_away(Reason::NO_ERROR);
    // Opened before the client has heard: the server ignores it.
    let second = w.client.open(&request(), false).unwrap();
    w.pump();
    assert_eq!(
        events(&mut w.client),
        [
            Event::Reset {
                stream: second,
                reason: Reason::REFUSED_STREAM
            },
            Event::GoAway {
                last_stream: first,
                reason: Reason::NO_ERROR
            },
        ]
    );
    assert_eq!(w.client.open(&request(), true), Err(Refused));
    // The stream that was open goes on.
    assert!(
        w.server
            .send_headers(first, &[Field::new(":status", "200")], true)
    );
    w.pump();
    assert_eq!(events(&mut w.client).len(), 1);
}

#[test]
fn a_server_refuses_streams_over_its_limit() {
    let mut w = Wire::new(
        Config::default(),
        Config {
            max_streams: 2,
            ..Config::default()
        },
    );
    let ids: Vec<u32> = (0..2)
        .map(|_| w.client.open(&request(), false).unwrap())
        .collect();
    assert_eq!(
        w.client.open(&request(), false),
        Err(Refused),
        "the client keeps to the server's setting"
    );
    w.pump();
    assert_eq!(events(&mut w.server).len(), 2);
    w.server.reset(ids[0], Reason::CANCEL);
    w.pump();
    assert!(w.client.open(&request(), false).is_ok());
}

/// A header block larger than a frame crosses as HEADERS and CONTINUATION frames.
#[test]
fn large_headers_cross() {
    let mut w = wire();
    let mut fields = request();
    fields.push(Field::new("x-big", vec![b'v'; 50_000]));
    let id = w.client.open(&fields, true).unwrap();
    w.pump();
    assert_eq!(
        events(&mut w.server),
        [Event::Headers {
            stream: id,
            fields,
            end_stream: true
        }]
    );
}

#[test]
fn only_a_client_opens() {
    let mut w = wire();
    assert_eq!(w.server.open(&request(), true), Err(Refused));
    assert!(
        !w.server.send_headers(1, &request(), true),
        "no such stream"
    );
    assert_eq!(Role::Client, Role::Client);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Whatever the cut of the bytes on the wire, the server sees the same events.
    #[test]
    fn the_cut_of_the_bytes_does_not_matter(cuts in proptest::collection::vec(1usize..2000, 1..40), bodies in proptest::collection::vec(0usize..70_000, 1..4)) {
        let mut client = doze_h2::Endpoint::new(Role::Client, Config::default());
        client.receive(&common::raw(4, 0, 0, &[])).unwrap();
        for len in &bodies {
            let id = client.open(&request(), false).unwrap();
            client.send_data(id, vec![7; *len], true);
        }
        let bytes = common::written(&mut client);
        let mut whole = doze_h2::Endpoint::new(Role::Server, Config::default());
        whole.receive(&bytes).unwrap();
        let mut pieces = doze_h2::Endpoint::new(Role::Server, Config::default());
        let (mut rest, mut cut) = (bytes.as_slice(), cuts.iter().cycle());
        while !rest.is_empty() {
            let (now, later) = rest.split_at((*cut.next().unwrap()).min(rest.len()));
            pieces.receive(now).unwrap();
            rest = later;
        }
        let join = |events: Vec<Event>| -> Vec<(u32, usize, bool)> {
            let mut out: Vec<(u32, usize, bool)> = Vec::new();
            for e in events {
                if let Event::Data { stream, data, end_stream } = e {
                    match out.iter_mut().find(|(s, ..)| *s == stream) {
                        Some(entry) => { entry.1 += data.len(); entry.2 |= end_stream; }
                        None => out.push((stream, data.len(), end_stream)),
                    }
                }
            }
            out
        };
        prop_assert_eq!(join(events(&mut whole)), join(events(&mut pieces)));
    }

    /// Any bytes at all, to a server and to a client: no panic, and after a failure every call fails the same.
    #[test]
    fn any_bytes_are_survived(bytes in proptest::collection::vec(any::<u8>(), 0..600), with_preface: bool) {
        for role in [Role::Server, Role::Client] {
            let mut endpoint = doze_h2::Endpoint::new(role, Config::default());
            let mut input = Vec::new();
            if with_preface && role == Role::Server {
                input.extend_from_slice(doze_h2::endpoint::PREFACE);
            }
            if with_preface {
                input.extend_from_slice(&common::raw(4, 0, 0, &[]));
            }
            input.extend_from_slice(&bytes);
            let first = endpoint.receive(&input);
            common::written(&mut endpoint);
            if let Err(e) = first {
                prop_assert_eq!(endpoint.receive(b"more"), Err(e));
            }
        }
    }
}
