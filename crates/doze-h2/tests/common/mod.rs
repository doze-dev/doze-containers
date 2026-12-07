//! Helpers the tests share: raw frames, and two endpoints wired back to back.
#![allow(dead_code, unreachable_pub)]

use doze_h2::frame::{self, HEAD_LEN, Head};
use doze_h2::{Config, Endpoint, Event, Role, Sent};

pub mod rfc7541_examples;

/// One frame from its parts, whatever they are: the tests write frames no writer of the crate would.
pub fn raw(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let len = (payload.len() as u32).to_be_bytes();
    let mut out = vec![len[1], len[2], len[3], kind, flags];
    out.extend_from_slice(&stream.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// Cuts written bytes back into frames.
pub fn frames(mut bytes: &[u8]) -> Vec<(Head, Vec<u8>)> {
    let mut out = Vec::new();
    while let Some((head, rest)) = bytes.split_first_chunk::<HEAD_LEN>() {
        let head = Head::parse(head);
        let (payload, rest) = rest.split_at(head.length as usize);
        out.push((head, payload.to_vec()));
        bytes = rest;
    }
    assert!(bytes.is_empty(), "a frame cut short");
    out
}

/// Everything `endpoint` has to write now.
pub fn written(endpoint: &mut Endpoint) -> Vec<u8> {
    let (mut out, mut sent) = (Vec::new(), Vec::new());
    endpoint.write(&mut out, usize::MAX, &mut sent);
    out
}

pub fn events(endpoint: &mut Endpoint) -> Vec<Event> {
    std::iter::from_fn(|| endpoint.event()).collect()
}

/// A server that has read the preface and a client's empty SETTINGS, its own first frames written away.
pub fn server(config: Config) -> Endpoint {
    let mut server = Endpoint::new(Role::Server, config);
    server.receive(doze_h2::endpoint::PREFACE).unwrap();
    server.receive(&raw(frame::SETTINGS, 0, 0, &[])).unwrap();
    written(&mut server);
    server
}

/// A client that has had a server's empty SETTINGS, its own first frames written away.
pub fn client(config: Config) -> Endpoint {
    let mut client = Endpoint::new(Role::Client, config);
    client.receive(&raw(frame::SETTINGS, 0, 0, &[])).unwrap();
    written(&mut client);
    client
}

/// The GOAWAY in `bytes`: its error code.
pub fn go_away(bytes: &[u8]) -> Option<u32> {
    frames(bytes)
        .into_iter()
        .find(|(head, _)| head.kind == frame::GOAWAY)
        .map(|(_, p)| u32::from_be_bytes(p[4..8].try_into().unwrap()))
}

/// The RST_STREAM frames in `bytes`: `(stream, code)`.
pub fn resets(bytes: &[u8]) -> Vec<(u32, u32)> {
    frames(bytes)
        .into_iter()
        .filter(|(head, _)| head.kind == frame::RST_STREAM)
        .map(|(head, p)| (head.stream, u32::from_be_bytes(p[..4].try_into().unwrap())))
        .collect()
}

/// A client and a server joined by nothing but their bytes.
pub struct Wire {
    pub client: Endpoint,
    pub server: Endpoint,
    /// DATA each side wrote, in order.
    pub client_sent: Vec<Sent>,
    pub server_sent: Vec<Sent>,
}

impl Wire {
    pub fn new(client: Config, server: Config) -> Wire {
        let mut wire = Wire {
            client: Endpoint::new(Role::Client, client),
            server: Endpoint::new(Role::Server, server),
            client_sent: Vec::new(),
            server_sent: Vec::new(),
        };
        wire.pump();
        wire
    }

    /// Carries bytes both ways until neither side has any to write.
    pub fn pump(&mut self) {
        loop {
            let mut up = Vec::new();
            self.client.write(&mut up, 64 * 1024, &mut self.client_sent);
            let mut down = Vec::new();
            self.server
                .write(&mut down, 64 * 1024, &mut self.server_sent);
            if up.is_empty() && down.is_empty() {
                return;
            }
            self.server.receive(&up).unwrap();
            self.client.receive(&down).unwrap();
        }
    }
}

pub fn request() -> Vec<doze_h2::Field> {
    [
        (":method", "POST"),
        (":scheme", "http"),
        (":path", "/moby.buildkit.v1.Control/Solve"),
        (":authority", "localhost"),
        ("content-type", "application/grpc"),
        ("te", "trailers"),
    ]
    .map(|(n, v)| doze_h2::Field::new(n, v))
    .to_vec()
}
