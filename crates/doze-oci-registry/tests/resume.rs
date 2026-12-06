//! Carrying an upload on: after the registry restarts, and after the power goes in the middle of a chunk.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::path::Path;

use doze_fs::sim::{Cut, DataCut, NameCut};
use doze_oci::Digest;
use support::{World, body};

fn start(w: &World, repo: &str) -> String {
    let started = w.send("POST", &format!("/v2/{repo}/blobs/uploads/"), &[], b"");
    assert_eq!(started.status, 202, "{started:?}");
    started.header("Location").to_owned()
}

/// A registry with one upload that has had its first 50,000 bytes acknowledged.
fn half_sent(blob: &[u8]) -> (World, String) {
    let w = World::new();
    let location = start(&w, "r");
    assert_eq!(w.send("PATCH", &location, &[], &blob[..50_000]).status, 202);
    (w, location)
}

#[test]
fn an_upload_carries_on_after_a_restart() {
    let w = World::new();
    let blob = body(200_000, 8);
    let location = start(&w, "r");
    assert_eq!(
        w.send(
            "PATCH",
            &location,
            &[("Content-Range", "0-79999")],
            &blob[..80_000]
        )
        .status,
        202
    );

    let w = w.restarted();
    let status = w.get(&location);
    assert_eq!((status.status, status.header("Range")), (204, "0-79999"));
    assert_eq!(
        w.send(
            "PATCH",
            &location,
            &[("Content-Range", "80000-159999")],
            &blob[80_000..160_000]
        )
        .status,
        202
    );

    let w = w.restarted();
    let digest = Digest::of(&blob);
    let done = w.send(
        "PUT",
        &format!("{location}?digest={digest}"),
        &[("Content-Range", "160000-199999")],
        &blob[160_000..],
    );
    assert_eq!(done.status, 201);
    assert_eq!(w.get(&format!("/v2/r/blobs/{digest}")).body, blob);
    assert!(
        w.restarted()
            .fs
            .names(Path::new("/registry/uploads"))
            .is_empty()
    );
}

/// The power goes while a chunk is arriving, every way it can. After it, the upload either is gone or stands at an
/// offset whose bytes are all on disk, so the client can finish it and the blob verifies.
#[test]
fn an_upload_survives_a_power_cut_at_any_point_of_a_chunk() {
    let blob = body(120_000, 6);
    let digest = Digest::of(&blob);
    let prepare = || half_sent(&blob);
    let total = {
        let (w, location) = prepare();
        let before = w.fs.ops();
        w.send("PATCH", &location, &[], &blob[50_000..90_000]);
        w.fs.ops() - before
    };
    assert!(total >= 5, "{total}");
    let mut cuts = 0;
    for stop in 0..=total {
        for data in [
            DataCut::Drop,
            DataCut::Keep,
            DataCut::Zero,
            DataCut::Prefix,
            DataCut::Pages,
        ] {
            for names in [NameCut::Durable, NameCut::Volatile, NameCut::Random] {
                let (w, location) = prepare();
                w.fs.halt_after(stop);
                let acked = w
                    .send("PATCH", &location, &[], &blob[50_000..90_000])
                    .status
                    == 202;
                let after = World::on(
                    w.fs.power_cut(Cut {
                        data,
                        names,
                        seed: stop * 17 + cuts,
                    }),
                    w.clock.clone(),
                    w.config.clone(),
                );
                let status = after.get(&location);
                assert_eq!(
                    status.status, 204,
                    "stop {stop} {data:?} {names:?}: the acknowledged first chunk was lost"
                );
                let offset: usize = status
                    .header("Range")
                    .trim_start_matches("0-")
                    .parse::<usize>()
                    .unwrap()
                    + 1;
                assert!(
                    offset == 50_000 || offset == 90_000,
                    "stop {stop}: {offset}"
                );
                assert!(
                    !acked || offset == 90_000,
                    "stop {stop} {data:?} {names:?}: acknowledged, then lost"
                );
                let done = after.send(
                    "PUT",
                    &format!("{location}?digest={digest}"),
                    &[],
                    &blob[offset..],
                );
                assert_eq!(done.status, 201, "stop {stop} {data:?} {names:?}: {done:?}");
                assert!(after.reg.blobs().verify(&digest).unwrap());
                cuts += 1;
            }
        }
    }
    assert!(cuts >= 75);
}
