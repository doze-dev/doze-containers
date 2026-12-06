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
use std::net::{TcpListener, TcpStream};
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
                let _ = connection(&engine, stream);
                engine.idle();
            });
    }
}

fn connection<F: Fs>(engine: &Arc<Engine<F>>, stream: TcpStream) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let mut conn = Conn::new(stream, Vec::new());
    while let Some(head) = conn.head()? {
        let (path, query) = head.target.split_once('?').unwrap_or((&head.target, ""));
        let named = parts(path);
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
        if let (Some((name, "manifests", reference)), "PUT", 201, Some(digest)) =
            (named, head.method.as_str(), status, digest)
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
