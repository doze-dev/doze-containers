//! BuildKit's `Solve`, as the docker CLI sends it to a Docker engine, made into one an upstream BuildKit can do.
//!
//! The docker CLI's buildx, on a Docker engine (its `docker` driver), always asks for the exporter `moby`: Moby's
//! own, which writes the result into Moby's image store. An upstream BuildKit has no such exporter. So the
//! request is rewritten field by field (`doze_h2::grpc::proto`; every other byte goes on as it came): a `moby`
//! exporter becomes the `image` exporter, pushing to a repository of the engine's own registry that the builder
//! reaches on its `127.0.0.1` ([`super::REGISTRY_PORT`]). When the build has finished, the engine records the
//! pushed image under the names the CLI asked for ([`super::import`]), and the answer is rewritten to say what
//! Moby's exporter says: the image's id (its config digest) and its names.
//!
//! `SolveRequest` (BuildKit's `api/services/control/control.proto`): 3 `ExporterDeprecated`, 4
//! `ExporterAttrsDeprecated` (a map), 7 `FrontendAttrs` (a map), 13 `Exporters` (`Exporter`: 1 `Type`, 2
//! `Attrs`). A client sets 13 and, for older daemons, 3 and 4 from the first of them; BuildKit uses 13 when it
//! is set. `SolveResponse`: 1 `ExporterResponse` (a map).

use doze_h2::grpc::proto::{self, Field, Value};

/// What a rewritten Solve asks the engine to do when it ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    /// The repository and tag the builder pushes to, as the builder names it (`127.0.0.1:PORT/doze-build/ID:latest`).
    pub pushed: String,
    /// The names the CLI asked for (`-t`), in full or as typed; none for an image with no name.
    pub names: Vec<String>,
}

/// A Solve, rewritten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewritten {
    pub bytes: Vec<u8>,
    /// Set when the request had a `moby` exporter.
    pub import: Option<Import>,
    /// The build asked for its base images from the registry, not a local copy (`--pull`: the frontend attribute
    /// `image-resolve-mode` is `pull`).
    pub pull: bool,
}

/// The `Exporter` of field 13, read.
struct Exporter<'a> {
    kind: &'a [u8],
    attrs: Vec<(&'a [u8], &'a [u8])>,
}

fn exporter_of(bytes: &[u8]) -> Option<Exporter<'_>> {
    let fields = proto::fields(bytes).ok()?;
    Some(Exporter {
        kind: proto::first_bytes(&fields, 1).unwrap_or_default(),
        attrs: proto::string_map(&fields, 2),
    })
}

fn put_exporter(out: &mut Vec<u8>, kind: &[u8], attrs: &[(&[u8], &[u8])]) {
    let mut message = Vec::new();
    proto::put_bytes(&mut message, 1, kind);
    for (key, value) in attrs {
        proto::put_map_entry(&mut message, 2, key, value);
    }
    proto::put_bytes(out, 13, &message);
}

/// The `image` exporter that stands for a `moby` one: every attribute kept (compression, annotations, labels;
/// BuildKit's image exporter reads what it knows), the name replaced by `pushed`, and a push to the engine's
/// registry, which is plain HTTP on the builder's own loopback (`buildkitd.toml` says `http = true` for it: with
/// `registry.insecure` BuildKit tries TLS first and waits out its 10 s handshake timeout on every push).
fn as_image(out: &mut Vec<u8>, moby: &Exporter<'_>, pushed: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut attrs: Vec<(&[u8], &[u8])> = Vec::new();
    for (key, value) in &moby.attrs {
        match *key {
            b"name" => names.extend(
                String::from_utf8_lossy(value)
                    .split(',')
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .map(str::to_owned),
            ),
            b"push" | b"unpack" | b"registry.insecure" | b"name-canonical" => {}
            _ => attrs.push((key, value)),
        }
    }
    attrs.push((b"name", pushed.as_bytes()));
    attrs.push((b"push", b"true"));
    put_exporter(out, b"image", &attrs);
    names
}

