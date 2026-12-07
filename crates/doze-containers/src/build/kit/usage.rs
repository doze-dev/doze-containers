//! BuildKit's cache, as the engine itself asks the builder about it: its size just before each stop (kept, so that
//! `docker system df` says it without waking anything) and a prune when Docker's `/build/prune` asks for one.
//!
//! The engine is then a gRPC client of the builder (`Control/DiskUsage`, `Control/Prune`), over `doze-h2`.
//! `docker buildx du` and `docker buildx prune` do not come this way: they are the CLI's own calls, relayed.

use std::sync::Arc;
use std::time::Duration;

use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_h2::grpc::{Message, Messages, frame, header, proto};
use doze_h2::io::connection;
use doze_h2::{Config, Event, Field, Role};

use super::{CacheFigure, Phase};
use crate::engine::{Engine, fault};
use crate::util::now_ms;

const DISK_USAGE: &str = "/moby.buildkit.v1.Control/DiskUsage";
const PRUNE: &str = "/moby.buildkit.v1.Control/Prune";
/// The file the last figure is kept in, under the state directory.
const FILE: &str = "builder-cache.json";

/// One record of BuildKit's cache (`UsageRecord`: 1 ID, 4 Size).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub id: String,
    pub bytes: u64,
}

/// The `UsageRecord`s of messages: a `DiskUsageResponse` (field 1, repeated) or one record each (a prune's stream).
#[must_use]
pub fn records(messages: &[Message], wrapped: bool) -> Vec<Record> {
    let read = |bytes: &[u8]| {
        let fields = proto::fields(bytes).ok()?;
        let id = String::from_utf8_lossy(proto::first_bytes(&fields, 1).unwrap_or_default())
            .into_owned();
        let bytes = fields.iter().find_map(|f| match (f.number, f.value) {
            (4, proto::Value::Varint(v)) => Some(v),
            _ => None,
        });
        Some(Record {
            id,
            bytes: bytes.unwrap_or(0),
        })
    };
    let mut out = Vec::new();
    for message in messages.iter().filter(|m| !m.compressed) {
        if wrapped {
            let Ok(fields) = proto::fields(&message.bytes) else {
                continue;
            };
            out.extend(
                fields
                    .iter()
                    .filter(|f| f.number == 1)
                    .filter_map(|f| match f.value {
                        proto::Value::Bytes(b) => read(b),
                        _ => None,
                    }),
            );
        } else {
            out.extend(read(&message.bytes));
        }
    }
    out
}

impl<F: Fs> Engine<F> {
    /// One call of the builder's: its answer's messages, once the call has ended well.
    fn builder_call(
        self: &Arc<Self>,
        id: &str,
        path: &str,
        request: &[u8],
    ) -> Result<Vec<Message>, Fault> {
        let stream = self.builder_connect(id, Duration::ZERO)?;
        let io = |e: std::io::Error| fault(ErrorCode::Internal, e.to_string());
        let (handle, mut reader) =
            connection(Role::Client, Config::default(), stream.split().map_err(io)?);
        let fields = [
            (":method", "POST"),
            (":scheme", "http"),
            (":path", path),
            (":authority", "localhost"),
            ("content-type", "application/grpc"),
            ("te", "trailers"),
        ]
        .map(|(n, v)| Field::new(n, v));
        let refused = || fault(ErrorCode::Internal, "the builder took no call");
        let call = handle.open(&fields, false).map_err(|_| refused())?;
        handle.send_data(
            call,
            frame(&Message {
                compressed: false,
                bytes: request.to_vec(),
            }),
            true,
        );
        let writer = handle.clone();
        let out = std::thread::spawn(move || writer.run_writer(stream, |_| {}));
        let (mut messages, mut whole, mut status) = (Messages::new(64 << 20), Vec::new(), None);
        while let Ok(Some(event)) = reader.event() {
            match event {
                Event::Data { data, .. } => {
                    handle.release(call, data.len());
                    if messages.push(&data, &mut whole).is_err() {
                        break;
                    }
                }
                Event::Headers {
                    fields,
                    end_stream: true,
                    ..
                } => {
                    status = header(&fields, b"grpc-status").map(<[u8]>::to_vec);
                    break;
                }
                Event::Reset { .. } | Event::GoAway { .. } => break,
                Event::Headers { .. } => {}
            }
        }
        handle.close();
        let _ = out.join();
        match status.as_deref() {
            Some(b"0") => Ok(whole),
            _ => Err(fault(
                ErrorCode::Internal,
                format!("the builder's {path} failed"),
            )),
        }
    }

