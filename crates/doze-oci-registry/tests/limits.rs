//! Limits and refusals: what is too long, too large or not allowed is refused with an error document, and requests
//! from many threads at once, a collection among them, leave the registry whole.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::io::{self, Read};

use doze_oci::{Digest, MAX_MANIFEST_BYTES};
use doze_oci_registry::{Config, Method, Request};
use support::{OCI_MANIFEST, World, body};

#[test]
fn long_targets_and_headers_are_refused() {
    let w = World::new();
    let long = "a/".repeat(600);
    let reply = w.get(&format!("/v2/{long}tags/list"));
    assert_eq!((reply.status, reply.code().as_str()), (414, "UNSUPPORTED"));
    let reply = w.get(&format!("/v2/_catalog?last={}", "x".repeat(2000)));
    assert_eq!(reply.status, 414);
    let big = "v".repeat(20_000);
    let reply = w.send("GET", "/v2/", &[("X-Padding", &big)], b"");
    assert_eq!((reply.status, reply.code().as_str()), (431, "UNSUPPORTED"));
    let name = format!("{}/x", "a".repeat(254));
    let reply = w.get(&format!("/v2/{name}/tags/list"));
    assert_eq!(
        (reply.status, reply.code().as_str()),
        (400, "NAME_INVALID"),
        "a name is at most 255 bytes"
    );
}

#[test]
fn bad_names_methods_and_paths_are_refused() {
    let w = World::new();
    for target in [
        "/v2/UPPER/tags/list",
        "/v2/a..b/manifests/x",
        "/v2/-a/blobs/uploads/",
        "/v2/a%20b/tags/list",
    ] {
        let reply = w.get(target);
        assert_eq!(
            (reply.status, reply.code().as_str()),
            (400, "NAME_INVALID"),
            "{target}"
        );
    }
    for (method, target) in [
        ("PUT", "/v2/_catalog"),
        ("POST", "/v2/r/tags/list"),
        ("PATCH", "/v2/r/manifests/v1"),
        ("TRACE", "/v2/"),
        ("get", "/v2/"),
        ("POST", "/v2/r/blobs/sha256:x"),
        ("DELETE", "/v2/r/blobs/uploads/"),
    ] {
        let reply = w.send(method, target, &[], b"");
        assert_eq!(
            (reply.status, reply.code().as_str()),
            (405, "UNSUPPORTED"),
            "{method} {target}"
        );
    }
    for target in [
        "/",
        "/v3/",
        "/v2/r",
        "/v2/r/tags/all",
        "/v2/r/blobs/a/b",
        "/v2/%zz/tags/list",
        "/v2/%ff/tags/list",
    ] {
        assert_eq!(w.get(target).status, 404, "{target}");
    }
    let reply = w.get("/v2/r/blobs/sha256:abc");
    assert_eq!(
        (reply.status, reply.code().as_str()),
        (400, "DIGEST_INVALID")
    );
    let reply = w.get(&format!("/v2/r/blobs/{}", Digest::of(b"x")));
    assert_eq!((reply.status, reply.code().as_str()), (404, "BLOB_UNKNOWN"));
    assert!(
        w.fs.names(std::path::Path::new("/registry/repos"))
            .is_empty(),
        "reading makes no repository"
    );
}

#[test]
fn an_oversized_manifest_is_refused_without_being_read_to_its_end() {
    let w = World::new();
    struct Counting<R>(R, std::rc::Rc<std::cell::Cell<u64>>);
    impl<R: Read> Read for Counting<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.0.read(buf)?;
            self.1.set(self.1.get() + n as u64);
            Ok(n)
        }
    }
    let read = std::rc::Rc::new(std::cell::Cell::new(0));
    let endless = Counting(io::repeat(b' ').take(1 << 40), read.clone());
    let request = Request::new(Method::Put, "/v2/r/manifests/v1")
        .header("Content-Type", OCI_MANIFEST)
        .body(endless);
    let response = w.reg.handle(request);
    assert_eq!(response.status, 413);
    assert!(
        read.get() <= MAX_MANIFEST_BYTES + 1,
        "read {} bytes",
        read.get()
    );
    assert!(w.reg.blobs().list().unwrap().is_empty());
}

