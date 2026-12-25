//! The engine's own registry as the builder reaches it: `doze-oci-registry` over the engine's blob store, served
//! on each connection the agent relays from the builder's `127.0.0.1:`[`super::REGISTRY_PORT`]. Nothing listens
//! on the host: there is no loopback listener and no `--registry-port`.
//!
//! One store, two ways in. A blob the engine pulled is a blob the registry can serve, and a layer the builder
//! pushes is a layer the engine can run from: nothing is copied either way. A push of what the engine has copies
//! no layer: the builder asks the repository for each blob first (`HEAD`), and a registry serves a blob only
//! through a repository that links it. When the blob is one of the engine's images', the repository is given the
//! link just before the question is answered, so the answer is "there" and the builder sends nothing. A build's
//! manifest is made an image by the import (`import.rs`), not when it is pushed.
//!
//! What may be thrown away is one rule for both: a blob is kept while an image of the engine's names it OR a
//! repository of the registry links it (`state::images::settle`). The registry's own collection is never run:
//! it would not know the engine's images.

use std::io::{self, Read};
use std::sync::Arc;

use doze_fs::fs::Fs;
use doze_oci_registry::{Headers, Method, Request};

use crate::docker::http::Conn;
use crate::engine::Engine;

/// What is read and thrown away of a body the registry did not take, before the connection is given up.
const MAX_DRAIN: u64 = 1 << 20;

/// `/v2/<name>/<kind>/<last>` taken apart: the repository, `blobs` or `manifests`, and the digest or tag.
fn parts(path: &str) -> Option<(&str, &str, &str)> {
    let rest = path.strip_prefix("/v2/")?;
    let (head, last) = rest.rsplit_once('/')?;
    let (name, kind) = head.rsplit_once('/')?;
    matches!(kind, "blobs" | "manifests").then_some((name, kind, last))
}

/// Whether the builder may not make this request.
fn refused_to_builder(method: &str, path: &str) -> bool {
    let writes = !matches!(method, "GET" | "HEAD");
    let ours = path
        .strip_prefix("/v2/")
        .and_then(|p| p.strip_prefix(super::PUSHED_REPOSITORY))
        .is_some_and(|p| p.starts_with('/') && !p.contains(".."));
    writes && !ours
}

/// What the engine answers the builder itself, before the registry: a refusal of a write outside its builds'
/// repositories, or the mirror of the engine's own images (`build/kit/mirror.rs`).
fn for_builder<F: Fs>(
    engine: &Arc<Engine<F>>,
    method: &str,
    path: &str,
    query: &str,
) -> Option<super::mirror::Answer> {
    if refused_to_builder(method, path) {
        let body = br#"{"errors":[{"code":"DENIED","message":"the builder writes only to its builds' repositories"}]}"#;
        let headers = vec![
            ("Content-Type", "application/json".to_owned()),
            ("Content-Length", body.len().to_string()),
        ];
        return Some((403, headers, Box::new(io::Cursor::new(body.to_vec()))));
    }
    let (name, kind, last) = parts(path)?;
    matches!(method, "GET" | "HEAD")
        .then(|| engine.builder_mirror(name, kind, last, query))
        .flatten()
}

/// Sends an answer of the engine's own; says whether the connection can take another request.
fn send_own<S: crate::docker::http::Stream>(
    conn: &mut Conn<S>,
    head: &crate::docker::http::Head,
    (status, headers, body): super::mirror::Answer,
) -> io::Result<bool> {
    let whole = conn.body(head)?.drain(MAX_DRAIN);
    let mut body = if head.method == "HEAD" {
        Box::new(io::empty())
    } else {
        body
    };
    conn.send_stream(status, &headers, &mut body)?;
    Ok(whole)
}

/// Serves one connection of the builder's to the registry until it ends: it reads anything, and writes only to a
/// build's own repository under `doze-build/`, which the engine imports from and nothing is adopted from by itself.
/// A Dockerfile's `RUN` step that reaches the port can then not put an image under a name.
///
/// # Errors
/// The connection fails.
pub fn connection<F: Fs, S: crate::docker::http::Stream>(
    engine: &Arc<Engine<F>>,
    stream: S,
) -> io::Result<()> {
    let mut conn = Conn::new(stream, Vec::new());
    while let Some(head) = conn.head()? {
        let (path, query) = head.target.split_once('?').unwrap_or((&head.target, ""));
        let named = parts(path);
        if let Some(answer) = for_builder(engine, &head.method, path, query) {
            if !send_own(&mut conn, &head, answer)? {
                break;
            }
            continue;
        }
        // A blob is stored, or found to be there, before the repository links it: nothing is collected in between
        // (`engine/images/writing.rs`).
        let held = engine.writing();
        if let (Some((name, "blobs", digest)), "HEAD" | "GET") = (named, head.method.as_str()) {
            engine.offer_blob(name, digest);
        }
        let mut headers = Headers::new();
        for (name, value) in &head.headers {
            headers.push(name.clone(), value.clone());
        }
        let (response, whole) = {
            let mut body = conn.body(&head)?;
            let request = Request {
                method: Method::parse(&head.method),
                path: path.to_owned(),
                query: query.to_owned(),
                headers,
                body: &mut body,
            };
            let response = engine.registry.handle(request);
            let whole = body.drain(MAX_DRAIN);
            (response, whole)
        };
        drop(held);
        let status = response.status;
        let out: Vec<(&str, String)> = response
            .headers
            .iter()
            .filter(|(n, _)| !(status == 204 && n.eq_ignore_ascii_case("Content-Length")))
            .map(|(n, v)| (n, v.to_owned()))
            .collect();
        let mut body: Box<dyn Read + Send> = if head.method == "HEAD" {
            Box::new(io::empty())
        } else {
            response.body.into_reader()
        };
        conn.send_stream(status, &out, &mut body)?;
        if !whole
            || head
                .header("connection")
                .is_some_and(|c| c.eq_ignore_ascii_case("close"))
        {
            break;
        }
    }
    Ok(())
}

/// A stream the agent hands over (the builder's connection to the engine's registry): its reads wait on their own.
impl crate::docker::http::Stream for Box<dyn crate::agent::Duplex> {}
