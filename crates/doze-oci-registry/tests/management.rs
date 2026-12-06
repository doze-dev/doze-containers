//! The spec's content management category (deleting tags, manifests and blobs) and garbage collection.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use doze_oci::Digest;
use doze_oci_registry::Config;
use serde_json::json;
use support::{HOUR, OCI_INDEX, OCI_MANIFEST, World, body, descriptor, image_manifest};

const DAY: i64 = 24 * HOUR;

fn stored(w: &World) -> usize {
    w.reg.blobs().list().unwrap().len()
}

#[test]
fn deleting_a_tag_leaves_the_manifest_and_deleting_a_manifest_takes_its_tags() {
    let w = World::new();
    let (manifest, digest) = w.push_image("r", "v1", 1);
    w.push_manifest("r", "stable", OCI_MANIFEST, &manifest);
    let (_, other) = w.push_image("r", "other", 2);
    let before = stored(&w);

    assert_eq!(w.send("DELETE", "/v2/r/manifests/v1", &[], b"").status, 202);
    assert_eq!(
        w.send("DELETE", "/v2/r/manifests/v1", &[], b"").code(),
        "MANIFEST_UNKNOWN"
    );
    assert_eq!(w.tags("r"), ["other", "stable"]);
    assert_eq!(w.get(&format!("/v2/r/manifests/{digest}")).body, manifest);

    assert_eq!(
        w.send("DELETE", &format!("/v2/r/manifests/{digest}"), &[], b"")
            .status,
        202
    );
    assert_eq!(
        w.tags("r"),
        ["other"],
        "the tag that pointed at it went with it"
    );
    for reference in ["stable".to_owned(), digest.to_string()] {
        assert_eq!(
            w.get(&format!("/v2/r/manifests/{reference}")).code(),
            "MANIFEST_UNKNOWN"
        );
    }
    let again = w.send("DELETE", &format!("/v2/r/manifests/{digest}"), &[], b"");
    assert_eq!(
        (again.status, again.code().as_str()),
        (404, "MANIFEST_UNKNOWN")
    );
    assert_eq!(
        w.send("DELETE", "/v2/r/manifests/sha256:x", &[], b"")
            .code(),
        "DIGEST_INVALID"
    );
    assert_eq!(w.get(&format!("/v2/r/manifests/{other}")).status, 200);
    assert_eq!(stored(&w), before, "deleting removes no bytes by itself");
}

#[test]
fn deleting_a_blob_unlinks_it_from_one_repository() {
    let w = World::new();
    let blob = body(9_000, 1);
    let digest = w.push_blob("a", &blob, usize::MAX);
    w.send(
        "POST",
        &format!("/v2/b/blobs/uploads/?mount={digest}&from=a"),
        &[],
        b"",
    );
    let target = format!("/v2/a/blobs/{digest}");
    assert_eq!(w.send("DELETE", &target, &[], b"").status, 202);
    assert_eq!(w.get(&target).code(), "BLOB_UNKNOWN");
    let again = w.send("DELETE", &target, &[], b"");
    assert_eq!((again.status, again.code().as_str()), (404, "BLOB_UNKNOWN"));
    assert_eq!(
        w.send("DELETE", "/v2/a/blobs/nope", &[], b"").code(),
        "DIGEST_INVALID"
    );
    assert_eq!(
        w.get(&format!("/v2/b/blobs/{digest}")).body,
        blob,
        "the other repository still serves it"
    );
    w.clock.advance(2 * DAY);
    assert_eq!(
        w.reg.collect_garbage().unwrap().blob_links.len(),
        1,
        "b's link is old and nothing refers to it"
    );
    assert_eq!(stored(&w), 0);
}

#[test]
fn garbage_collection_frees_what_nothing_refers_to_after_the_grace() {
    let w = World::new();
    let (keep_manifest, keep) = w.push_image("r", "keep", 1);
    let (_, gone) = w.push_image("r", "gone", 2);
    let shared = Digest::of(&body(70_000, 1));
    w.send(
        "POST",
        &format!("/v2/s/blobs/uploads/?mount={shared}&from=r"),
        &[],
        b"",
    );
    assert_eq!(
        stored(&w),
        8,
        "two images of a config, two layers and a manifest each"
    );

    assert_eq!(
        w.reg.collect_garbage().unwrap(),
        doze_oci_registry::GcReport::default(),
        "nothing is garbage yet"
    );
    w.send("DELETE", "/v2/r/manifests/gone", &[], b"");
    assert_eq!(
        w.reg.collect_garbage().unwrap(),
        doze_oci_registry::GcReport::default(),
        "inside the grace period"
    );
    assert_eq!(w.get(&format!("/v2/r/manifests/{gone}")).status, 200);

    w.clock.advance(DAY);
    let report = w.reg.collect_garbage().unwrap();
    assert_eq!(report.manifests, [("r".to_owned(), gone.clone())]);
    assert_eq!(
        report.blob_links.len(),
        4,
        "the image's three blobs in r, and the unreferenced mount in s"
    );
    assert_eq!(report.blobs.len(), 4, "its manifest, config and layers");
    assert_eq!(
        report.bytes_freed,
        report.blobs.iter().map(|(_, size)| size).sum::<u64>()
    );
    assert!(report.bytes_freed > 71_000 && report.tags.is_empty());
    assert_eq!(stored(&w), 4);
    assert_eq!(
        w.get(&format!("/v2/r/manifests/{gone}")).code(),
        "MANIFEST_UNKNOWN"
    );
    assert_eq!(w.get("/v2/r/manifests/keep").body, keep_manifest);
    assert_eq!(
        w.get(&format!("/v2/r/blobs/{shared}")).body,
        body(70_000, 1),
        "the tagged image is whole"
    );
    for (digest, _) in w.reg.blobs().list().unwrap() {
        assert!(w.reg.blobs().verify(&digest).unwrap());
    }
    assert_eq!(
        w.reg.collect_garbage().unwrap(),
        doze_oci_registry::GcReport::default(),
        "a second run finds nothing"
    );
    assert_eq!(
        w.restarted().get(&format!("/v2/r/manifests/{keep}")).body,
        keep_manifest
    );
}