#[test]
fn a_registry_that_does_not_create_on_push_refuses_unknown_repositories() {
    let w = World::with(Config {
        create_on_push: false,
        ..Config::default()
    });
    let blob = body(100, 1);
    let digest = Digest::of(&blob);
    for (method, target) in [
        ("POST", "/v2/r/blobs/uploads/".to_owned()),
        ("POST", format!("/v2/r/blobs/uploads/?digest={digest}")),
        ("PUT", "/v2/r/manifests/v1".to_owned()),
    ] {
        let reply = w.send(method, &target, &[], &blob);
        assert_eq!(
            (reply.status, reply.code().as_str()),
            (404, "NAME_UNKNOWN"),
            "{target}"
        );
    }
    assert!(w.reg.blobs().list().unwrap().is_empty());
    w.reg.create_repository("r").unwrap();
    w.push_image("r", "v1", 1);
    assert_eq!(w.tags("r"), ["v1"]);
}

#[test]
fn sha512_digests_work_for_blobs_and_manifests() {
    let w = World::new();
    let blob = body(5_000, 1);
    let mut verifier = doze_oci::Verifier::new(doze_oci::Algorithm::Sha512);
    verifier.update(&blob);
    let digest = verifier.finish();
    let posted = w.send(
        "POST",
        &format!("/v2/r/blobs/uploads/?digest={digest}"),
        &[],
        &blob,
    );
    assert_eq!(posted.status, 201);
    let got = w.get(&format!("/v2/r/blobs/{digest}"));
    assert_eq!(got.header("Docker-Content-Digest"), digest.to_string());
    assert_eq!(got.body, blob);

    let (manifest, _) = w.push_image("r", "v1", 2);
    let mut verifier = doze_oci::Verifier::new(doze_oci::Algorithm::Sha512);
    verifier.update(&manifest);
    let by512 = verifier.finish();
    let put = w.send(
        "PUT",
        &format!("/v2/r/manifests/{by512}"),
        &[("Content-Type", OCI_MANIFEST)],
        &manifest,
    );
    assert_eq!(
        (put.status, put.header("Docker-Content-Digest")),
        (201, by512.to_string().as_str())
    );
    assert_eq!(w.get(&format!("/v2/r/manifests/{by512}")).body, manifest);
}

/// Four clients push images while a fifth thread collects garbage over and over, and the garbage is the very blobs
/// the clients are pushing: the same images were pushed before, untagged, and have aged past the grace. So a client's
/// upload can find its blob in the store at the moment the collector removes it. Every push must still come out whole.
#[test]
fn pushes_from_many_threads_and_a_collector_leave_the_registry_whole() {
    let w = World::with(Config {
        gc_grace_ms: 60_000,
        ..Config::default()
    });
    for salt in 0..24u8 {
        w.push_image("old", "tmp", salt);
        assert_eq!(
            w.send("DELETE", "/v2/old/manifests/tmp", &[], b"").status,
            202
        );
    }
    w.clock.advance(120_000);
    let garbage = w.reg.blobs().list().unwrap().len();
    std::thread::scope(|scope| {
        for client in 0..4u8 {
            let w = &w;
            scope.spawn(move || {
                for round in 0..6u8 {
                    let salt = client * 6 + round;
                    w.push_image(&format!("client/{client}"), &format!("v{round}"), salt);
                    w.push_image("shared", &format!("c{client}-v{round}"), salt);
                    if round > 0 {
                        let old = format!("/v2/client/{client}/manifests/v{}", round - 1);
                        assert_eq!(w.send("DELETE", &old, &[], b"").status, 202);
                    }
                }
            });
        }
        let w = &w;
        scope.spawn(move || {
            for _ in 0..40 {
                w.reg.collect_garbage().unwrap();
                std::thread::yield_now();
            }
        });
    });
    assert!(garbage >= 72, "{garbage}");
    assert_eq!(w.tags("shared").len(), 24);
    for client in 0..4u8 {
        assert_eq!(w.tags(&format!("client/{client}")), ["v5"]);
    }
    for (digest, _) in w.reg.blobs().list().unwrap() {
        assert!(w.reg.blobs().verify(&digest).unwrap());
    }
    for tag in w.tags("shared") {
        let manifest = w.get(&format!("/v2/shared/manifests/{tag}")).json();
        let mut blobs = vec![manifest["config"].clone()];
        blobs.extend(manifest["layers"].as_array().unwrap().iter().cloned());
        for blob in blobs {
            let digest = blob["digest"].as_str().unwrap();
            let got = w.get(&format!("/v2/shared/blobs/{digest}"));
            assert_eq!(
                (got.status, Digest::of(&got.body).to_string().as_str()),
                (200, digest),
                "{tag}"
            );
        }
    }
}