/// Rewrites a `SolveRequest`. `pushed` is the repository and tag this build is to push to. A message that is not
/// a protocol buffer goes on unchanged: BuildKit answers it.
#[must_use]
pub fn request(bytes: &[u8], pushed: &str) -> Rewritten {
    let unchanged = || Rewritten {
        bytes: bytes.to_vec(),
        import: None,
        pull: false,
    };
    let Ok(fields) = proto::fields(bytes) else {
        return unchanged();
    };
    let pull = proto::string_map(&fields, 7)
        .iter()
        .any(|(k, v)| *k == b"image-resolve-mode" && *v == b"pull");
    let mut exporters: Vec<Exporter<'_>> = fields
        .iter()
        .filter(|f| f.number == 13)
        .filter_map(|f| match f.value {
            Value::Bytes(b) => exporter_of(b),
            _ => None,
        })
        .collect();
    if exporters.is_empty()
        && let Some(kind) = proto::first_bytes(&fields, 3).filter(|k| !k.is_empty())
    {
        exporters.push(Exporter {
            kind,
            attrs: proto::string_map(&fields, 4),
        });
    }
    if !exporters.iter().any(|e| e.kind == b"moby") {
        return Rewritten {
            pull,
            ..unchanged()
        };
    }
    let mut out = Vec::with_capacity(bytes.len() + 128);
    for field in fields.iter().filter(|f| !matches!(f.number, 3 | 4 | 13)) {
        proto::put(&mut out, field);
    }
    let mut import = None;
    for exporter in &exporters {
        if exporter.kind == b"moby" && import.is_none() {
            let names = as_image(&mut out, exporter, pushed);
            import = Some(Import {
                pushed: pushed.to_owned(),
                names,
            });
        } else if exporter.kind != b"moby" {
            put_exporter(&mut out, exporter.kind, &exporter.attrs);
        }
    }
    Rewritten {
        bytes: out,
        import,
        pull,
    }
}

/// What the engine made of the build: the image's config digest (Docker's image id) and the names it now has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub id: String,
    pub names: Vec<String>,
}

/// Rewrites a `SolveResponse` to Moby's exporter's: `containerimage.digest` and `containerimage.config.digest`
/// are the image's id, `image.name` its names; the image exporter's descriptor (of the pushed manifest, a name
/// the CLI never asked for) is left out. Every other entry is kept.
#[must_use]
pub fn response(bytes: &[u8], made: &Made) -> Vec<u8> {
    let Ok(fields) = proto::fields(bytes) else {
        return bytes.to_vec();
    };
    let mut out = Vec::with_capacity(bytes.len());
    for field in fields.iter().filter(|f| f.number != 1) {
        proto::put(&mut out, field);
    }
    let replaced: [&[u8]; 4] = [
        b"containerimage.digest",
        b"containerimage.config.digest",
        b"containerimage.descriptor",
        b"image.name",
    ];
    for (key, value) in proto::string_map(&fields, 1) {
        if !replaced.contains(&key) {
            proto::put_map_entry(&mut out, 1, key, value);
        }
    }
    let id = made.id.as_bytes();
    proto::put_map_entry(&mut out, 1, b"containerimage.digest", id);
    proto::put_map_entry(&mut out, 1, b"containerimage.config.digest", id);
    if !made.names.is_empty() {
        proto::put_map_entry(&mut out, 1, b"image.name", made.names.join(",").as_bytes());
    }
    out
}

