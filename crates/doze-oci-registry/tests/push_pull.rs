//! The spec's push and pull categories, played as the conversations real clients have.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use doze_oci::Digest;
use serde_json::json;
use support::{OCI_INDEX, OCI_MANIFEST, World, body, descriptor, image_manifest};

#[test]
fn the_base_endpoint_says_it_is_a_registry() {
    let w = World::new();
    for target in ["/v2/", "/v2"] {
        let reply = w.get(target);
        assert_eq!(reply.status, 200);
        assert_eq!(
            reply.header("Docker-Distribution-API-Version"),
            "registry/2.0"
        );
    }
    assert_eq!(w.send("HEAD", "/v2/", &[], b"").status, 200);
    assert_eq!(w.send("POST", "/v2/", &[], b"").status, 405);
    assert_eq!(w.get("/v1/").status, 404);
}

/// docker push: for each blob HEAD (404), POST, PATCH chunks, PUT; then the manifest. Then docker pull by tag and by
/// digest, with ranges on a layer.
#[test]
fn docker_pushes_a_two_layer_image_and_pulls_it_back() {
    let w = World::new();
    let config = br#"{"architecture":"arm64","os":"linux"}"#.to_vec();
    let layers = [body(150_000, 1), body(4_000, 2)];
    for blob in [&config, &layers[0], &layers[1]] {
        let head = w.send(
            "HEAD",
            &format!("/v2/org/app/blobs/{}", Digest::of(blob)),
            &[],
            b"",
        );
        assert_eq!(head.status, 404);
        assert!(head.body.is_empty(), "a HEAD has no body");
        w.push_blob("org/app", blob, 64_000);
    }
    let manifest = image_manifest(
        &config,
        &[layers[0].as_slice(), layers[1].as_slice()],
        &json!({}),
    );
    let digest = w.push_manifest("org/app", "v1", OCI_MANIFEST, &manifest);

    let accept = [(
        "Accept",
        "application/vnd.docker.distribution.manifest.v2+json, application/vnd.oci.image.manifest.v1+json;q=0.9, application/vnd.oci.image.index.v1+json",
    )];
    let head = w.send("HEAD", "/v2/org/app/manifests/v1", &accept, b"");
    assert_eq!(head.status, 200);
    assert_eq!(head.header("Docker-Content-Digest"), digest.to_string());
    assert_eq!(head.header("Content-Length"), manifest.len().to_string());
    assert_eq!(head.header("Content-Type"), OCI_MANIFEST);
    assert!(head.body.is_empty());
    for reference in ["v1".to_owned(), digest.to_string()] {
        let got = w.send(
            "GET",
            &format!("/v2/org/app/manifests/{reference}"),
            &accept,
            b"",
        );
        assert_eq!(got.status, 200);
        assert_eq!(got.body, manifest, "byte for byte");
        assert_eq!(got.header("Content-Type"), OCI_MANIFEST);
        assert_eq!(got.header("Docker-Content-Digest"), digest.to_string());
    }
    for blob in [&config, &layers[0], &layers[1]] {
        let target = format!("/v2/org/app/blobs/{}", Digest::of(blob));
        let head = w.send("HEAD", &target, &[], b"");
        assert_eq!(
            (head.status, head.header("Content-Length")),
            (200, blob.len().to_string().as_str())
        );
        let got = w.get(&target);
        assert_eq!(got.status, 200);
        assert_eq!(&got.body, blob);
        assert_eq!(
            got.header("Docker-Content-Digest"),
            Digest::of(blob).to_string()
        );
        assert_eq!(got.header("Accept-Ranges"), "bytes");
    }
}

#[test]
fn a_layer_is_served_by_range() {
    let w = World::new();
    let layer = body(100_000, 9);
    let digest = w.push_blob("app", &layer, 50_000);
    let target = format!("/v2/app/blobs/{digest}");
    let ranged = |range: &str| w.send("GET", &target, &[("Range", range)], b"");
    let first = ranged("bytes=0-999");
    assert_eq!(first.status, 206);
    assert_eq!(first.body, &layer[..1000]);
    assert_eq!(first.header("Content-Range"), "bytes 0-999/100000");
    assert_eq!(first.header("Content-Length"), "1000");
    let rest = ranged("bytes=1000-");
    assert_eq!((rest.status, &rest.body[..]), (206, &layer[1000..]));
    assert_eq!(rest.header("Content-Range"), "bytes 1000-99999/100000");
    let tail = ranged("bytes=-10");
    assert_eq!((tail.status, &tail.body[..]), (206, &layer[99_990..]));
    let over = ranged("bytes=99990-200000");
    assert_eq!(over.header("Content-Range"), "bytes 99990-99999/100000");
    let beyond = ranged("bytes=100000-");
    assert_eq!(
        (beyond.status, beyond.code().as_str()),
        (416, "RANGE_INVALID")
    );
    assert_eq!(beyond.header("Content-Range"), "bytes */100000");
    for ignored in ["bytes=0-1,5-6", "lines=1-2", "bytes=9-2"] {
        let whole = ranged(ignored);
        assert_eq!(
            (whole.status, whole.body.len()),
            (200, layer.len()),
            "{ignored}"
        );
    }
}

