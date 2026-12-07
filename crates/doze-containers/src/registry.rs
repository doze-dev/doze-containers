//! The engine's own registry: `doze-oci-registry` served on a loopback port, over the engine's blob store.
//!
//! One store, two ways in. A blob the engine pulled is a blob the registry can serve, and a layer pushed to the
//! registry is a layer the engine can run from: nothing is copied either way. Two things make that true beyond
//! sharing the directory:
//!
//! - **A push of what the engine has copies no layer.** `docker push` asks the repository for each blob first
//!   (`HEAD`), and a registry serves a blob only through a repository that links it. When the blob is one of the
//!   engine's images', the repository is given the link just before the question is answered, so the answer is
//!   "there" and the client sends nothing.
//! - **A pushed image runs without a pull.** When a manifest is accepted, the engine reads it from the store,
//!   converts its layers and records the image under the name it was pushed as.
//!
//! What may be thrown away is one rule for both: a blob is kept while an image of the engine's names it OR a
//! repository of the registry links it (`state::images::settle`). The registry's own collection is never run:
//! it would not know the engine's images.

use std::io::{self, Read};
use std::net::TcpListener;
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

/// Serves the registry on `listener` until it fails.
pub fn serve<F: Fs>(engine: &Arc<Engine<F>>, listener: &TcpListener) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            break;
        };
        let engine = Arc::clone(engine);
        let _ = std::thread::Builder::new()
            .name("registry".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                engine.busy();
                let _ = stream.set_nodelay(true);
                let _ = connection(&engine, stream, Served::Port);
                engine.idle();
            });
    }
}

/// Who a connection is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Served {
    /// The loopback port (`--registry-port`): the user's own `docker push` and `pull`.
    Port,
    /// The builder of BuildKit builds, on its own loopback (`build/kit`): it reads anything, and writes only to a
    /// build's own repository under `doze-build/`, which the engine imports from and nothing is adopted from by
    /// itself. A Dockerfile's `RUN` step that reaches the port can then not put an image under a name.
    Builder,
}

/// Whether the builder may not make this request.
fn refused_to_builder(method: &str, path: &str) -> bool {
    let writes = !matches!(method, "GET" | "HEAD");
    let ours = path
        .strip_prefix("/v2/")
        .and_then(|p| p.strip_prefix(crate::build::kit::PUSHED_REPOSITORY))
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
) -> Option<crate::build::kit::mirror::Answer> {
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
    (status, headers, body): crate::build::kit::mirror::Answer,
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

/// Serves one connection to the registry until it ends.
///
/// # Errors
/// The connection fails.
pub fn connection<F: Fs, S: crate::docker::http::Stream>(
    engine: &Arc<Engine<F>>,
    stream: S,
    served: Served,
) -> io::Result<()> {
    let mut conn = Conn::new(stream, Vec::new());
    while let Some(head) = conn.head()? {
        let (path, query) = head.target.split_once('?').unwrap_or((&head.target, ""));
        let named = parts(path);
        let own = (served == Served::Builder)
            .then(|| for_builder(engine, &head.method, path, query))
            .flatten();
        if let Some(answer) = own {
            if !send_own(&mut conn, &head, answer)? {
                break;
            }
            continue;
        }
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
        let status = response.status;
        let digest = response
            .headers
            .get("Docker-Content-Digest")
            .map(str::to_owned);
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
        if let (Some((name, "manifests", reference)), "PUT", 201, Some(digest), Served::Port) =
            (named, head.method.as_str(), status, digest, served)
        {
            let host = head.header("host").unwrap_or("localhost");
            engine.pushed(host, name, reference, &digest);
        }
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
