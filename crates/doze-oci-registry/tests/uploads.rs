//! Upload sessions: chunks in and out of order, status, cancelling, refusals, limits, and carrying on after a restart.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::io::{self, Read};

use std::path::Path;

use doze_fs::sim::Op;
use doze_oci::Digest;
use doze_oci_registry::{Config, Method, Request};
use support::{HOUR, World, body};

/// The header fields of a request.
type Fields<'a> = &'a [(&'a str, &'a str)];

fn start(w: &World, repo: &str) -> String {
    let started = w.send("POST", &format!("/v2/{repo}/blobs/uploads/"), &[], b"");
    assert_eq!(started.status, 202, "{started:?}");
    started.header("Location").to_owned()
}

#[test]
fn chunks_must_arrive_in_order() {
    let w = World::new();
    let blob = body(30_000, 1);
    let location = start(&w, "r");
    let status = w.get(&location);
    assert_eq!((status.status, status.header("Range")), (204, "0-0"));
    let first = w.send(
        "PATCH",
        &location,
        &[("Content-Range", "0-9999")],
        &blob[..10_000],
    );
    assert_eq!((first.status, first.header("Range")), (202, "0-9999"));
    assert_eq!(
        first.header("Docker-Upload-UUID"),
        location.rsplit('/').next().unwrap()
    );

    for (range, piece) in [
        ("20000-29999", &blob[20_000..]),
        ("0-9999", &blob[..10_000]),
        ("9999-19998", &blob[..10_000]),
    ] {
        let refused = w.send("PATCH", &location, &[("Content-Range", range)], piece);
        assert_eq!(
            (refused.status, refused.code().as_str()),
            (416, "RANGE_INVALID"),
            "{range}"
        );
        assert_eq!(
            refused.header("Range"),
            "0-9999",
            "it says where the upload stands"
        );
        assert_eq!(refused.header("Location"), location);
    }
    let status = w.get(&location);
    assert_eq!((status.status, status.header("Range")), (204, "0-9999"));
    assert!(status.body.is_empty());

    let unranged = w.send("PATCH", &location, &[], &blob[10_000..20_000]);
    assert_eq!(
        (unranged.status, unranged.header("Range")),
        (202, "0-19999"),
        "a chunk with no Content-Range appends"
    );
    let digest = Digest::of(&blob);
    let done = w.send(
        "PUT",
        &format!("{location}?digest={digest}"),
        &[("Content-Range", "20000-29999")],
        &blob[20_000..],
    );
    assert_eq!(done.status, 201);
    assert_eq!(w.get(&format!("/v2/r/blobs/{digest}")).body, blob);
}

#[test]
fn a_chunk_that_is_not_what_it_says_changes_nothing() {
    let w = World::new();
    let location = start(&w, "r");
    let cases: [(Fields, u16, &str); 5] = [
        (&[("Content-Range", "0-99")], 400, "SIZE_INVALID"),
        (&[("Content-Length", "99")], 400, "SIZE_INVALID"),
        (
            &[("Content-Range", "0-49"), ("Content-Length", "51")],
            400,
            "SIZE_INVALID",
        ),
        (&[("Content-Range", "fifty")], 400, "BLOB_UPLOAD_INVALID"),
        (&[("Content-Range", "49-0")], 400, "BLOB_UPLOAD_INVALID"),
    ];
    for (headers, status, code) in cases {
        let refused = w.send("PATCH", &location, headers, &[7; 50]);
        assert_eq!(
            (refused.status, refused.code().as_str()),
            (status, code),
            "{headers:?}"
        );
        assert_eq!(w.get(&location).header("Range"), "0-0");
    }
    struct Broken(usize);
    impl Read for Broken {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0 == 0 {
                return Err(io::Error::other("connection reset"));
            }
            self.0 -= 1;
            buf.fill(9);
            Ok(buf.len())
        }
    }
    let reset = w
        .reg
        .handle(Request::new(Method::Patch, &location).body(Broken(3)));
    assert_eq!(reset.status, 400);
    assert_eq!(
        w.get(&location).header("Range"),
        "0-0",
        "a chunk that broke off is not kept"
    );
    let good = w.send(
        "PATCH",
        &location,
        &[("Content-Range", "0-49"), ("Content-Length", "50")],
        &[7; 50],
    );
    assert_eq!((good.status, good.header("Range")), (202, "0-49"));
}

