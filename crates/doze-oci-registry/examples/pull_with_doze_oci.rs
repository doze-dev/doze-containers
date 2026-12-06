//! Pulls an image from a running registry with doze's own client, `doze_oci::Puller`, over a plain TCP connection,
//! into a blob store of its own, and verifies every blob it fetched:
//! `cargo run -p doze-oci-registry --example pull_with_doze_oci -- <reference> <store directory> [platform]`.
//!
//! The registry must speak plain HTTP on `localhost` or `127.0.0.1` (the client uses HTTPS for anything else), as
//! `examples/serve.rs` does: `localhost:5599/real/alpine:3.20`.
#![allow(
    clippy::print_stdout,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;

use doze_fs::fs::RealFs;
use doze_oci::{
    BlobStore, Error, HttpRequest, HttpResponse, Platform, Puller, Reference, Transport,
};

/// One connection for each request, closed by the server at the end of the body.
struct Tcp;

impl Transport for Tcp {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, Error> {
        let rest = request
            .url
            .strip_prefix("http://")
            .expect("a plain http URL");
        let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let mut stream = TcpStream::connect(host)?;
        let mut head = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
        for (name, value) in &request.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes())?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let status = line
            .split(' ')
            .nth(1)
            .and_then(|s| s.parse().ok())
            .expect("a status line");
        let mut headers = Vec::new();
        loop {
            line.clear();
            reader.read_line(&mut line)?;
            let Some((name, value)) = line.trim_end().split_once(':') else {
                break;
            };
            headers.push((name.trim().to_owned(), value.trim().to_owned()));
        }
        let length = headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case("Content-Length"));
        let length: u64 = length
            .and_then(|(_, v)| v.parse().ok())
            .expect("a Content-Length");
        Ok(HttpResponse {
            status,
            headers,
            body: Box::new(reader.take(length)),
        })
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let reference: Reference = args[1].parse().expect("reference");
    let platform: Platform = args
        .get(3)
        .map_or_else(Platform::host_linux, |p| p.parse().expect("platform"));
    let store = BlobStore::open(RealFs, Path::new(&args[2])).expect("store");
    let pulled = Puller::new(&Tcp, &store)
        .pull(&reference, &platform, &mut |_| {})
        .expect("pull");
    let blobs = store.list().expect("list");
    for (digest, _) in &blobs {
        assert!(
            store.verify(digest).expect("verify"),
            "{digest} does not hash to its name"
        );
    }
    let wanted = [&pulled.manifest.config]
        .into_iter()
        .chain(&pulled.manifest.layers);
    for descriptor in wanted {
        let size = store.size(&descriptor.digest).expect("size");
        assert_eq!(
            size,
            Some(descriptor.size),
            "{} is missing or the wrong size",
            descriptor.digest
        );
    }
    let bytes: u64 = blobs.iter().map(|(_, size)| size).sum();
    println!(
        "{reference} for {platform}: top {} manifest {} with {} layers; {} blobs, {bytes} bytes, all verified",
        pulled.top,
        pulled.manifest_digest,
        pulled.manifest.layers.len(),
        blobs.len()
    );
}
