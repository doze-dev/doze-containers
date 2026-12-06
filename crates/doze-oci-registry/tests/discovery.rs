//! The spec's content discovery category: tags, the catalog, and referrers.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use doze_oci::{Digest, Manifest};
use serde_json::json;
use support::{OCI_INDEX, OCI_MANIFEST, Reply, World, descriptor, image_manifest, strings};

/// Follows `Link` headers from `first` to the end, collecting `key` from each page.
fn walk(w: &World, first: &str, key: &str) -> (Vec<String>, usize) {
    let (mut all, mut pages, mut next) = (Vec::new(), 0, Some(first.to_owned()));
    while let Some(target) = next {
        let reply = w.get(&target);
        assert_eq!(reply.status, 200, "{reply:?}");
        all.extend(strings(&reply.json()[key]));
        pages += 1;
        next = reply.headers.get("Link").map(|link| {
            let (url, rel) = link.split_once(">; ").unwrap();
            assert_eq!(rel, "rel=\"next\"");
            url.strip_prefix('<').unwrap().to_owned()
        });
        assert!(pages < 100);
    }
    (all, pages)
}

#[test]
fn tags_are_listed_in_order_and_in_pages() {
    let w = World::new();
    let (manifest, _) = w.push_image("org/app", "v1", 1);
    let tags = ["a", "b.1", "latest", "v1", "v10", "v2", "Zeta", "zeta"];
    for tag in tags.iter().rev() {
        w.push_manifest("org/app", tag, OCI_MANIFEST, &manifest);
    }
    let all = w.get("/v2/org/app/tags/list");
    assert_eq!(all.json(), json!({"name": "org/app", "tags": tags}));
    assert!(all.headers.get("Link").is_none());
    assert_eq!(all.header("Content-Type"), "application/json");

    let page = w.get("/v2/org/app/tags/list?n=3");
    assert_eq!(strings(&page.json()["tags"]), ["a", "b.1", "latest"]);
    assert_eq!(
        page.header("Link"),
        "</v2/org/app/tags/list?n=3&last=latest>; rel=\"next\""
    );
    assert_eq!(
        walk(&w, "/v2/org/app/tags/list?n=3", "tags"),
        (tags.map(String::from).to_vec(), 3)
    );
    assert_eq!(
        walk(&w, "/v2/org/app/tags/list?n=8", "tags").1,
        1,
        "an exact last page has no Link"
    );
    assert_eq!(
        strings(&w.get("/v2/org/app/tags/list?last=v1").json()["tags"]),
        ["v10", "v2", "Zeta", "zeta"]
    );
    assert_eq!(
        strings(&w.get("/v2/org/app/tags/list?n=1&last=u").json()["tags"]),
        ["v1"],
        "last need not be a tag"
    );
    let none = w.get("/v2/org/app/tags/list?n=0");
    assert!(strings(&none.json()["tags"]).is_empty() && none.headers.get("Link").is_none());
    assert!(
        w.tags("org/app").len() == 8
            && strings(&w.get("/v2/org/app/tags/list?last=zeta").json()["tags"]).is_empty()
    );

    let bad = w.get("/v2/org/app/tags/list?n=many");
    assert_eq!(
        (bad.status, bad.code().as_str()),
        (400, "PAGINATION_NUMBER_INVALID")
    );
    let unknown = w.get("/v2/org/none/tags/list");
    assert_eq!(
        (unknown.status, unknown.code().as_str()),
        (404, "NAME_UNKNOWN")
    );
}

#[test]
fn tags_that_differ_only_by_case_are_different_tags() {
    let w = World::new();
    let (one, d1) = w.push_image("r", "Release", 1);
    let (two, d2) = w.push_image("r", "release", 2);
    assert_ne!(d1, d2);
    assert_eq!(w.get("/v2/r/manifests/Release").body, one);
    assert_eq!(w.get("/v2/r/manifests/release").body, two);
    assert_eq!(w.tags("r"), ["Release", "release"]);
}

#[test]
fn the_catalog_lists_repositories_in_pages() {
    let w = World::new();
    assert_eq!(w.get("/v2/_catalog").json(), json!({"repositories": []}));
    let names = ["a", "a/b", "a/b/c", "library/alpine", "z-9/x_y.z"];
    for name in names.iter().rev() {
        w.push_blob(name, name.as_bytes(), usize::MAX);
    }
    w.reg.create_repository("made/by-hand").unwrap();
    assert!(w.reg.create_repository("Not/Valid").is_err());
    let expect = [
        "a",
        "a/b",
        "a/b/c",
        "library/alpine",
        "made/by-hand",
        "z-9/x_y.z",
    ]
    .map(String::from)
    .to_vec();
    assert_eq!(
        strings(&w.get("/v2/_catalog").json()["repositories"]),
        expect
    );
    let page = w.get("/v2/_catalog?n=2");
    assert_eq!(
        page.header("Link"),
        "</v2/_catalog?n=2&last=a%2Fb>; rel=\"next\""
    );
    assert_eq!(
        walk(&w, "/v2/_catalog?n=2", "repositories"),
        (expect.clone(), 3)
    );
    assert_eq!(walk(&w, "/v2/_catalog?n=4", "repositories"), (expect, 2));
    assert_eq!(
        w.restarted().get("/v2/_catalog").json()["repositories"]
            .as_array()
            .unwrap()
            .len(),
        6
    );
}

