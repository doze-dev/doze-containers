//! Manifests on their own: what is refused, what `Accept` allows, and tags that move.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use doze_oci::Digest;
use serde_json::json;
use support::{DOCKER_MANIFEST, OCI_INDEX, OCI_MANIFEST, Reply, World, body, image_manifest};

fn put(w: &World, reference: &str, kind: &str, bytes: &[u8]) -> Reply {
    let target = format!("/v2/r/manifests/{reference}");
    w.send("PUT", &target, &[("Content-Type", kind)], bytes)
}

#[test]
fn a_manifest_needs_its_blobs_in_its_own_repository() {
    let w = World::new();
    let config = b"{}".to_vec();
    let layer = body(5_000, 3);
    let manifest = image_manifest(&config, &[layer.as_slice()], &json!({}));
    let missing = put(&w, "v1", OCI_MANIFEST, &manifest);
    assert_eq!(
        (missing.status, missing.code().as_str()),
        (400, "MANIFEST_BLOB_UNKNOWN")
    );
    let named = missing.json()["errors"][0]["detail"]["missing"].clone();
    assert_eq!(named.as_array().unwrap().len(), 2);
    w.push_blob("elsewhere", &config, usize::MAX);
    w.push_blob("elsewhere", &layer, usize::MAX);
    let still = put(&w, "v1", OCI_MANIFEST, &manifest);
    assert_eq!(
        still.code(),
        "MANIFEST_BLOB_UNKNOWN",
        "another repository's blobs do not count"
    );
    w.push_blob("r", &config, usize::MAX);
    assert_eq!(
        put(&w, "v1", OCI_MANIFEST, &manifest).code(),
        "MANIFEST_BLOB_UNKNOWN"
    );
    assert!(w.tags("r").is_empty());
    w.push_blob("r", &layer, usize::MAX);
    assert_eq!(put(&w, "v1", OCI_MANIFEST, &manifest).status, 201);
}

#[test]
fn a_manifest_is_refused_until_it_is_right() {
    let w = World::new();
    let config = b"{}".to_vec();
    let layer = body(5_000, 3);
    let manifest = image_manifest(&config, &[layer.as_slice()], &json!({}));
    w.push_blob("r", &config, usize::MAX);
    w.push_blob("r", &layer, usize::MAX);
    let wrong: [(&str, &[u8]); 5] = [
        (OCI_MANIFEST, b"not json"),
        (OCI_MANIFEST, b"{}"),
        (DOCKER_MANIFEST, &manifest),
        (OCI_INDEX, &manifest),
        ("text/plain", &manifest),
    ];
    for (kind, bytes) in wrong {
        let refused = put(&w, "v1", kind, bytes);
        assert_eq!(
            (refused.status, refused.code().as_str()),
            (400, "MANIFEST_INVALID"),
            "{kind}"
        );
    }
    let other = Digest::of(b"something else").to_string();
    let refused = put(&w, &other, OCI_MANIFEST, &manifest);
    assert_eq!(
        (refused.status, refused.code().as_str()),
        (400, "DIGEST_INVALID")
    );
    assert_eq!(
        put(&w, "sha256:short", OCI_MANIFEST, &manifest).code(),
        "DIGEST_INVALID"
    );
    assert_eq!(
        put(&w, "-bad-tag", OCI_MANIFEST, &manifest).code(),
        "MANIFEST_INVALID"
    );
    assert!(w.tags("r").is_empty(), "nothing refused left a tag");
    let by_digest = format!("/v2/r/manifests/{}", Digest::of(&manifest));
    assert_eq!(w.get(&by_digest).status, 404);

    let digest = w.push_manifest("r", "v1", OCI_MANIFEST, &manifest);
    let untyped = w.send("PUT", "/v2/r/manifests/v2", &[], &manifest);
    assert_eq!(
        untyped.status, 201,
        "no Content-Type: the manifest's own mediaType decides"
    );
    assert_eq!(
        w.push_manifest("r", &digest.to_string(), OCI_MANIFEST, &manifest),
        digest
    );
    assert_eq!(w.tags("r"), ["v1", "v2"]);
}

#[test]
fn a_manifest_is_served_only_as_what_the_client_accepts() {
    let w = World::new();
    let (manifest, digest) = w.push_image("r", "v1", 1);
    let get = |accept: &[(&str, &str)]| w.send("GET", "/v2/r/manifests/v1", accept, b"");
    for accept in [
        &[][..],
        &[("Accept", "*/*")],
        &[("accept", "application/*")],
        &[("Accept", DOCKER_MANIFEST), ("Accept", OCI_MANIFEST)],
    ] {
        assert_eq!(get(accept).body, manifest, "{accept:?}");
    }
    let refused = get(&[("Accept", DOCKER_MANIFEST)]);
    assert_eq!(
        (refused.status, refused.code().as_str()),
        (404, "MANIFEST_UNKNOWN")
    );

    let docker = String::from_utf8(manifest)
        .unwrap()
        .replace(OCI_MANIFEST, DOCKER_MANIFEST);
    w.push_manifest("r", "docker", DOCKER_MANIFEST, docker.as_bytes());
    let got = w.send(
        "GET",
        "/v2/r/manifests/docker",
        &[("Accept", DOCKER_MANIFEST)],
        b"",
    );
    assert_eq!(
        (got.status, got.header("Content-Type")),
        (200, DOCKER_MANIFEST)
    );
    let refused = w.send(
        "GET",
        "/v2/r/manifests/docker",
        &[("Accept", OCI_MANIFEST)],
        b"",
    );
    assert_eq!(
        (refused.status, refused.code().as_str()),
        (406, "MANIFEST_UNKNOWN")
    );

    for (target, status, code) in [
        ("/v2/r/manifests/nope", 404, "MANIFEST_UNKNOWN"),
        ("/v2/none/manifests/v1", 404, "NAME_UNKNOWN"),
        ("/v2/r/manifests/sha256:nope", 400, "DIGEST_INVALID"),
        ("/v2/r/manifests/-bad", 404, "MANIFEST_UNKNOWN"),
    ] {
        let reply = w.get(target);
        assert_eq!(
            (reply.status, reply.code().as_str()),
            (status, code),
            "{target}"
        );
    }
    let other_repo = w.get(&format!("/v2/other/manifests/{digest}"));
    assert_eq!(
        other_repo.status, 404,
        "a manifest is not served through a repository that does not hold it"
    );
    assert_eq!(
        w.get(&format!("/v2/r/blobs/{digest}")).status,
        404,
        "a manifest is not a blob"
    );
}

#[test]
fn a_tag_moves_and_the_old_manifest_stays_by_digest() {
    let w = World::new();
    let (first, first_digest) = w.push_image("r", "latest", 1);
    let (second, second_digest) = w.push_image("r", "latest", 2);
    assert_ne!(first_digest, second_digest);
    assert_eq!(w.get("/v2/r/manifests/latest").body, second);
    assert_eq!(
        w.get(&format!("/v2/r/manifests/{first_digest}")).body,
        first
    );
    assert_eq!(w.tags("r"), ["latest"]);
}