#[test]
fn an_index_keeps_its_children_and_a_subject_keeps_its_referrers() {
    let w = World::new();
    let (child, child_digest) = w.push_image("r", "tmp", 1);
    w.send("DELETE", "/v2/r/manifests/tmp", &[], b"");
    let index = serde_json::to_vec(&json!({"schemaVersion": 2, "mediaType": OCI_INDEX, "manifests": [descriptor(OCI_MANIFEST, &child)]})).unwrap();
    let index_digest = w.push_manifest("r", "multi", OCI_INDEX, &index);
    let note = b"a note about the index".to_vec();
    w.push_blob("r", &note, usize::MAX);
    let referrer = image_manifest(
        &note,
        &[],
        &json!({"subject": descriptor(OCI_INDEX, &index)}),
    );
    let referrer_digest = w.push_manifest(
        "r",
        &Digest::of(&referrer).to_string(),
        OCI_MANIFEST,
        &referrer,
    );

    w.clock.advance(3 * DAY);
    assert_eq!(
        w.reg.collect_garbage().unwrap(),
        doze_oci_registry::GcReport::default()
    );
    for digest in [&child_digest, &index_digest, &referrer_digest] {
        assert_eq!(w.get(&format!("/v2/r/manifests/{digest}")).status, 200);
    }
    w.send("DELETE", "/v2/r/manifests/multi", &[], b"");
    let report = w.reg.collect_garbage().unwrap();
    assert_eq!(
        report.manifests.len(),
        3,
        "the index, its child and its referrer go together"
    );
    assert_eq!(stored(&w), 0);
    assert_eq!(report.blobs.len(), 7);
}

/// A push that is under way when a collection runs is not broken by it: blobs that are linked but not yet named by a
/// manifest are young, and asking after an old one makes it young again.
#[test]
fn a_collection_does_not_break_a_push_in_flight() {
    let w = World::with(Config {
        gc_grace_ms: 2 * HOUR,
        ..Config::default()
    });
    let config = b"{}".to_vec();
    let layer = body(40_000, 3);
    w.push_blob("r", &config, usize::MAX);
    let layer_digest = w.push_blob("r", &layer, usize::MAX);
    let location = w
        .send("POST", "/v2/r/blobs/uploads/", &[], b"")
        .header("Location")
        .to_owned();
    w.send("PATCH", &location, &[], b"half a layer");
    w.clock.advance(HOUR);
    assert_eq!(
        w.reg.collect_garbage().unwrap(),
        doze_oci_registry::GcReport::default(),
        "linked an hour ago, grace is two"
    );
    assert_eq!(
        w.get(&location).status,
        204,
        "the session in flight is untouched"
    );

    w.clock.advance(HOUR);
    let head = w.send("HEAD", &format!("/v2/r/blobs/{layer_digest}"), &[], b"");
    assert_eq!(
        head.status, 200,
        "the client asks, hears yes, and skips the upload"
    );
    let report = w.reg.collect_garbage().unwrap();
    assert_eq!(
        report.blob_links,
        [("r".to_owned(), Digest::of(&config))],
        "only the blob nobody asked after is swept"
    );
    w.push_blob("r", &config, usize::MAX);
    let manifest = image_manifest(&config, &[layer.as_slice()], &json!({}));
    w.push_manifest("r", "v1", OCI_MANIFEST, &manifest);
    w.clock.advance(10 * HOUR);
    assert!(w.reg.collect_garbage().unwrap().blobs.is_empty());
    assert_eq!(w.get(&format!("/v2/r/blobs/{layer_digest}")).body, layer);
}

#[test]
fn a_collection_removes_stale_sessions_and_stray_files_and_stops_on_a_disk_error() {
    let w = World::with(Config {
        session_max_age_ms: HOUR,
        ..Config::default()
    });
    let (_, digest) = w.push_image("r", "v1", 1);
    w.send("DELETE", "/v2/r/manifests/v1", &[], b"");
    w.send("POST", "/v2/r/blobs/uploads/", &[], b"");
    w.reg.blobs().put(b"a blob no repository links").unwrap();
    w.clock.advance(2 * 24 * HOUR);

    let before = stored(&w);
    w.fs.fail(doze_fs::sim::Op::Read, 4, doze_fs::sim::Failure::Io);
    assert!(w.reg.collect_garbage().is_err());
    w.fs.clear_faults();
    assert_eq!(
        stored(&w),
        before,
        "a collection that could not read everything removes nothing"
    );
    assert_eq!(w.get(&format!("/v2/r/manifests/{digest}")).status, 200);

    let report = w.reg.collect_garbage().unwrap();
    assert_eq!(
        (report.sessions, report.manifests.len(), report.blobs.len()),
        (1, 1, 5)
    );
    assert_eq!(stored(&w), 0);
    assert_eq!(
        w.tags("r"),
        Vec::<String>::new(),
        "the repository itself stays"
    );
}