    /// What BuildKit's cache holds now, by asking the running builder.
    ///
    /// # Errors
    /// The builder does not answer.
    pub fn builder_disk_usage(self: &Arc<Self>, id: &str) -> Result<u64, Fault> {
        let answer = self.builder_call(id, DISK_USAGE, &[])?;
        Ok(records(&answer, true).iter().map(|r| r.bytes).sum())
    }

    /// Prunes BuildKit's cache (everything with `all`, else what BuildKit counts as unused); answers what went.
    ///
    /// # Errors
    /// The builder does not answer.
    pub fn builder_prune(self: &Arc<Self>, id: &str, all: bool) -> Result<Vec<Record>, Fault> {
        let mut request = Vec::new();
        if all {
            proto::put(
                &mut request,
                &proto::Field {
                    number: 2,
                    value: proto::Value::Varint(1),
                },
            );
        }
        let answer = self.builder_call(id, PRUNE, &request)?;
        Ok(records(&answer, false))
    }

    /// The figure kept of BuildKit's cache (read from disk the first time).
    pub fn builder_cache(&self) -> Option<CacheFigure> {
        if let Some(figure) = self.kit.lock().cache {
            return Some(figure);
        }
        let read = doze_fs::fs::read_file(&self.fs, &self.config.state().join(FILE))
            .ok()
            .flatten()?;
        let value: serde_json::Value = serde_json::from_slice(&read).ok()?;
        let figure = CacheFigure {
            bytes: value.get("bytes")?.as_u64()?,
            at_ms: value.get("at_ms")?.as_u64()?,
        };
        self.kit.lock().cache = Some(figure);
        Some(figure)
    }

    /// Asks the running builder for its cache's size and keeps it (in memory and on disk).
    pub fn builder_measure(self: &Arc<Self>, id: &str) {
        let Ok(bytes) = self.builder_disk_usage(id) else {
            return;
        };
        let figure = CacheFigure {
            bytes,
            at_ms: now_ms(),
        };
        self.kit.lock().cache = Some(figure);
        let text = serde_json::json!({ "bytes": figure.bytes, "at_ms": figure.at_ms }).to_string();
        let _ =
            doze_fs::fs::write_durably(&self.fs, &self.config.state().join(FILE), text.as_bytes());
    }

    /// `/build/prune`'s part for BuildKit: when the kept figure says the cache holds something, the builder is
    /// started (the user asked; waking is allowed) and pruned, and the real figure is answered; when the builder
    /// never ran or held nothing, nothing is woken and nothing was there.
    ///
    /// # Errors
    /// The builder could not be had, or did not answer.
    pub fn builder_prune_for_docker(self: &Arc<Self>, all: bool) -> Result<Vec<Record>, Fault> {
        if self.builder_cache().is_none_or(|c| c.bytes == 0)
            && !matches!(self.kit.lock().phase, Phase::Running { .. })
        {
            return Ok(Vec::new());
        }
        self.builder_opened();
        let pruned = self
            .builder_up(&mut |_| {})
            .and_then(|id| self.builder_prune(&id, all).map(|gone| (id, gone)));
        if let Ok((id, _)) = &pruned {
            self.builder_measure(id);
        }
        self.builder_closed();
        pruned.map(|(_, gone)| gone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &[u8], size: u64) -> Vec<u8> {
        let mut out = Vec::new();
        proto::put_bytes(&mut out, 1, id);
        proto::put(
            &mut out,
            &proto::Field {
                number: 4,
                value: proto::Value::Varint(size),
            },
        );
        out
    }

    #[test]
    fn usage_records_are_read_from_a_disk_usage_answer_and_from_a_prunes_stream() {
        let mut answer = Vec::new();
        proto::put_bytes(&mut answer, 1, &record(b"a", 10));
        proto::put_bytes(&mut answer, 1, &record(b"b", 32));
        let wrapped = [Message {
            compressed: false,
            bytes: answer,
        }];
        let read = records(&wrapped, true);
        assert_eq!(read.iter().map(|r| r.bytes).sum::<u64>(), 42);
        let stream = [
            Message {
                compressed: false,
                bytes: record(b"x", 5),
            },
            Message {
                compressed: false,
                bytes: record(b"y", 7),
            },
        ];
        let gone = records(&stream, false);
        assert_eq!(
            gone,
            [
                Record {
                    id: "x".into(),
                    bytes: 5
                },
                Record {
                    id: "y".into(),
                    bytes: 7
                }
            ]
        );
    }
}
