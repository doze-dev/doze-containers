//! What the engine adds to a build's own progress: a step of its own, shown by the CLI as BuildKit's are.
//!
//! buildx asks the builder for its workers before anything else, and that call waits while the builder is fetched
//! and started; the build's progress (`Control/Status`) is asked for only after it. So the fetch is said as a step
//! that has already ended, at the head of the first progress the builder sends: a `StatusResponse` whose one
//! vertex is the fetch, put in front of BuildKit's own (two encoded messages of one type, one after the other, are
//! read as one, their repeated fields joined).

use std::time::{SystemTime, UNIX_EPOCH};

use doze_h2::grpc::proto::{self, Field, Value};

/// A step the engine did for a build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub name: String,
    pub started: SystemTime,
    pub completed: SystemTime,
}

/// `google.protobuf.Timestamp`: 1 seconds, 2 nanos.
fn timestamp(at: SystemTime) -> Vec<u8> {
    let since = at.duration_since(UNIX_EPOCH).unwrap_or_default();
    let mut out = Vec::new();
    let varint = |number, value| Field {
        number,
        value: Value::Varint(value),
    };
    proto::put(&mut out, &varint(1, since.as_secs()));
    proto::put(&mut out, &varint(2, u64::from(since.subsec_nanos())));
    out
}

/// A `StatusResponse` (field 1, `Vertex`: 1 digest, 3 name, 5 started, 6 completed) of the step, finished.
#[must_use]
pub fn status(step: &Step) -> Vec<u8> {
    let mut vertex = Vec::new();
    proto::put_bytes(
        &mut vertex,
        1,
        b"sha256:0000000000000000000000000000000000000000000000000000000000d02e00",
    );
    proto::put_bytes(&mut vertex, 3, step.name.as_bytes());
    proto::put_bytes(&mut vertex, 5, &timestamp(step.started));
    proto::put_bytes(&mut vertex, 6, &timestamp(step.completed));
    let mut out = Vec::new();
    proto::put_bytes(&mut out, 1, &vertex);
    out
}

/// The text that names a build's own repository in the builder's progress (`pushing manifest for …`).
const PUSHED: &[u8] = b"/doze-build/";

/// A `StatusResponse` with every name of a build's own repository (`127.0.0.1:PORT/doze-build/ID:latest`) put as
/// the CLI's name for the image, from `names` (the repository, the name), in the names and ids of its vertexes
/// (field 1: 1 digest, 3 name) and their statuses (field 2: 1 id, 2 vertex, 3 name). Unchanged when there is none.
#[must_use]
pub fn rename(bytes: &[u8], names: &[(String, String)]) -> Vec<u8> {
    let mentions = bytes.windows(PUSHED.len()).any(|w| w == PUSHED);
    let Some(fields) = mentions.then(|| proto::fields(bytes).ok()).flatten() else {
        return bytes.to_vec();
    };
    let mut out = Vec::with_capacity(bytes.len());
    for field in &fields {
        match (field.number, field.value) {
            (1 | 2, Value::Bytes(inner)) => {
                proto::put_bytes(&mut out, field.number, &rename_in(inner, names))
            }
            _ => proto::put(&mut out, field),
        }
    }
    out
}

/// One vertex or status, its text fields renamed.
fn rename_in(message: &[u8], names: &[(String, String)]) -> Vec<u8> {
    let Ok(fields) = proto::fields(message) else {
        return message.to_vec();
    };
    let mut out = Vec::with_capacity(message.len());
    for field in &fields {
        match (field.number, field.value) {
            (1 | 3, Value::Bytes(text)) => {
                let mut text = String::from_utf8_lossy(text).into_owned();
                for (pushed, name) in names {
                    text = text.replace(pushed.as_str(), name);
                }
                proto::put_bytes(&mut out, field.number, text.as_bytes());
            }
            _ => proto::put(&mut out, field),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_builds_own_repository_is_named_as_the_cli_named_the_image() {
        let pushed = "127.0.0.1:15000/doze-build/ab12:latest";
        let mut status = Vec::new();
        proto::put_bytes(
            &mut status,
            1,
            format!("pushing manifest for {pushed}@sha256:1").as_bytes(),
        );
        proto::put_bytes(&mut status, 2, b"sha256:v");
        let mut answer = Vec::new();
        proto::put_bytes(&mut answer, 2, &status);
        let names = [(pushed.to_owned(), "docker.io/library/web:latest".to_owned())];
        let out = rename(&answer, &names);
        let fields = proto::fields(&out).unwrap_or_default();
        let inner =
            proto::fields(proto::first_bytes(&fields, 2).unwrap_or_default()).unwrap_or_default();
        assert_eq!(
            proto::first_bytes(&inner, 1),
            Some(&b"pushing manifest for docker.io/library/web:latest@sha256:1"[..])
        );
        assert_eq!(proto::first_bytes(&inner, 2), Some(&b"sha256:v"[..]));
        let plain = status.clone();
        assert_eq!(rename(b"\x0a\x01x", &names), b"\x0a\x01x".to_vec());
        assert!(!plain.is_empty());
    }

    #[test]
    fn the_step_is_one_finished_vertex_with_its_name() {
        let started = UNIX_EPOCH + std::time::Duration::from_millis(1_700_000_000_250);
        let step = Step {
            name: "[doze] fetching the builder".into(),
            started,
            completed: started + std::time::Duration::from_secs(21),
        };
        let bytes = status(&step);
        let fields = proto::fields(&bytes).unwrap_or_default();
        let vertex = proto::first_bytes(&fields, 1).unwrap_or_default();
        let parts = proto::fields(vertex).unwrap_or_default();
        assert_eq!(
            proto::first_bytes(&parts, 3),
            Some(&b"[doze] fetching the builder"[..])
        );
        let started =
            proto::fields(proto::first_bytes(&parts, 5).unwrap_or_default()).unwrap_or_default();
        assert_eq!(
            started.first().map(|f| f.value),
            Some(Value::Varint(1_700_000_000))
        );
        assert_eq!(
            started.get(1).map(|f| f.value),
            Some(Value::Varint(250_000_000))
        );
    }
}