#[test]
fn a_wrong_digest_keeps_nothing() {
    let w = World::new();
    let blob = body(10_000, 2);
    let location = start(&w, "r");
    w.send("PATCH", &location, &[], &blob);
    let claimed = Digest::of(b"something else");
    let refused = w.send("PUT", &format!("{location}?digest={claimed}"), &[], b"");
    assert_eq!(
        (refused.status, refused.code().as_str()),
        (400, "DIGEST_INVALID")
    );
    assert_eq!(w.get(&location).status, 404, "the session is gone");
    assert!(
        w.reg.blobs().list().unwrap().is_empty(),
        "nothing reached the store"
    );
    for digest in [claimed, Digest::of(&blob)] {
        assert_eq!(w.get(&format!("/v2/r/blobs/{digest}")).status, 404);
    }

    let location = start(&w, "r");
    for target in [
        location.clone(),
        format!("{location}?digest=sha256:nope"),
        format!("{location}?digest=md5:abc"),
    ] {
        let refused = w.send("PUT", &target, &[], &blob);
        assert_eq!(
            (refused.status, refused.code().as_str()),
            (400, "DIGEST_INVALID"),
            "{target}"
        );
    }
    assert_eq!(
        w.get(&location).status,
        204,
        "a malformed digest is a mistake to correct, not the end of the upload"
    );

    let whole = w.send(
        "POST",
        &format!("/v2/r/blobs/uploads/?digest={}", Digest::of(b"x")),
        &[],
        &blob,
    );
    assert_eq!(
        (whole.status, whole.code().as_str()),
        (400, "DIGEST_INVALID")
    );
    assert!(w.reg.blobs().list().unwrap().is_empty());
}

#[test]
fn a_session_belongs_to_its_repository_and_can_be_cancelled() {
    let w = World::new();
    let location = start(&w, "mine");
    let id = location.rsplit('/').next().unwrap();
    w.send("POST", "/v2/theirs/blobs/uploads/", &[], b"");
    for method in ["GET", "PATCH", "PUT", "DELETE"] {
        let other = w.send(
            method,
            &format!("/v2/theirs/blobs/uploads/{id}?digest={}", Digest::of(b"")),
            &[],
            b"",
        );
        assert_eq!(
            (other.status, other.code().as_str()),
            (404, "BLOB_UPLOAD_UNKNOWN"),
            "{method}"
        );
    }
    for unknown in [
        "00000000-0000-0000-0000-000000000000",
        "..",
        "x",
        "%2E%2E%2F%2E%2E%2Fblobs",
    ] {
        let reply = w.get(&format!("/v2/mine/blobs/uploads/{unknown}"));
        assert_eq!(reply.status, 404, "{unknown}");
    }
    assert_eq!(w.send("DELETE", &location, &[], b"").status, 204);
    assert_eq!(w.get(&location).code(), "BLOB_UPLOAD_UNKNOWN");
    assert_eq!(w.send("DELETE", &location, &[], b"").status, 404);
    assert!(
        w.fs.names(Path::new("/registry/uploads")).len() == 1,
        "only the other repository's session is left"
    );
}

fn bounded() -> World {
    World::with(Config {
        max_upload_bytes: 50_000,
        max_sessions: 3,
        session_max_age_ms: HOUR,
        ..Config::default()
    })
}

#[test]
fn an_upload_is_bounded_in_size() {
    let w = bounded();
    let location = start(&w, "r");
    assert_eq!(
        w.send("PATCH", &location, &[], &body(40_000, 1)).status,
        202
    );
    let range = [("Content-Range", "40000-59999")];
    let declared = w.send("PATCH", &location, &range, &body(20_000, 1));
    assert_eq!(
        (declared.status, declared.code().as_str()),
        (413, "SIZE_INVALID")
    );
    let writes = w.fs.count(Op::Write);
    let endless = io::repeat(1).take(1 << 30);
    let streamed = w
        .reg
        .handle(Request::new(Method::Patch, &location).body(endless));
    assert_eq!(streamed.status, 413);
    assert!(
        w.fs.count(Op::Write) - writes <= 1,
        "it stopped at the limit"
    );
    assert_eq!(
        w.get(&location).header("Range"),
        "0-39999",
        "the upload is as it was"
    );

    let big = body(60_000, 2);
    let target = format!("/v2/r/blobs/uploads/?digest={}", Digest::of(&big));
    for headers in [&[][..], &[("Content-Length", "60000")]] {
        let whole = w.send("POST", &target, headers, &big);
        assert_eq!((whole.status, whole.code().as_str()), (413, "SIZE_INVALID"));
    }
    assert!(w.reg.blobs().list().unwrap().is_empty());
}

#[test]
fn uploads_are_bounded_in_number_and_age() {
    let w = bounded();
    let sessions = |w: &World| w.fs.names(Path::new("/registry/uploads")).len();
    let location = start(&w, "r");
    start(&w, "r");
    start(&w, "r");
    let full = w.send("POST", "/v2/r/blobs/uploads/", &[], b"");
    assert_eq!(
        (full.status, full.code().as_str()),
        (429, "TOOMANYREQUESTS")
    );
    w.clock.advance(HOUR / 2);
    assert_eq!(w.send("PATCH", &location, &[], b"still here").status, 202);
    w.clock.advance(HOUR / 2);
    let fresh = start(&w, "r");
    assert_eq!(sessions(&w), 2, "the two idle sessions were cleaned");
    assert_eq!(
        w.get(&location).status,
        204,
        "the one that was written to lives on"
    );
    w.clock.advance(HOUR);
    let late = w.get(&fresh);
    assert_eq!(
        late.code(),
        "BLOB_UPLOAD_UNKNOWN",
        "expired, even before it is cleaned"
    );
    assert_eq!(sessions(&w.restarted()), 0, "opening cleans stale sessions");
}
