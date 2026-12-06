//! `docker push` to a registry that asks for a login: what is mounted, what is sent whole or in parts, and
//! each refusal in words. Against `doze-oci-registry` behind its test guard, with no socket.

use std::sync::Arc;

use doze_dockerapi::body::RegistryAuth;
use doze_fs::sim::SimFs;
use doze_oci_registry::testauth::Scheme;
use doze_oci_registry::{Method, Request};

use crate::config::Config;
use crate::engine::{Engine, PushEvent};
use crate::remote::{Body, Session};
use crate::testkit::guarded::{Guarded, HOST, USER};
use crate::testkit::{World, config, engine};

const PRIVATE: &str = "guarded.test/team/app:1";
const OWN: &str = "guarded.test/team/own:2";
const PASSWORD: &str = "correct horse";

fn ana(password: &str) -> RegistryAuth {
    RegistryAuth::Basic {
        username: USER.into(),
        password: password.into(),
    }
}

/// An engine that pulled the private image and named it for the repository `ana` may push to.
fn up(scheme: Scheme, config: Config) -> (Guarded, Arc<Engine<SimFs>>) {
    let guarded = Guarded::new(scheme, PASSWORD);
    let engine = engine(&SimFs::new(), &Arc::new(World::default()), config);
    engine.set_wire(Box::new(guarded.clone()));
    engine
        .pull_as(PRIVATE, None, &ana(PASSWORD), &mut |_| {})
        .unwrap();
    engine.tag(PRIVATE, OWN).unwrap();
    guarded.asked();
    (guarded, engine)
}

fn pushed(engine: &Engine<SimFs>, name: &str, login: &RegistryAuth) -> Vec<&'static str> {
    let mut steps = Vec::new();
    engine
        .push_as(name, login, &mut |event| {
            steps.push(match event {
                PushEvent::Exists(_) => "exists",
                PushEvent::Mounted(_, _) => "mounted",
                PushEvent::Pushed(_) => "pushed",
                PushEvent::Manifest(_, _) => "manifest",
            });
        })
        .unwrap();
    steps
}

/// Whether the registry now serves the tag (it takes a manifest only when it holds every blob it names).
fn serves(guarded: &Guarded, target: &str) -> bool {
    guarded
        .registry
        .handle(Request::new(Method::Get, target))
        .status
        == 200
}

#[test]
fn a_blob_the_registry_has_elsewhere_is_mounted_and_nothing_is_sent() {
    let (guarded, engine) = up(Scheme::Bearer, config());
    assert_eq!(
        pushed(&engine, OWN, &ana(PASSWORD)),
        ["mounted", "mounted", "manifest"]
    );
    assert!(serves(&guarded, "/v2/team/own/manifests/2"));
    let asked = guarded.asked();
    assert!(
        !asked
            .iter()
            .any(|line| line.starts_with("PUT /v2/team/own/blobs")),
        "{asked:#?}"
    );
    // one token for the push and the read of the other repository, then one for the manifest's scope at most
    assert!(guarded.auth.stats().token_requests <= 4, "{asked:#?}");
    // again: everything is there
    assert_eq!(
        pushed(&engine, OWN, &ana(PASSWORD)),
        ["exists", "exists", "manifest"]
    );
}

#[test]
fn a_blob_the_registry_lacks_is_sent_whole_or_in_parts_when_told_a_size() {
    for scheme in [Scheme::Bearer, Scheme::Basic] {
        for chunk in [None, Some(700)] {
            let mut config = config();
            config.push_chunk_bytes = chunk;
            let (guarded, engine) = up(scheme, config);
            // only the one name: the engine knows of nowhere to mount from
            engine.remove_image(PRIVATE, false).unwrap();
            assert_eq!(
                pushed(&engine, OWN, &ana(PASSWORD)),
                ["pushed", "pushed", "manifest"]
            );
            assert!(serves(&guarded, "/v2/team/own/manifests/2"));
            let asked = guarded.asked();
            let parts = asked.iter().filter(|l| l.starts_with("PATCH ")).count();
            // the layer is 2,048 bytes: three parts of 700 at most; the config is smaller than a part and goes whole
            assert_eq!(parts, if chunk.is_some() { 3 } else { 0 }, "{asked:#?}");
            assert!(asked.iter().all(|l| !l.contains("-> 5")), "{asked:#?}");
        }
    }
}

#[test]
fn a_push_without_the_right_is_refused_in_words_and_sends_no_blob() {
    for scheme in [Scheme::Bearer, Scheme::Basic] {
        let (guarded, engine) = up(scheme, config());
        engine.remove_image(PRIVATE, false).unwrap();
        let refused = |name: &str, login: &RegistryAuth| {
            let fault = engine.push_as(name, login, &mut |_| {}).unwrap_err();
            (fault.message, fault.hint.unwrap_or_default())
        };
        let (message, hint) = refused(OWN, &RegistryAuth::Anonymous);
        assert_eq!(
            message,
            "guarded.test wants a login, or has no such repository"
        );
        assert_eq!(hint, "run `docker login guarded.test`, then try again");
        let (message, _) = refused(OWN, &ana("not it"));
        assert!(message.contains("refused the login"), "{message}");
        // a login that may read a repository and not write it
        engine.tag(OWN, "guarded.test/team/app:9").unwrap();
        let (message, hint) = refused("guarded.test/team/app:9", &ana(PASSWORD));
        assert_eq!(
            message,
            "this login has no access to it at guarded.test, or there is no such repository"
        );
        assert!(hint.contains("write"), "{hint}");
        let asked = guarded.asked();
        assert!(
            !asked.iter().any(|l| l.contains("/blobs/uploads/")
                && (l.starts_with("PUT ") || l.starts_with("PATCH "))),
            "{asked:#?}"
        );
        assert!(!serves(&guarded, "/v2/team/own/manifests/2"));
        assert!(
            engine.needs().is_empty(),
            "a push is told to the client that asked"
        );
    }
}

#[test]
fn a_token_that_expires_before_a_body_is_sent_is_renewed_and_the_body_sent_again() {
    let (guarded, engine) = up(Scheme::Bearer, config());
    let session = Session::new(engine.wire(), HOST, ana(PASSWORD));
    let base = format!("{}/v2/team/own", Guarded::origin());
    let begun = session
        .send("POST", &format!("{base}/blobs/uploads/"), &[], None)
        .unwrap();
    assert_eq!(begun.status, 202);
    let at = format!("{}{}", Guarded::origin(), begun.header("location").unwrap());
    guarded.auth.expire_tokens();
    guarded.asked();
    let bytes = b"a blob sent twice: once to a 401, once for good";
    let url = format!("{at}?digest={}", doze_oci::Digest::of(bytes));
    let done = session
        .send("PUT", &url, &[], Some(Body::Bytes(bytes)))
        .unwrap();
    assert_eq!(done.status, 201);
    let asked = guarded.asked();
    assert_eq!(asked.len(), 3, "{asked:#?}");
    assert!(asked[0].ends_with("-> 401 +auth") && asked[2].ends_with("-> 201 +auth"));
}
