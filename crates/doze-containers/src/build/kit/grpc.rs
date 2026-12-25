//! `POST /grpc`: BuildKit's control API (`moby.buildkit.v1.Control`), relayed to the builder.
//!
//! Every call goes through as it came (`ListWorkers`, `Info`, `Status`, `DiskUsage`, `Prune`, the history), stream
//! for stream, by `doze-h2`'s relay. `Solve` alone is read: its request is rewritten ([`super::solve`]), and when it
//! has finished the image is imported ([`super::import`]) before its answer, rewritten too, goes back. While
//! the import runs, the builder's other answers on this connection wait; the CLI's progress pauses for that long.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use doze_fs::fs::Fs;
use doze_h2::Field;
use doze_h2::grpc::{Message, header};
use doze_h2::relay::{Tap, relay};

use super::later::{Later, Side};
use super::solve::{self, Import, Made};
use super::{PUSHED_REPOSITORY, REGISTRY_PORT};
use crate::docker::Hijacked;
use crate::engine::Engine;

const SOLVE: &[u8] = b"/moby.buildkit.v1.Control/Solve";
const STATUS: &[u8] = b"/moby.buildkit.v1.Control/Status";

/// What one Solve stream is waiting to do.
#[derive(Debug, Default)]
struct Pending {
    /// The repository of a build that asked for `--pull`: the mirror answers nothing until it ends.
    pulling: Option<String>,
    /// What this build pushes as, until it ends: its progress names it as the CLI named the image.
    pushed: Option<String>,
    import: Option<Import>,
    /// The import failed: the answer's trailers say so in place of success.
    failed: Option<String>,
}

/// Reads the Solves of one connection.
struct Solves<'a, F: Fs> {
    engine: &'a Arc<Engine<F>>,
    streams: Mutex<HashMap<u32, Pending>>,
    /// The progress streams (`Control/Status`): the first answer on one says what the engine did first.
    statuses: Mutex<std::collections::HashSet<u32>>,
    builder: &'a Arc<Later>,
}

impl<F: Fs> Solves<'_, F> {
    fn streams(&self) -> std::sync::MutexGuard<'_, HashMap<u32, Pending>> {
        self.streams.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<F: Fs> Tap for Solves<'_, F> {
    fn wants(&self, stream: u32, fields: &[Field]) -> bool {
        let path = header(fields, b":path");
        if path == Some(STATUS) {
            self.statuses
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(stream);
        }
        path == Some(SOLVE) || path == Some(STATUS)
    }

    fn request(&self, stream: u32, message: Message) -> Message {
        let status = self
            .statuses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&stream);
        if message.compressed || status {
            return message;
        }
        let id = crate::util::random_hex(16).unwrap_or_default();
        let pushed = format!("127.0.0.1:{REGISTRY_PORT}/{PUSHED_REPOSITORY}/{id}:latest");
        let rewritten = solve::request(&message.bytes, &pushed);
        let mut streams = self.streams();
        let pending = streams.entry(stream).or_default();
        if rewritten.pull {
            self.engine.kit.lock().pulling.insert(pushed.clone(), ());
            pending.pulling = Some(pushed.clone());
        }
        if let Some(import) = &rewritten.import {
            self.engine
                .kit
                .lock()
                .pending
                .insert(pushed.clone(), import.clone());
        }
        pending.pushed = Some(pushed);
        pending.import = rewritten.import;
        drop(streams);
        Message {
            compressed: false,
            bytes: rewritten.bytes,
        }
    }

    #[allow(clippy::print_stderr)] // WHY: an import that failed is in the daemon's log as well as the CLI's answer
    fn response(&self, stream: u32, message: Message) -> Message {
        let status = self
            .statuses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&stream);
        if status {
            if message.compressed {
                return message;
            }
            let (step, names) = {
                let mut kit = self.engine.kit.lock();
                let names: Vec<(String, String)> = kit
                    .pending
                    .iter()
                    .map(|(pushed, import)| (pushed.clone(), shown(import)))
                    .collect();
                (kit.step.take(), names)
            };
            let mut bytes = step
                .map(|s| super::progress::status(&s))
                .unwrap_or_default();
            bytes.extend(super::progress::rename(&message.bytes, &names));
            return Message {
                compressed: false,
                bytes,
            };
        }
        let import = self
            .streams()
            .get_mut(&stream)
            .and_then(|p| p.import.take());
        let Some(import) = import else {
            return message;
        };
        match self.engine.builder_import(&import) {
            Ok(made) => Message {
                compressed: false,
                bytes: solve::response(&message.bytes, &made),
            },
            Err(why) => {
                eprintln!("buildkit: importing {}: {}", import.pushed, why.message);
                let text = format!(
                    "the build finished, but the engine could not keep its image: {}",
                    why.message
                );
                self.streams().entry(stream).or_default().failed = Some(text);
                Message {
                    compressed: false,
                    bytes: solve::response(
                        &message.bytes,
                        &Made {
                            id: String::new(),
                            names: Vec::new(),
                        },
                    ),
                }
            }
        }
    }

    fn slow(&self, stream: u32) -> bool {
        self.streams()
            .get(&stream)
            .is_some_and(|p| p.import.is_some())
    }

    fn unavailable(&self) -> Option<String> {
        self.builder.failure().map(|why| {
            format!("Doze Containers could not start its builder for docker build: {why}")
        })
    }

    fn trailers(&self, stream: u32, fields: Vec<Field>) -> Vec<Field> {
        let failed = self
            .streams()
            .get_mut(&stream)
            .and_then(|p| p.failed.take());
        let Some(text) = failed else {
            return fields;
        };
        let mut fields: Vec<Field> = fields
            .into_iter()
            .filter(|f| f.name != b"grpc-status" && f.name != b"grpc-message")
            .collect();
        fields.push(Field::new("grpc-status", "13"));
        fields.push(Field::new("grpc-message", percent(&text)));
        fields
    }

    fn ended(&self, stream: u32) {
        self.statuses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&stream);
        let pending = self.streams().remove(&stream);
        if let Some(pending) = pending {
            self.forget(pending);
        }
    }
}

