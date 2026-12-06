//! Finishing an upload without writing it twice: the session's file is renamed into the blob store, and a finish that
//! is cut short between the rename and the link is completed by the next `PUT`, by reopening, and is safe from
//! garbage collection in between.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::path::{Path, PathBuf};

use doze_fs::fs::Fs;
use doze_fs::sim::{Failure, Op};
use doze_oci::Digest;
use doze_oci_registry::{Config, GcReport};
use serde_json::Value;
use support::{HOUR, Reply, World, body};

const BLOB: usize = 640 * 1024;

/// A registry with one upload of `blob` that has every byte acknowledged and wants only its `PUT`.
fn uploaded(config: Config, blob: &[u8]) -> (World, String) {
    let w = World::with(config);
    let started = w.send("POST", "/v2/r/blobs/uploads/", &[], b"");
    let location = started.header("Location").to_owned();
    for half in blob.chunks(blob.len() / 2) {
        assert_eq!(w.send("PATCH", &location, &[], half).status, 202);
    }
    (w, location)
}

fn finish(w: &World, location: &str, digest: &Digest) -> Reply {
    w.send("PUT", &format!("{location}?digest={digest}"), &[], b"")
}

/// What the session's `meta` on disk says, if the session is there.
fn meta(w: &World, location: &str) -> Option<Value> {
    let id = location.rsplit('/').next().unwrap();
    let path = PathBuf::from(format!("/registry/uploads/{id}/meta"));
    w.fs.contents(&path)
        .map(|bytes| serde_json::from_slice(&bytes).unwrap())
}

fn has_data(w: &World, location: &str) -> bool {
    let id = location.rsplit('/').next().unwrap();
    w.fs.stat(Path::new(&format!("/registry/uploads/{id}/data")))
        .is_ok()
}

fn in_store(w: &World, digest: &Digest) -> bool {
    // Looked at past the file seam, so that it also works on a disk whose process has been stopped.
    w.fs.contents(&w.reg.blobs().path(digest)).is_some()
}

fn served(w: &World, digest: &Digest) -> bool {
    w.get(&format!("/v2/r/blobs/{digest}")).status == 200
}

/// A finish that failed after the file moved into the store and before the repository linked it: the session has no
/// data, the store has the blob, and nothing serves it. Found by failing each disk operation of the finish in turn.
fn stranded(config: &Config, blob: &[u8]) -> (World, String) {
    let digest = Digest::of(blob);
    for nth in 1..40 {
        let (w, location) = uploaded(config.clone(), blob);
        w.fs.fail_any(nth, Failure::Io);
        let reply = finish(&w, &location, &digest);
        w.fs.clear_faults();
        if reply.status == 500 && in_store(&w, &digest) && !served(&w, &digest) {
            assert!(!has_data(&w, &location));
            assert_eq!(
                meta(&w, &location).unwrap()["finishing"],
                digest.to_string()
            );
            return (w, location);
        }
    }
    panic!("no disk failure left the blob in the store without a link");
}

#[test]
fn the_bytes_of_a_chunked_upload_are_written_once() {
    let blob = body(BLOB, 1);
    let digest = Digest::of(&blob);
    let w = World::new();
    let before = w.fs.count(Op::Write);
    let (w2, location) = (
        &w,
        w.send("POST", "/v2/r/blobs/uploads/", &[], b"")
            .header("Location")
            .to_owned(),
    );
    for half in blob.chunks(BLOB / 2) {
        assert_eq!(w2.send("PATCH", &location, &[], half).status, 202);
    }
    let uploading = w.fs.count(Op::Write) - before;
    assert!(
        uploading >= 10,
        "640 KiB arrives in 64 KiB writes: {uploading}"
    );
    let (writes, renames) = (w.fs.count(Op::Write), w.fs.count(Op::Rename));
    assert_eq!(finish(&w, &location, &digest).status, 201);
    let finishing = w.fs.count(Op::Write) - writes;
    assert!(
        finishing <= 2,
        "the finish wrote {finishing} times: its intent and the link, not the blob"
    );
    assert_eq!(
        w.fs.count(Op::Rename) - renames,
        3,
        "the intent, the blob itself, and the link"
    );
    let into_store =
        |(op, path): &(Op, PathBuf)| *op == Op::Write && path.starts_with("/registry/blobs");
    assert!(
        !w.fs.trace().iter().any(into_store),
        "no byte was written under blobs/"
    );
    assert_eq!(w.get(&format!("/v2/r/blobs/{digest}")).body, blob);
    assert!(w.reg.blobs().verify(&digest).unwrap());
    assert!(w.fs.names(Path::new("/registry/uploads")).is_empty());
}

#[test]
fn bytes_left_past_the_offset_by_a_failed_chunk_are_not_part_of_the_blob() {
    let blob = body(BLOB, 2);
    let (w, location) = uploaded(Config::default(), &blob[..BLOB / 2]);
    // The chunk's bytes reach the disk and its acknowledgement does not: the file is longer than the upload.
    w.fs.fail(Op::Rename, 1, Failure::Io);
    assert_eq!(
        w.send("PATCH", &location, &[], b"never acknowledged")
            .status,
        500
    );
    w.fs.clear_faults();
    let digest = Digest::of(&blob[..BLOB / 2]);
    assert_eq!(finish(&w, &location, &digest).status, 201);
    assert!(w.reg.blobs().verify(&digest).unwrap());
    assert_eq!(w.get(&format!("/v2/r/blobs/{digest}")).body.len(), BLOB / 2);
}

