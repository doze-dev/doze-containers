//! Properties: nothing a client can send makes the registry panic, and a manifest it accepts is served back exactly.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use doze_oci::Digest;
use proptest::prelude::*;
use serde_json::{Value, json};
use support::{OCI_INDEX, OCI_MANIFEST, World, body, descriptor};

const STATUSES: [u16; 16] = [
    200, 201, 202, 204, 206, 400, 404, 405, 406, 409, 413, 414, 416, 429, 431, 500,
];

fn method() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("GET".to_owned()),
        Just("HEAD".to_owned()),
        Just("POST".to_owned()),
        Just("PUT".to_owned()),
        Just("PATCH".to_owned()),
        Just("DELETE".to_owned()),
        "[A-Za-z]{0,8}",
    ]
}

/// A piece of a target: mostly things the router knows, sometimes anything at all.
fn piece() -> impl Strategy<Value = String> {
    let known = Digest::of(&body(70_000, 1)).to_string();
    prop_oneof![
        Just("/v2/".to_owned()),
        Just("r".to_owned()),
        Just("/blobs/".to_owned()),
        Just("/blobs/uploads/".to_owned()),
        Just("/manifests/".to_owned()),
        Just("/tags/list".to_owned()),
        Just("/referrers/".to_owned()),
        Just("_catalog".to_owned()),
        Just("v1".to_owned()),
        Just(known),
        Just("sha256:".to_owned()),
        Just("?digest=".to_owned()),
        Just("?mount=".to_owned()),
        Just("&from=r".to_owned()),
        Just("?n=".to_owned()),
        Just("&last=".to_owned()),
        Just("?artifactType=".to_owned()),
        Just("..".to_owned()),
        Just("%2F".to_owned()),
        Just("%".to_owned()),
        "[ -~]{0,12}",
        "\\PC{0,6}",
    ]
}

fn header() -> impl Strategy<Value = (String, String)> {
    let name = prop_oneof![
        Just("Range".to_owned()),
        Just("Content-Range".to_owned()),
        Just("Content-Length".to_owned()),
        Just("Content-Type".to_owned()),
        Just("Accept".to_owned()),
        "[A-Za-z-]{0,12}",
    ];
    let value = prop_oneof![
        Just("bytes=0-10".to_owned()),
        Just("0-10".to_owned()),
        Just(OCI_MANIFEST.to_owned()),
        "[0-9]{1,22}",
        "(bytes=)?[0-9]{0,20}-[0-9]{0,20}",
        "[ -~]{0,20}",
        "\\PC{0,8}",
    ];
    (name, value)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(600))]

    /// Any method, target, headers and body get a response with a status the registry means to send, a
    /// `Content-Length` that is the body's length, and, when it is a refusal with a body, the spec's error document.
    #[test]
    fn nothing_a_client_sends_makes_it_panic(
        requests in prop::collection::vec(
            (method(), prop::collection::vec(piece(), 0..7), prop::collection::vec(header(), 0..4), prop::collection::vec(any::<u8>(), 0..300)),
            1..8,
        )
    ) {
        let w = World::new();
        w.push_image("r", "v1", 1);
        for (method, pieces, headers, bytes) in requests {
            let target = pieces.concat();
            let headers: Vec<(&str, &str)> = headers.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
            let reply = w.send(&method, &target, &headers, &bytes);
            prop_assert!(STATUSES.contains(&reply.status), "{} {:?} gave {}", method, target, reply.status);
            if reply.status >= 400 && method != "HEAD" {
                let code = reply.code();
                prop_assert!(code.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'), "{}", code);
            }
        }
        for (digest, _) in w.reg.blobs().list().unwrap() {
            prop_assert!(w.reg.blobs().verify(&digest).unwrap());
        }
    }

    /// Entirely arbitrary strings, for the paths the pieces above cannot spell.
    #[test]
    fn arbitrary_text_never_panics(method in "\\PC{0,8}", target in "\\PC{0,200}", name in "\\PC{0,20}", value in "\\PC{0,200}", bytes in prop::collection::vec(any::<u8>(), 0..500)) {
        let w = World::new();
        let reply = w.send(&method, &target, &[(&name, &value)], &bytes);
        prop_assert!(STATUSES.contains(&reply.status));
        let reply = w.send("PUT", &format!("/v2/r/manifests/{target}"), &[(&name, &value)], &bytes);
        prop_assert!(STATUSES.contains(&reply.status));
    }
}

/// A JSON value of any shape, to put where a manifest does not expect one.
fn any_json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        "\\PC{0,10}".prop_map(Value::from)
    ];
    leaf.prop_recursive(3, 12, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::btree_map("[a-zA-Z]{0,6}", inner, 0..4).prop_map(|m| json!(m)),
        ]
    })
}