impl<F: Fs> Solves<'_, F> {
    /// Takes out of the engine-wide builder state what one Solve put there.
    fn forget(&self, pending: Pending) {
        let mut kit = self.engine.kit.lock();
        if let Some(pushed) = pending.pulling {
            kit.pulling.remove(&pushed);
        }
        if let Some(pushed) = pending.pushed {
            kit.pending.remove(&pushed);
            drop(kit);
            // Gone already if it was imported.
            self.engine.forget_pushed(&pushed);
        }
    }
}

/// A connection can end with Solves still open: a client killed without a reset, a lost socket, a builder or a
/// VM that died mid-build. The relay tells no stream's end then, so whatever those Solves put in the
/// engine-wide state goes with the connection. Left there, one `--pull` entry would keep the mirror of local
/// images answering 404 to every later build until the daemon was replaced.
impl<F: Fs> Drop for Solves<'_, F> {
    fn drop(&mut self) {
        let open: Vec<Pending> = self.streams().drain().map(|(_, pending)| pending).collect();
        for pending in open {
            self.forget(pending);
        }
    }
}

/// How a build's own repository is shown in its progress: the first name the CLI gave the image, or what it is.
fn shown(import: &Import) -> String {
    import
        .names
        .first()
        .cloned()
        .unwrap_or_else(|| "this engine's images".to_owned())
}

/// gRPC's `grpc-message`: percent-encoded outside printable ASCII.
fn percent(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if (0x20..0x7f).contains(&byte) && byte != b'%' {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Relays one `/grpc` connection, taken over, to the builder until either side closes.
pub fn serve<F: Fs>(engine: &Arc<Engine<F>>, client: Hijacked, builder: &Arc<Later>) {
    let (to_client, from_client, close_client) = client;
    let solves = Solves {
        engine,
        streams: Mutex::default(),
        statuses: Mutex::default(),
        builder,
    };
    let shut_builder = || builder.close();
    relay(
        (from_client, to_client),
        (Side::of(builder), Side::of(builder)),
        (&close_client, &shut_builder),
        &solves,
    );
    close_client();
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Arc;

    use doze_fs::sim::SimFs;
    use doze_h2::grpc::Message;
    use doze_h2::relay::Tap;

    use super::{Later, Mutex, Solves};
    use crate::testkit::{World, config, engine};

    /// A `docker build --pull` whose connection ends with its Solve still open (the client was killed and sent
    /// no reset) leaves nothing in the engine-wide state: the mirror of local images answers the next build.
    #[test]
    fn a_pull_build_whose_connection_ends_mid_stream_does_not_keep_the_mirror_off() {
        let engine = engine(&SimFs::new(), &Arc::new(World::default()), config());
        let builder = Later::new();
        let solves = Solves {
            engine: &engine,
            streams: Mutex::default(),
            statuses: Mutex::default(),
            builder: &builder,
        };
        let solve = Message {
            compressed: false,
            bytes: crate::build::kit::solve::tests::cli_request(),
        };
        let _ = solves.request(1, solve);
        {
            let kit = engine.kit.lock();
            assert_eq!((kit.pulling.len(), kit.pending.len()), (1, 1));
        }

        // The relay returns without having told this stream's end, and `serve` lets go of the tap.
        drop(solves);

        let kit = engine.kit.lock();
        assert!(kit.pulling.is_empty(), "the --pull flag went with it");
        assert!(kit.pending.is_empty(), "and the build's names");
    }
}
