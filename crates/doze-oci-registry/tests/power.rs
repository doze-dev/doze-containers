//! Power cuts and disk failures: stop after every operation of a manifest push, of an upload's finish and of a
//! collection, lose power every way the disk can, open the registry again, and look at what it serves.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use doze_fs::sim::{Cut, DataCut, Failure, NameCut, Op, SimFs};
use doze_oci::Digest;
use serde_json::json;
use support::{HOUR, OCI_MANIFEST, World, body, image_manifest, strings};

const DATA: [DataCut; 5] = [
    DataCut::Drop,
    DataCut::Keep,
    DataCut::Zero,
    DataCut::Prefix,
    DataCut::Pages,
];
const NAMES: [NameCut; 3] = [NameCut::Durable, NameCut::Volatile, NameCut::Random];

/// Everything the registry lists is whole: each tag of each repository serves a manifest that hashes to its digest,
/// each blob that manifest names is served and is the bytes of its digest, and every blob in the store verifies.
fn sound(w: &World, context: &str) {
    for (digest, _) in w.reg.blobs().list().unwrap() {
        assert!(
            w.reg.blobs().verify(&digest).unwrap(),
            "{context}: {digest} is torn"
        );
    }
    for repo in strings(&w.get("/v2/_catalog").json()["repositories"]) {
        for tag in w.tags(&repo) {
            let manifest = w.get(&format!("/v2/{repo}/manifests/{tag}"));
            assert_eq!(
                manifest.status, 200,
                "{context}: {repo}:{tag} points at nothing"
            );
            assert_eq!(
                manifest.header("Docker-Content-Digest"),
                Digest::of(&manifest.body).to_string(),
                "{context}"
            );
            let doc = manifest.json();
            let mut blobs = vec![doc["config"]["digest"].clone()];
            blobs.extend(
                doc["layers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|l| l["digest"].clone()),
            );
            for digest in blobs {
                let digest = digest.as_str().unwrap();
                let blob = w.get(&format!("/v2/{repo}/blobs/{digest}"));
                assert_eq!(blob.status, 200, "{context}: {repo}:{tag} lost {digest}");
                assert_eq!(Digest::of(&blob.body).to_string(), digest, "{context}");
            }
        }
    }
}

/// Runs `step` on a fresh copy of `prepare`'s world once to count its disk operations, then once for every point it
/// can be stopped at and every way the power can go, handing `check` the reopened registry and whether the step was
/// acknowledged. Returns how many cuts it made.
fn every_cut<S>(
    prepare: impl Fn() -> (World, S),
    step: impl Fn(&World, &S) -> bool,
    check: impl Fn(&World, &S, bool, &str),
) -> u64 {
    let total = {
        let (w, state) = prepare();
        let before = w.fs.ops();
        assert!(step(&w, &state), "the step works when nothing goes wrong");
        w.fs.ops() - before
    };
    let mut cuts = 0;
    for stop in 0..=total {
        for data in DATA {
            for names in NAMES {
                let (w, state) = prepare();
                w.fs.halt_after(stop);
                let acked = step(&w, &state);
                let cut: SimFs = w.fs.power_cut(Cut {
                    data,
                    names,
                    seed: stop * 31 + cuts,
                });
                let after = World::on(cut, w.clock.clone(), w.config.clone());
                let context = format!("stop {stop}/{total} {data:?} {names:?}");
                sound(&after, &context);
                check(&after, &state, acked, &context);
                cuts += 1;
            }
        }
    }
    cuts
}

/// An image under `v1`, and a second image's blobs pushed but its manifest not yet.
fn two_images() -> (World, (Vec<u8>, Vec<u8>)) {
    let w = World::new();
    let (old, _) = w.push_image("org/app", "v1", 1);
    let config = b"{\"new\":true}".to_vec();
    let layer = body(50_000, 7);
    w.push_blob("org/app", &config, usize::MAX);
    w.push_blob("org/app", &layer, usize::MAX);
    let new = image_manifest(&config, &[layer.as_slice()], &json!({}));
    (w, (old, new))
}

#[test]
fn a_power_cut_during_a_manifest_push_leaves_the_tag_on_a_whole_manifest() {
    let put = |w: &World, (_, new): &(Vec<u8>, Vec<u8>)| {
        w.send(
            "PUT",
            "/v2/org/app/manifests/v1",
            &[("Content-Type", OCI_MANIFEST)],
            new,
        )
        .status
            == 201
    };
    let cuts = every_cut(two_images, put, |after, (old, new), acked, context| {
        let served = after.get("/v2/org/app/manifests/v1").body;
        assert!(
            served == *old || served == *new,
            "{context}: the tag is on neither manifest"
        );
        assert!(
            !acked || served == *new,
            "{context}: acknowledged, then lost"
        );
        assert_eq!(
            after
                .get(&format!("/v2/org/app/manifests/{}", Digest::of(old)))
                .body,
            *old,
            "{context}"
        );
        after.push_manifest("org/app", "v1", OCI_MANIFEST, new);
        assert_eq!(
            after.get("/v2/org/app/manifests/v1").body,
            *new,
            "{context}: a retry works"
        );
    });
    assert!(cuts >= 150, "{cuts}");
}

#[test]
fn a_power_cut_during_the_first_push_to_a_repository_never_leaves_half_a_repository() {
    let prepare = || (World::new(), body(20_000, 3));
    let push = |w: &World, blob: &Vec<u8>| {
        let target = format!("/v2/brand/new/blobs/uploads/?digest={}", Digest::of(blob));
        w.send("POST", &target, &[], blob).status == 201
    };
    let cuts = every_cut(prepare, push, |after, blob, acked, context| {
        let digest = Digest::of(blob);
        let served = after.get(&format!("/v2/brand/new/blobs/{digest}"));
        assert!(served.status == 404 || served.body == *blob, "{context}");
        assert!(
            !acked || served.status == 200,
            "{context}: acknowledged, then lost"
        );
        assert_eq!(
            after.push_blob("brand/new", blob, 8_000),
            digest,
            "{context}: a retry works"
        );
        assert_eq!(
            strings(&after.get("/v2/_catalog").json()["repositories"]),
            ["brand/new"],
            "{context}"
        );
    });
    assert!(cuts >= 150, "{cuts}");
}

#[test]
fn a_power_cut_during_an_upload_finish_keeps_the_blob_or_the_session() {
    let blob = body(90_000, 5);
    let digest = Digest::of(&blob);
    let prepare = || {
        let (w, _) = two_images();
        let location = w
            .send("POST", "/v2/org/app/blobs/uploads/", &[], b"")
            .header("Location")
            .to_owned();
        assert_eq!(w.send("PATCH", &location, &[], &blob[..60_000]).status, 202);
        (w, location)
    };
    let finish = |w: &World, location: &String| {
        w.send(
            "PUT",
            &format!("{location}?digest={digest}"),
            &[],
            &blob[60_000..],
        )
        .status
            == 201
    };
    let cuts = every_cut(prepare, finish, |after, location, acked, context| {
        let served = after.get(&format!("/v2/org/app/blobs/{digest}"));
        assert!(
            !acked || served.status == 200,
            "{context}: acknowledged, then lost"
        );
        if served.status == 200 {
            assert_eq!(served.body, blob, "{context}");
            return;
        }
        let status = after.get(location);
        assert_eq!(
            status.status, 204,
            "{context}: neither the blob nor the session it was in"
        );
        let offset = status
            .header("Range")
            .trim_start_matches("0-")
            .parse::<usize>()
            .unwrap()
            + 1;
        assert!(offset == 60_000 || offset == 90_000, "{context}: {offset}");
        let done = after.send(
            "PUT",
            &format!("{location}?digest={digest}"),
            &[],
            &blob[offset..],
        );
        assert_eq!(
            done.status, 201,
            "{context}: the client finishes it: {done:?}"
        );
        assert_eq!(
            after.get(&format!("/v2/org/app/blobs/{digest}")).body,
            blob,
            "{context}"
        );
    });
    assert!(cuts >= 150, "{cuts}");
}

#[test]
fn a_power_cut_during_a_collection_never_takes_what_is_live() {
    let prepare = || {
        let w = World::new();
        let (keep, _) = w.push_image("org/app", "keep", 1);
        w.push_image("org/app", "gone", 2);
        w.push_image("other", "gone", 3);
        w.send("DELETE", "/v2/org/app/manifests/gone", &[], b"");
        w.send("DELETE", "/v2/other/manifests/gone", &[], b"");
        w.clock.advance(48 * HOUR);
        (w, keep)
    };
    let collect = |w: &World, _: &Vec<u8>| w.reg.collect_garbage().is_ok();
    let cuts = every_cut(prepare, collect, |after, keep, _, context| {
        assert_eq!(
            after.get("/v2/org/app/manifests/keep").body,
            *keep,
            "{context}"
        );
        after.reg.collect_garbage().unwrap();
        assert_eq!(
            after.reg.blobs().list().unwrap().len(),
            4,
            "{context}: the next collection finishes the job"
        );
        sound(after, context);
    });
    assert!(cuts >= 150, "{cuts}");
}

/// Any one disk operation of a manifest push or an upload finish fails. The request is refused or it worked; either
/// way the registry is sound and the same request works when sent again.
#[test]
fn every_disk_failure_leaves_the_registry_sound() {
    for op in [
        Op::Create,
        Op::Write,
        Op::Truncate,
        Op::Fsync,
        Op::Rename,
        Op::DirSync,
        Op::Read,
        Op::Remove,
    ] {
        for nth in 1..=12 {
            for failure in [Failure::Io, Failure::Full] {
                let context = format!("{op:?} #{nth} {failure:?}");
                let (w, (old, new)) = two_images();
                w.fs.fail(op, nth, failure);
                let put = w.send(
                    "PUT",
                    "/v2/org/app/manifests/v1",
                    &[("Content-Type", OCI_MANIFEST)],
                    &new,
                );
                w.fs.clear_faults();
                assert!(put.status == 201 || put.status == 500, "{context}: {put:?}");
                sound(&w, &context);
                let served = w.get("/v2/org/app/manifests/v1").body;
                assert!(served == old || served == new, "{context}");
                w.push_manifest("org/app", "v1", OCI_MANIFEST, &new);

                let blob = body(30_000, 9);
                let digest = Digest::of(&blob);
                let location = w
                    .send("POST", "/v2/org/app/blobs/uploads/", &[], b"")
                    .header("Location")
                    .to_owned();
                w.fs.fail(op, nth, failure);
                let done = w.send("PUT", &format!("{location}?digest={digest}"), &[], &blob);
                w.fs.clear_faults();
                assert!(
                    done.status == 201 || done.status == 500,
                    "{context}: {done:?}"
                );
                sound(&w, &context);
                if done.status != 201 {
                    let offset = match w.get(&location) {
                        status if status.status == 204 => {
                            status
                                .header("Range")
                                .trim_start_matches("0-")
                                .parse::<usize>()
                                .unwrap()
                                + 1
                        }
                        _ => panic!("{context}: a refused finish must leave the session"),
                    };
                    let rest = if offset == blob.len() {
                        &blob[offset..]
                    } else {
                        &blob[..]
                    };
                    assert!(offset == blob.len() || offset == 1, "{context}: {offset}");
                    let retry = w.send("PUT", &format!("{location}?digest={digest}"), &[], rest);
                    assert_eq!(retry.status, 201, "{context}: {retry:?}");
                }
                assert_eq!(
                    w.get(&format!("/v2/org/app/blobs/{digest}")).body,
                    blob,
                    "{context}"
                );
            }
        }
    }
}