fn referrers(w: &World, target: &str) -> (Reply, Vec<serde_json::Value>) {
    let reply = w.get(target);
    assert_eq!(reply.status, 200, "{reply:?}");
    assert_eq!(reply.header("Content-Type"), OCI_INDEX);
    assert!(matches!(
        Manifest::parse(&reply.body, Some(OCI_INDEX)).unwrap(),
        Manifest::Index(_)
    ));
    let doc = reply.json();
    assert_eq!(
        (doc["schemaVersion"].clone(), doc["mediaType"].clone()),
        (json!(2), json!(OCI_INDEX))
    );
    let entries = doc["manifests"].as_array().unwrap().clone();
    (reply, entries)
}

/// Attaches an artifact of `kind` to `subject` the way oras does; returns the artifact manifest's digest and size.
fn attach(w: &World, subject: &[u8], kind: &str, payload: &[u8]) -> (Digest, usize) {
    let empty = b"{}".to_vec();
    w.push_blob("r", &empty, usize::MAX);
    w.push_blob("r", payload, usize::MAX);
    let doc = json!({
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST,
        "artifactType": kind,
        "config": descriptor("application/vnd.oci.empty.v1+json", &empty),
        "layers": [descriptor(kind, payload)],
        "subject": descriptor(OCI_MANIFEST, subject),
        "annotations": {"org.example.kind": kind},
    });
    let bytes = serde_json::to_vec(&doc).unwrap();
    let digest = Digest::of(&bytes);
    let target = format!("/v2/r/manifests/{digest}");
    let put = w.send("PUT", &target, &[("Content-Type", OCI_MANIFEST)], &bytes);
    assert_eq!(put.status, 201, "{put:?}");
    assert_eq!(put.header("OCI-Subject"), Digest::of(subject).to_string());
    (digest, bytes.len())
}

const SBOM: &str = "application/vnd.example.sbom.v1";
const SIGNATURE: &str = "application/vnd.example.signature.v1+json";

/// cosign and oras attach a signature and an SBOM to an image: artifact manifests with a `subject`.
#[test]
fn referrers_list_the_manifests_that_have_a_subject() {
    let w = World::new();
    let (image, image_digest) = w.push_image("r", "v1", 1);
    let target = format!("/v2/r/referrers/{image_digest}");
    let (reply, entries) = referrers(&w, &target);
    assert!(entries.is_empty() && reply.headers.get("OCI-Filters-Applied").is_none());

    let pushed = [
        (SBOM, attach(&w, &image, SBOM, b"sbom bytes")),
        (SIGNATURE, attach(&w, &image, SIGNATURE, b"signature bytes")),
    ];
    let again = [("Content-Type", OCI_MANIFEST)];
    let plain = w.send("PUT", "/v2/r/manifests/again", &again, &image);
    assert!(
        plain.headers.get("OCI-Subject").is_none(),
        "no subject, no header"
    );

    let (_, entries) = referrers(&w, &target);
    assert_eq!(entries.len(), 2);
    for (kind, (digest, size)) in &pushed {
        let found = entries
            .iter()
            .find(|e| e["digest"] == json!(digest.to_string()));
        let entry = found.unwrap();
        assert_eq!(entry["mediaType"], json!(OCI_MANIFEST));
        assert_eq!(entry["size"], json!(size));
        assert_eq!(entry["artifactType"], json!(kind));
        assert_eq!(entry["annotations"], json!({"org.example.kind": kind}));
    }
}

#[test]
fn referrers_are_filtered_by_artifact_type_and_follow_deletion() {
    let w = World::new();
    let (image, image_digest) = w.push_image("r", "v1", 1);
    let target = format!("/v2/r/referrers/{image_digest}");
    let (sbom, _) = attach(&w, &image, SBOM, b"sbom bytes");
    let (signature, _) = attach(&w, &image, SIGNATURE, b"signature bytes");

    let encoded = "application%2Fvnd.example.signature.v1%2Bjson";
    for kind in [encoded, SIGNATURE] {
        let (reply, entries) = referrers(&w, &format!("{target}?artifactType={kind}"));
        assert_eq!(reply.header("OCI-Filters-Applied"), "artifactType");
        assert_eq!(entries.len(), 1, "{kind}");
        assert_eq!(entries[0]["digest"], json!(signature.to_string()));
    }
    let (_, none) = referrers(&w, &format!("{target}?artifactType=nothing/like-it"));
    assert!(none.is_empty());

    w.send("DELETE", &format!("/v2/r/manifests/{sbom}"), &[], b"");
    assert_eq!(
        referrers(&w, &target).1.len(),
        1,
        "a deleted referrer is no longer listed"
    );
    let unrelated = Digest::of(b"nothing refers to this");
    assert!(
        referrers(&w, &format!("/v2/r/referrers/{unrelated}"))
            .1
            .is_empty()
    );
    let bad = w.get("/v2/r/referrers/latest");
    assert_eq!((bad.status, bad.code().as_str()), (400, "DIGEST_INVALID"));
    let nowhere = format!("/v2/none/referrers/{image_digest}");
    assert!(referrers(&w, &nowhere).1.is_empty(), "never a 404");
}

/// A referrer may be pushed before what it refers to, and its config's media type is its artifact type if it names none.
#[test]
fn a_referrer_may_come_before_its_subject() {
    let w = World::new();
    let config = b"{\"early\":true}".to_vec();
    w.push_blob("r", &config, usize::MAX);
    let later = b"the subject, not pushed yet";
    let doc = image_manifest(
        &config,
        &[],
        &json!({"subject": descriptor(OCI_MANIFEST, later)}),
    );
    w.push_manifest("r", &Digest::of(&doc).to_string(), OCI_MANIFEST, &doc);
    let (_, entries) = referrers(&w, &format!("/v2/r/referrers/{}", Digest::of(later)));
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0]["artifactType"],
        json!("application/vnd.oci.image.config.v1+json")
    );
    assert!(entries[0].get("annotations").is_none());
}