/// A manifest that is sometimes right and sometimes wrong in one of many ways, as text with its own spacing.
fn manifest() -> impl Strategy<Value = (Vec<u8>, Option<&'static str>)> {
    let fields = (
        prop::option::of(prop_oneof![
            Just(OCI_MANIFEST),
            Just(OCI_INDEX),
            Just("text/plain")
        ]),
        prop::collection::vec(0..4u8, 0..4),
        prop::collection::btree_map("[a-z.]{1,8}", "\\PC{0,12}", 0..3),
        prop::option::of(0..4u8),
        prop::collection::btree_map(
            prop_oneof![
                Just("schemaVersion".to_owned()),
                Just("config".to_owned()),
                Just("layers".to_owned()),
                Just("subject".to_owned()),
                Just("manifests".to_owned()),
                "[a-zA-Z]{1,8}"
            ],
            any_json(),
            0..2,
        ),
    );
    let content_type = prop::option::of(prop_oneof![
        Just(OCI_MANIFEST),
        Just(OCI_INDEX),
        Just("application/vnd.docker.distribution.manifest.v2+json"),
        Just("application/json")
    ]);
    (fields, any::<bool>(), "[ \\n\\t]{0,3}", content_type).prop_map(|((media_type, layers, annotations, subject, wild), pretty, pad, content_type)| {
        let layers: Vec<Value> = layers.iter().map(|salt| descriptor(support::OCI_LAYER, &body(500, *salt))).collect();
        let mut doc = json!({"schemaVersion": 2, "config": descriptor(support::OCI_CONFIG, b"{}"), "layers": layers});
        if let Some(media_type) = media_type {
            doc["mediaType"] = json!(media_type);
        }
        if !annotations.is_empty() {
            doc["annotations"] = json!(annotations);
        }
        if let Some(salt) = subject {
            doc["subject"] = descriptor(OCI_MANIFEST, &body(9, salt));
        }
        for (key, value) in wild {
            doc[key] = value;
        }
        let text = if pretty { serde_json::to_string_pretty(&doc) } else { serde_json::to_string(&doc) }.unwrap();
        (format!("{pad}{text}{pad}").into_bytes(), content_type)
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    /// Whatever manifest the registry accepts, it serves back byte for byte by tag and by digest, with the media type
    /// it was pushed as, and still does after a restart. Whatever it refuses leaves no tag.
    #[test]
    fn an_accepted_manifest_reads_back_exactly((bytes, content_type) in manifest(), tag in "[a-zA-Z0-9_][a-zA-Z0-9._-]{0,20}") {
        let w = World::new();
        w.push_blob("r", b"{}", usize::MAX);
        for salt in 0..3u8 {
            w.push_blob("r", &body(500, salt), usize::MAX);
        }
        let headers: Vec<(&str, &str)> = content_type.iter().map(|c| ("Content-Type", *c)).collect();
        let put = w.send("PUT", &format!("/v2/r/manifests/{tag}"), &headers, &bytes);
        if put.status != 201 {
            prop_assert_eq!(put.status, 400, "{:?}", put);
            prop_assert!(w.tags("r").is_empty());
            return Ok(());
        }
        let digest = Digest::of(&bytes);
        prop_assert_eq!(put.header("Docker-Content-Digest"), digest.to_string());
        for w in [&w, &w.restarted()] {
            let mut types = Vec::new();
            for reference in [tag.clone(), digest.to_string()] {
                let got = w.get(&format!("/v2/r/manifests/{reference}"));
                prop_assert_eq!(got.status, 200);
                prop_assert_eq!(&got.body, &bytes);
                prop_assert_eq!(got.header("Docker-Content-Digest"), digest.to_string());
                types.push(got.header("Content-Type").to_owned());
            }
            if let Some(content_type) = content_type {
                prop_assert_eq!(&types, &[content_type.to_owned(), content_type.to_owned()]);
            }
            prop_assert_eq!(w.tags("r"), [tag.clone()]);
        }
    }
}

/// The property above must not pass by refusing everything.
#[test]
fn the_manifest_generator_makes_both_kinds() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    let mut runner = TestRunner::deterministic();
    let (mut accepted, mut refused) = (0, 0);
    for _ in 0..300 {
        let (bytes, content_type) = manifest().new_tree(&mut runner).unwrap().current();
        let w = World::new();
        w.push_blob("r", b"{}", usize::MAX);
        for salt in 0..3u8 {
            w.push_blob("r", &body(500, salt), usize::MAX);
        }
        let headers: Vec<(&str, &str)> =
            content_type.iter().map(|c| ("Content-Type", *c)).collect();
        match w.send("PUT", "/v2/r/manifests/t", &headers, &bytes).status {
            201 => accepted += 1,
            _ => refused += 1,
        }
    }
    assert!(
        accepted >= 20 && refused >= 20,
        "{accepted} accepted, {refused} refused"
    );
}