#[test]
fn a_finish_that_failed_after_the_move_is_completed_by_the_next_put() {
    let blob = body(BLOB, 3);
    let digest = Digest::of(&blob);
    let (w, location) = stranded(&Config::default(), &blob);
    let status = w.get(&location);
    assert_eq!(
        (status.status, status.header("Range")),
        (204, format!("0-{}", BLOB - 1).as_str())
    );
    let chunk = w.send("PATCH", &location, &[], b"more");
    assert_eq!(
        (chunk.status, chunk.code().as_str()),
        (400, "BLOB_UPLOAD_INVALID")
    );
    let writes = w.fs.count(Op::Write);
    let again = finish(&w, &location, &digest);
    assert_eq!(again.status, 201, "{again:?}");
    assert_eq!(again.header("Docker-Content-Digest"), digest.to_string());
    assert!(
        w.fs.count(Op::Write) - writes <= 1,
        "only the link is written"
    );
    assert_eq!(w.get(&format!("/v2/r/blobs/{digest}")).body, blob);
    assert_eq!(w.get(&location).status, 404, "the session is gone");
}

#[test]
fn a_repeated_finish_with_another_digest_is_refused_and_ends_the_upload() {
    let blob = body(BLOB, 4);
    let (w, location) = stranded(&Config::default(), &blob);
    let other = Digest::of(b"not what was uploaded");
    let refused = finish(&w, &location, &other);
    assert_eq!(
        (refused.status, refused.code().as_str()),
        (400, "DIGEST_INVALID")
    );
    assert_eq!(w.get(&location).status, 404);
    assert!(!served(&w, &Digest::of(&blob)) && !served(&w, &other));
}

/// The process dies after each disk operation of a finish in turn and the registry is opened again. Whatever the
/// disk then holds is one of three cases, and each is settled as it should be.
#[test]
fn reopening_settles_a_finish_that_a_crash_cut_short() {
    let blob = body(BLOB, 5);
    let digest = Digest::of(&blob);
    let total = {
        let (w, location) = uploaded(Config::default(), &blob);
        let before = w.fs.ops();
        assert_eq!(finish(&w, &location, &digest).status, 201);
        w.fs.ops() - before
    };
    let (mut linked_on_open, mut made_resumable) = (0, 0);
    for stop in 0..=total {
        let (w, location) = uploaded(Config::default(), &blob);
        w.fs.halt_after(stop);
        let acked = finish(&w, &location, &digest).status == 201;
        let marked = meta(&w, &location).is_some_and(|m| m.get("finishing").is_some());
        let (moved, was_served) = (in_store(&w, &digest), acked);
        let after = w.restarted();
        assert!(
            !acked || served(&after, &digest),
            "stop {stop}: acknowledged, then lost"
        );
        if marked && moved {
            assert!(
                served(&after, &digest),
                "stop {stop}: in the store, so linked on open"
            );
            assert_eq!(
                after.get(&location).status,
                404,
                "stop {stop}: and the session removed"
            );
            linked_on_open += usize::from(!was_served);
        } else if !served(&after, &digest) {
            let status = after.get(&location);
            assert_eq!(
                status.status, 204,
                "stop {stop}: the file never moved, so the upload goes on"
            );
            assert!(
                meta(&after, &location).unwrap().get("finishing").is_none(),
                "stop {stop}"
            );
            assert_eq!(
                finish(&after, &location, &digest).status,
                201,
                "stop {stop}"
            );
            made_resumable += usize::from(marked);
        }
        assert_eq!(
            after.get(&format!("/v2/r/blobs/{digest}")).body,
            blob,
            "stop {stop}"
        );
    }
    assert!(
        linked_on_open >= 1,
        "the scan met a blob in the store with no link"
    );
    assert!(
        made_resumable >= 1,
        "the scan met an intent written and a file not yet moved"
    );
}

#[test]
fn reopening_drops_a_finishing_session_whose_blob_and_data_are_both_gone() {
    let blob = body(BLOB, 6);
    let digest = Digest::of(&blob);
    let (w, location) = stranded(&Config::default(), &blob);
    assert!(w.reg.blobs().remove(&digest).unwrap());
    let after = w.restarted();
    assert_eq!(after.get(&location).code(), "BLOB_UPLOAD_UNKNOWN");
    assert!(after.fs.names(Path::new("/registry/uploads")).is_empty());
    assert!(!served(&after, &digest));
}

#[test]
fn a_collection_between_the_move_and_the_link_keeps_the_blob() {
    let config = Config {
        gc_grace_ms: HOUR,
        session_max_age_ms: 10 * HOUR,
        ..Config::default()
    };
    let blob = body(BLOB, 7);
    let digest = Digest::of(&blob);
    let (w, location) = stranded(&config, &blob);
    w.clock.advance(5 * HOUR);
    assert_eq!(
        w.reg.collect_garbage().unwrap(),
        GcReport::default(),
        "past every grace, and still kept"
    );
    assert!(in_store(&w, &digest));
    assert_eq!(finish(&w, &location, &digest).status, 201);
    assert_eq!(w.get(&format!("/v2/r/blobs/{digest}")).body, blob);

    // If nobody ever comes back for it, the session ages out, and then the blob is garbage like any other.
    let (w, _) = stranded(&config, &blob);
    w.clock.advance(11 * HOUR);
    let first = w.reg.collect_garbage().unwrap();
    assert_eq!(
        (first.sessions, first.blobs.len()),
        (1, 0),
        "the session goes first"
    );
    let second = w.reg.collect_garbage().unwrap();
    assert_eq!(second.blobs, [(digest.clone(), BLOB as u64)]);
    assert!(!in_store(&w, &digest));
}
