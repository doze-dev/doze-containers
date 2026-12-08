//! `PUT /containers/{id}/archive` with a compressed archive: Docker takes a tar plain or compressed, and
//! Testcontainers' `CopyToContainer` sends gzip. The agent is given the plain tar.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use doze_fs::sim::SimFs;

use crate::engine::Engine;
use crate::testkit::{IMAGE, World, config, engine};

/// A tar of one small file, as Go's `archive/tar` writes it (header, data padded to 512, two zero blocks).
fn tar() -> Vec<u8> {
    let mut header = [0u8; 512];
    header[..5].copy_from_slice(b"t.txt");
    header[100..107].copy_from_slice(b"0000644");
    header[124..135].copy_from_slice(b"00000000003");
    header[156] = b'0';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    header[148..156].copy_from_slice(b"        ");
    let sum: u32 = header.iter().map(|b| u32::from(*b)).sum();
    header[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
    let mut out = header.to_vec();
    let mut data = [0u8; 512];
    data[..3].copy_from_slice(b"hi\n");
    out.extend_from_slice(&data);
    out.extend_from_slice(&[0u8; 1024]);
    out
}

fn running() -> (Arc<World>, Arc<Engine<SimFs>>) {
    let (fs, world) = (SimFs::new(), Arc::new(World::default()));
    let engine = engine(&fs, &world, config());
    engine.pull(IMAGE, None, &mut |_| {}).unwrap();
    let spec = crate::engine::CreateSpec {
        name: Some("box".to_owned()),
        image: IMAGE.to_owned(),
        ..crate::engine::CreateSpec::default()
    };
    engine.create(spec).unwrap();
    engine.start("box").unwrap();
    (world, engine)
}

/// Puts `body` and gives the answer's head line.
fn put(engine: &Arc<Engine<SimFs>>, body: &[u8]) -> String {
    let (ours, theirs) = UnixStream::pair().unwrap();
    // Before the request goes: macOS refuses socket options (EINVAL) once the server has closed its end, which it
    // may do as soon as it has read the request (macos-check, 2026-12-08).
    ours.set_read_timeout(Some(crate::testkit::PATIENCE))
        .unwrap();
    let serving = Arc::clone(engine);
    let server = std::thread::spawn(move || crate::docker::serve(&serving, theirs, Vec::new()));
    let head = format!(
        "PUT /v1.54/containers/box/archive?path=%2F HTTP/1.1\r\nHost: docker\r\nContent-Type: application/x-tar\r\n\
         Content-Length: {}\r\n\r\n",
        body.len()
    );
    (&ours).write_all(head.as_bytes()).unwrap();
    (&ours).write_all(body).unwrap();
    ours.shutdown(std::net::Shutdown::Write).unwrap();
    let mut got = Vec::new();
    let _ = (&ours).read_to_end(&mut got);
    server.join().unwrap();
    String::from_utf8_lossy(&got)
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn a_gzip_or_zstd_archive_reaches_the_agent_as_its_tar() {
    let (world, engine) = running();
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gzip.write_all(&tar()).unwrap();
    let gzip = gzip.finish().unwrap();
    let zstd =
        ruzstd::encoding::compress_to_vec(&tar()[..], ruzstd::encoding::CompressionLevel::Fastest);
    for (what, body) in [("plain", tar()), ("gzip", gzip), ("zstd", zstd)] {
        assert_eq!(put(&engine, &body), "HTTP/1.1 200 OK", "{what}");
        let unpacked = world.state.lock().unwrap().unpacked.last().cloned();
        assert_eq!(unpacked.as_deref(), Some(&tar()[..]), "{what}");
    }
}

#[test]
fn bzip2_and_xz_are_refused_in_words() {
    let (_world, engine) = running();
    for body in [
        &b"BZh91AY&SY"[..],
        &[0xfd, b'7', b'z', b'X', b'Z', 0, 0, 4][..],
    ] {
        assert!(put(&engine, body).starts_with("HTTP/1.1 400 "));
    }
}
