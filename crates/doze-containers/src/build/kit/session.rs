//! `POST /session`: the CLI's side of a build (its build context, its logins, secrets and SSH agents), bridged to
//! the builder.
//!
//! On a Docker engine the daemon is the session's gRPC client over this connection and the CLI its server.
//! BuildKit's own client reaches a `buildkitd` the same way through one call, `Control/Session`: a stream of
//! `BytesMessage`s that carries the session connection's bytes, its headers sent as the call's metadata
//! (BuildKit's `session.Manager` reads them from either). So the bridge does not read the session: the CLI's
//! bytes go up as messages, the messages' bytes come down, and the `X-Docker-Expose-Session-*` headers go up as
//! metadata. The build context, which can be gigabytes, passes here: no more than 4 MiB (`AHEAD`) from the CLI
//! are queued for the builder at once.

use std::io::{Read, Write};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use doze_h2::grpc::{Message, Messages, frame, proto};
use doze_h2::io::{Handle, Reader, connection};
use doze_h2::{Config, Event, Field, Role};

use super::later::{Later, Side};
use crate::docker::Hijacked;

/// The CLI's bytes queued for the builder and not yet written: the reading thread waits above it.
const AHEAD: usize = 4 << 20;
/// What is read from the CLI at once: one message each.
const CHUNK: usize = 256 << 10;

/// The headers of `/session` that become the call's metadata.
#[must_use]
pub fn metadata(headers: &[(String, String)]) -> Vec<Field> {
    headers
        .iter()
        .filter(|(n, _)| {
            n.to_ascii_lowercase()
                .starts_with("x-docker-expose-session-")
        })
        .map(|(n, v)| Field::new(n.to_ascii_lowercase(), v.as_bytes()))
        .collect()
}

fn call(metadata: Vec<Field>) -> Vec<Field> {
    let mut fields = [
        (":method", "POST"),
        (":scheme", "http"),
        (":path", "/moby.buildkit.v1.Control/Session"),
        (":authority", "localhost"),
        ("content-type", "application/grpc"),
        ("te", "trailers"),
    ]
    .map(|(n, v)| Field::new(n, v))
    .to_vec();
    fields.extend(metadata);
    fields
}

/// Bytes queued and not yet written.
#[derive(Default)]
struct Ahead {
    bytes: Mutex<usize>,
    room: Condvar,
}

impl Ahead {
    fn add(&self, n: usize) {
        let mut bytes = self.bytes.lock().unwrap_or_else(PoisonError::into_inner);
        while *bytes > AHEAD {
            bytes = self
                .room
                .wait(bytes)
                .unwrap_or_else(PoisonError::into_inner);
        }
        *bytes += n;
    }

    fn written(&self, n: usize) {
        let mut bytes = self.bytes.lock().unwrap_or_else(PoisonError::into_inner);
        *bytes = bytes.saturating_sub(n);
        self.room.notify_all();
    }

    fn release_all(&self) {
        *self.bytes.lock().unwrap_or_else(PoisonError::into_inner) = 0;
        self.room.notify_all();
    }
}

/// Bridges one `/session` connection, taken over, to the builder, with `headers` the request's.
pub fn serve(headers: &[(String, String)], client: Hijacked, builder: &Arc<Later>) {
    let (mut to_client, mut from_client, close_client) = client;
    let (handle, mut reader) = connection(Role::Client, Config::default(), Side::of(builder));
    let Ok(stream) = handle.open(&call(metadata(headers)), false) else {
        close_client();
        return;
    };
    let ahead = Ahead::default();
    std::thread::scope(|s| {
        let (writer, ahead_ref) = (&handle, &ahead);
        s.spawn(move || {
            let _ = writer.run_writer(Side::of(builder), |sent| ahead_ref.written(sent.bytes));
            builder.close();
        });
        s.spawn(|| up(&mut from_client, &handle, stream, &ahead));
        down(&mut reader, &handle, stream, &mut to_client);
        let _ = to_client.flush();
        close_client();
        handle.close();
        ahead.release_all();
    });
}

/// The CLI's bytes to the builder, a message each read, never more than [`AHEAD`] queued.
fn up(from_client: &mut dyn Read, handle: &Handle, stream: u32, ahead: &Ahead) {
    let mut buffer = vec![0u8; CHUNK];
    loop {
        let n = match from_client.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let mut message = Vec::with_capacity(n + 8);
        proto::put_bytes(&mut message, 1, buffer.get(..n).unwrap_or_default());
        let data = frame(&Message {
            compressed: false,
            bytes: message,
        });
        ahead.add(data.len());
        if !handle.send_data(stream, data, false) {
            break;
        }
    }
    handle.send_data(stream, Vec::new(), true);
}

/// The builder's messages to the CLI, as the bytes they carry, until the call ends.
fn down<R: Read>(reader: &mut Reader<R>, handle: &Handle, stream: u32, to_client: &mut dyn Write) {
    let mut messages = Messages::new(16 << 20);
    let mut whole = Vec::new();
    while let Ok(Some(event)) = reader.event() {
        match event {
            Event::Data {
                data, end_stream, ..
            } => {
                let n = data.len();
                if messages.push(&data, &mut whole).is_err() {
                    break;
                }
                let mut sent = true;
                for message in whole.drain(..) {
                    let bytes = proto::fields(&message.bytes)
                        .ok()
                        .and_then(|f| proto::first_bytes(&f, 1).map(<[u8]>::to_vec))
                        .unwrap_or_default();
                    sent &= to_client.write_all(&bytes).is_ok();
                }
                handle.release(stream, n);
                if !sent || end_stream {
                    break;
                }
            }
            Event::Headers {
                end_stream: true, ..
            }
            | Event::Reset { .. }
            | Event::GoAway { .. } => break,
            Event::Headers { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_session_headers_become_metadata_in_lower_case() {
        let headers = [
            ("X-Docker-Expose-Session-Uuid".to_owned(), "abc".to_owned()),
            (
                "X-Docker-Expose-Session-Grpc-Method".to_owned(),
                "/moby.filesync.v1.FileSync/DiffCopy".to_owned(),
            ),
            ("Upgrade".to_owned(), "h2c".to_owned()),
        ];
        let fields = metadata(&headers);
        assert_eq!(
            fields,
            [
                Field::new("x-docker-expose-session-uuid", "abc"),
                Field::new(
                    "x-docker-expose-session-grpc-method",
                    "/moby.filesync.v1.FileSync/DiffCopy"
                ),
            ]
        );
        let all = call(fields);
        assert_eq!(
            doze_h2::grpc::header(&all, b":path"),
            Some(&b"/moby.buildkit.v1.Control/Session"[..])
        );
    }
}