#[test]
fn a_blob_is_pushed_whole_in_one_post_or_one_put() {
    let w = World::new();
    let blob = body(90_000, 4);
    let digest = Digest::of(&blob);
    let posted = w.send(
        "POST",
        &format!("/v2/a/blobs/uploads/?digest={digest}"),
        &[],
        &blob,
    );
    assert_eq!(posted.status, 201);
    assert_eq!(posted.header("Location"), format!("/v2/a/blobs/{digest}"));
    assert_eq!(w.get(&format!("/v2/a/blobs/{digest}")).body, blob);

    let other = body(10_000, 5);
    let started = w.send("POST", "/v2/a/blobs/uploads/", &[], b"");
    assert_eq!((started.status, started.header("Range")), (202, "0-0"));
    assert_eq!(
        started.header("Location"),
        format!(
            "/v2/a/blobs/uploads/{}",
            started.header("Docker-Upload-UUID")
        )
    );
    let target = format!(
        "{}?digest={}",
        started.header("Location"),
        Digest::of(&other).to_string().replace(':', "%3A")
    );
    let put = w.send("PUT", &target, &[("Content-Length", "10000")], &other);
    assert_eq!(put.status, 201);
    assert_eq!(
        w.get(&format!("/v2/a/blobs/{}", Digest::of(&other))).body,
        other
    );
    assert_eq!(
        w.get(started.header("Location")).status,
        404,
        "a finished session is gone"
    );
}

#[test]
fn a_blob_is_mounted_from_another_repository() {
    let w = World::new();
    let blob = body(20_000, 6);
    let digest = w.push_blob("base/image", &blob, 8_000);
    assert_eq!(
        w.get(&format!("/v2/team/app/blobs/{digest}")).status,
        404,
        "not served through a repo it is not in"
    );
    let mounted = w.send(
        "POST",
        &format!("/v2/team/app/blobs/uploads/?mount={digest}&from=base%2Fimage"),
        &[],
        b"",
    );
    assert_eq!(mounted.status, 201);
    assert_eq!(
        mounted.header("Location"),
        format!("/v2/team/app/blobs/{digest}")
    );
    assert_eq!(mounted.header("Docker-Content-Digest"), digest.to_string());
    assert_eq!(w.get(&format!("/v2/team/app/blobs/{digest}")).body, blob);

    let absent = Digest::of(b"nobody has this");
    for from in [
        "&from=base/image",
        "&from=no/such",
        "",
        "&from=NOT%20A%20NAME",
    ] {
        let fallback = w.send(
            "POST",
            &format!("/v2/team/app/blobs/uploads/?mount={absent}{from}"),
            &[],
            b"",
        );
        assert_eq!(fallback.status, 202, "{from}: falls back to an upload");
        assert!(
            fallback
                .header("Location")
                .starts_with("/v2/team/app/blobs/uploads/")
        );
    }
    let wrong_source = w.send(
        "POST",
        &format!("/v2/x/blobs/uploads/?mount={digest}&from=team/other"),
        &[],
        b"",
    );
    assert_eq!(
        wrong_source.status, 202,
        "the source repository must itself hold the blob"
    );
    // Found by the conformance suite (v1.1.0, "Cross-mounting without from, and automatic content discovery disabled
    // should return a 202"): with no `from` there is no mount, even of a blob the repository already has.
    let no_from = w.send(
        "POST",
        &format!("/v2/team/app/blobs/uploads/?mount={digest}"),
        &[],
        b"",
    );
    assert_eq!(no_from.status, 202);
    let bad = w.send(
        "POST",
        "/v2/x/blobs/uploads/?mount=sha256:zz&from=base/image",
        &[],
        b"",
    );
    assert_eq!((bad.status, bad.code().as_str()), (400, "DIGEST_INVALID"));
}

/// buildx pushes each platform's image by digest, then the index under the tag.
#[test]
fn a_multi_platform_index_is_pushed_after_its_children() {
    let w = World::new();
    let mut children = Vec::new();
    for (salt, arch) in [(1u8, "amd64"), (2u8, "arm64")] {
        let config = format!(r#"{{"architecture":"{arch}","os":"linux"}}"#).into_bytes();
        let layer = body(30_000, salt);
        w.push_blob("multi", &config, usize::MAX);
        w.push_blob("multi", &layer, 16_000);
        let manifest = image_manifest(&config, &[layer.as_slice()], &json!({}));
        let digest = Digest::of(&manifest);
        w.push_manifest("multi", &digest.to_string(), OCI_MANIFEST, &manifest);
        let mut entry = descriptor(OCI_MANIFEST, &manifest);
        entry["platform"] = json!({"architecture": arch, "os": "linux"});
        children.push((entry, manifest));
    }
    let index = |entries: Vec<serde_json::Value>| {
        serde_json::to_vec(
            &json!({"schemaVersion": 2, "mediaType": OCI_INDEX, "manifests": entries}),
        )
        .unwrap()
    };
    let ghost = descriptor(OCI_MANIFEST, b"a child nobody pushed");
    let early = w.send(
        "PUT",
        "/v2/multi/manifests/latest",
        &[("Content-Type", OCI_INDEX)],
        &index(vec![children[0].0.clone(), ghost]),
    );
    assert_eq!(
        (early.status, early.code().as_str()),
        (400, "MANIFEST_BLOB_UNKNOWN")
    );
    assert!(w.tags("multi").is_empty());

    let whole = index(children.iter().map(|c| c.0.clone()).collect());
    let digest = w.push_manifest("multi", "latest", OCI_INDEX, &whole);
    let got = w.send(
        "GET",
        "/v2/multi/manifests/latest",
        &[("Accept", OCI_INDEX)],
        b"",
    );
    assert_eq!(
        (got.status, got.header("Content-Type"), &got.body),
        (200, OCI_INDEX, &whole)
    );
    assert_eq!(got.header("Docker-Content-Digest"), digest.to_string());
    for (entry, manifest) in &children {
        let child = w.get(&format!(
            "/v2/multi/manifests/{}",
            entry["digest"].as_str().unwrap()
        ));
        assert_eq!((child.status, &child.body), (200, manifest));
    }
    assert_eq!(w.tags("multi"), ["latest"]);
}