/// A field of a message, for tests and the fuzz target to build requests with.
#[doc(hidden)]
#[must_use]
pub fn field(number: u32, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    proto::put(
        &mut out,
        &Field {
            number,
            value: Value::Bytes(bytes),
        },
    );
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn exporter(kind: &[u8], attrs: &[(&[u8], &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        put_exporter(&mut out, kind, attrs);
        out
    }

    /// What buildx's docker driver sends for `docker build -t web -t web:v2 --pull .`.
    pub(crate) fn cli_request() -> Vec<u8> {
        let mut out = field(1, b"ref-1");
        out.extend(field(2, b"\x0a\x03llb"));
        out.extend(field(3, b"moby"));
        proto::put_map_entry(&mut out, 4, b"name", b"docker.io/library/web:latest");
        out.extend(field(5, b"session-1"));
        proto::put_map_entry(&mut out, 7, b"image-resolve-mode", b"pull");
        out.extend(exporter(
            b"moby",
            &[
                (
                    b"name",
                    b"docker.io/library/web:latest,docker.io/library/web:v2",
                ),
                (b"compression", b"zstd"),
            ],
        ));
        out
    }

    #[test]
    fn a_moby_export_becomes_a_push_to_the_engine_and_the_rest_goes_on_unchanged() {
        let pushed = "127.0.0.1:15000/doze-build/abc:latest";
        let rewritten = request(&cli_request(), pushed);
        assert!(rewritten.pull);
        assert_eq!(
            rewritten.import,
            Some(Import {
                pushed: pushed.to_owned(),
                names: vec![
                    "docker.io/library/web:latest".into(),
                    "docker.io/library/web:v2".into()
                ],
            })
        );
        let fields = proto::fields(&rewritten.bytes).unwrap_or_default();
        assert_eq!(proto::first_bytes(&fields, 1), Some(&b"ref-1"[..]));
        assert_eq!(proto::first_bytes(&fields, 2), Some(&b"\x0a\x03llb"[..]));
        assert_eq!(proto::first_bytes(&fields, 5), Some(&b"session-1"[..]));
        assert!(fields.iter().all(|f| f.number != 3 && f.number != 4));
        let exporters: Vec<&Field<'_>> = fields.iter().filter(|f| f.number == 13).collect();
        assert_eq!(exporters.len(), 1);
        let Some(Value::Bytes(only)) = exporters.first().map(|f| f.value) else {
            unreachable!("an exporter is a message")
        };
        let read = exporter_of(only).map(|e| {
            (
                e.kind.to_vec(),
                e.attrs
                    .iter()
                    .map(|(k, v)| (k.to_vec(), v.to_vec()))
                    .collect::<Vec<_>>(),
            )
        });
        let (kind, attrs) = read.unwrap_or_default();
        assert_eq!(kind, b"image");
        let attr = |name: &[u8]| {
            attrs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(attr(b"name"), Some(pushed.as_bytes().to_vec()));
        assert_eq!(attr(b"push"), Some(b"true".to_vec()));
        assert_eq!(attr(b"registry.insecure"), None);
        assert_eq!(attr(b"compression"), Some(b"zstd".to_vec()));
    }

    #[test]
    fn an_older_client_with_only_the_deprecated_fields_is_rewritten_too() {
        let mut old = field(3, b"moby");
        proto::put_map_entry(&mut old, 4, b"name", b"web");
        let rewritten = request(&old, "127.0.0.1:15000/doze-build/x:latest");
        assert_eq!(
            rewritten.import.map(|i| i.names),
            Some(vec!["web".to_owned()])
        );
        assert!(!rewritten.pull);
    }

    #[test]
    fn other_exports_and_what_is_not_a_message_go_on_as_they_came() {
        let local = exporter(b"local", &[(b"dest", b"/out")]);
        let rewritten = request(&local, "p");
        assert_eq!((rewritten.bytes, rewritten.import), (local, None));
        let junk = vec![0xff, 0xff, 0xff];
        assert_eq!(request(&junk, "p").bytes, junk);
        let unnamed = exporter(b"moby", &[]);
        assert_eq!(
            request(&unnamed, "p").import.map(|i| i.names),
            Some(Vec::new())
        );
    }

    #[test]
    fn the_answer_says_what_mobys_exporter_says() {
        let mut answer = Vec::new();
        proto::put_map_entry(&mut answer, 1, b"containerimage.digest", b"sha256:manifest");
        proto::put_map_entry(&mut answer, 1, b"containerimage.descriptor", b"eyJ9");
        proto::put_map_entry(
            &mut answer,
            1,
            b"image.name",
            b"127.0.0.1:15000/doze-build/x:latest",
        );
        proto::put_map_entry(&mut answer, 1, b"buildx.build.ref", b"kept");
        let made = Made {
            id: "sha256:config".into(),
            names: vec!["docker.io/library/web:latest".into()],
        };
        let out = response(&answer, &made);
        let fields = proto::fields(&out).unwrap_or_default();
        let map = proto::string_map(&fields, 1);
        let get = |k: &[u8]| map.iter().find(|(key, _)| *key == k).map(|(_, v)| *v);
        assert_eq!(get(b"containerimage.digest"), Some(&b"sha256:config"[..]));
        assert_eq!(
            get(b"containerimage.config.digest"),
            Some(&b"sha256:config"[..])
        );
        assert_eq!(
            get(b"image.name"),
            Some(&b"docker.io/library/web:latest"[..])
        );
        assert_eq!(get(b"buildx.build.ref"), Some(&b"kept"[..]));
        assert_eq!(get(b"containerimage.descriptor"), None);
    }
}
