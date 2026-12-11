//! The engine's registry as the builder reaches it (`build/kit/registry.rs`): a blob of the engine's is "there" to
//! the builder without an upload, and a write outside a build's own repository is refused.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use doze_fs::sim::SimFs;

use crate::testkit::{IMAGE, World, config, engine};

/// A connection whose requests are all there at once, and whose answers are kept.
struct Scripted {
    input: std::io::Cursor<Vec<u8>>,
    written: Arc<Mutex<Vec<u8>>>,
}

impl crate::docker::http::Stream for Scripted {}

impl Read for Scripted {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.input.read(buf)
    }
}

impl Write for Scripted {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.written.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The status of each answer, in order.
fn statuses(written: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(written)
        .split("HTTP/1.1 ")
        .skip(1)
        .map(|answer| answer.chars().take(3).collect())
        .collect()
}

#[test]
fn the_builder_finds_the_engines_blobs_and_writes_only_to_its_builds() {
    let fs = SimFs::new();
    let world = Arc::new(World::default());
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let layer = engine.image(IMAGE).unwrap().layers[0].blob.to_string();
    let requests = format!(
        "HEAD /v2/doze-build/abc/blobs/{layer} HTTP/1.1\r\nHost: 127.0.0.1:15000\r\n\r\n\
         PUT /v2/app/manifests/1 HTTP/1.1\r\nHost: 127.0.0.1:15000\r\nContent-Length: 2\r\n\r\n{{}}\
         HEAD /v2/doze-build/abc/blobs/sha256:{} HTTP/1.1\r\nHost: 127.0.0.1:15000\r\nConnection: close\r\n\r\n",
        "0".repeat(64)
    );
    let written = Arc::new(Mutex::new(Vec::new()));
    let stream = Scripted {
        input: std::io::Cursor::new(requests.into_bytes()),
        written: Arc::clone(&written),
    };
    crate::build::kit::registry::connection(&engine, stream).unwrap();
    assert_eq!(
        statuses(&written.lock().unwrap()),
        ["200", "403", "404"],
        "a layer the engine has is there in a build's repository (no upload); a write elsewhere is refused; a blob \
         the engine lacks is not there"
    );
}
