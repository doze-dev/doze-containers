//! Registries that ask who is calling: a pull with the login a client sent, the check `docker login` asks for,
//! and each refusal in words. Against `doze-oci-registry` behind its test guard, with no socket.

use std::sync::Arc;

use doze_dockerapi::body::RegistryAuth;
use doze_fs::sim::SimFs;
use doze_oci::{Error, HttpResponse};
use doze_oci_registry::testauth::{REFRESH_PREFIX, Scheme};

use crate::engine::Engine;
use crate::engine::needs::PULL_FAILED;
use crate::remote::{Refusal, Session, Wire, WireRequest, is_loopback, registry_origin};
use crate::testkit::guarded::{Guarded, HOST, USER};
use crate::testkit::{World, config, engine};

const PRIVATE: &str = "guarded.test/team/app:1";
const OPEN: &str = "guarded.test/open/app:1";
const PASSWORD: &str = "correct horse";

fn ana(password: &str) -> RegistryAuth {
    RegistryAuth::Basic {
        username: USER.into(),
        password: password.into(),
    }
}

fn up(scheme: Scheme) -> (Guarded, Arc<Engine<SimFs>>) {
    let guarded = Guarded::new(scheme, PASSWORD);
    let engine = engine(&SimFs::new(), &Arc::new(World::default()), config());
    engine.set_wire(Box::new(guarded.clone()));
    (guarded, engine)
}

fn refused(engine: &Engine<SimFs>, reference: &str, login: &RegistryAuth) -> (String, String) {
    let fault = engine
        .pull_as(reference, None, login, &mut |_| {})
        .unwrap_err();
    (fault.message, fault.hint.unwrap_or_default())
}

#[test]
fn a_public_image_is_pulled_as_nobody_with_one_token_for_the_whole_pull() {
    let (guarded, engine) = up(Scheme::Bearer);
    engine.pull(OPEN, None, &mut |_| {}).unwrap();
    let asked = guarded.asked();
    assert_eq!(
        asked[..3],
        [
            "GET /v2/open/app/manifests/1 -> 401",
            "GET /token -> 200",
            "GET /v2/open/app/manifests/1 -> 200 +auth",
        ],
        "{asked:#?}"
    );
    assert!(
        asked[3..].iter().all(|line| line.ends_with("-> 200 +auth")),
        "{asked:#?}"
    );
    assert_eq!(guarded.auth.stats().token_requests, 1);
    assert!(engine.needs().is_empty());
}

#[test]
fn a_private_image_wants_a_login_and_says_so_in_the_notice() {
    for scheme in [Scheme::Bearer, Scheme::Basic] {
        let (_, engine) = up(scheme);
        let (message, hint) = refused(&engine, PRIVATE, &RegistryAuth::Anonymous);
        assert_eq!(
            message,
            "guarded.test wants a login, or has no such repository"
        );
        assert_eq!(
            hint,
            format!(
                "check the name; if it needs a login, run `docker login guarded.test`, then `docker pull {PRIVATE}`"
            )
        );
        let kept = engine.needs();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].kind, PULL_FAILED);
        assert_eq!(
            kept[0].fault.message,
            format!("Pulling {PRIVATE} failed: {message}")
        );
        assert_eq!(kept[0].fault.hint.as_deref(), Some(hint.as_str()));
        assert_eq!(kept[0].details["refusal"], "wants-login");
        assert_eq!(kept[0].details["wants_login"], "true");
        // the login takes it back
        engine
            .pull_as(PRIVATE, None, &ana(PASSWORD), &mut |_| {})
            .unwrap();
        assert!(engine.needs().is_empty());
    }
}

#[test]
fn a_wrong_password_and_a_login_without_access_are_told_apart() {
    for scheme in [Scheme::Bearer, Scheme::Basic] {
        let (_, engine) = up(scheme);
        let (message, hint) = refused(&engine, PRIVATE, &ana("not it"));
        assert_eq!(
            message,
            "guarded.test refused the login: wrong user name, password or token"
        );
        assert!(hint.starts_with("run `docker login guarded.test` again"));
        assert_eq!(engine.needs()[0].details["refusal"], "wrong-login");
        let bo = RegistryAuth::Basic {
            username: "bo".into(),
            password: "pw".into(),
        };
        let (message, _) = refused(&engine, PRIVATE, &bo);
        assert_eq!(
            message,
            "this login has no access to it at guarded.test, or there is no such repository"
        );
        assert_eq!(engine.needs()[0].details["refusal"], "no-access");
    }
}

#[test]
fn a_login_is_checked_and_an_identity_token_is_passed_on_and_pulls() {
    let (guarded, engine) = up(Scheme::Bearer);
    let check = |login| Session::new(engine.wire(), HOST, login).check();
    let identity = check(ana(PASSWORD)).unwrap().unwrap();
    assert!(identity.starts_with(REFRESH_PREFIX));
    assert_eq!(
        guarded.asked(),
        [
            "GET /v2/ -> 401",
            "GET /token -> 200 +auth",
            "GET /v2/ -> 200 +auth"
        ]
    );
    let wrong = check(ana("not it")).unwrap_err();
    assert!(wrong.message.contains("refused the login"), "{wrong:?}");
    guarded.asked();
    // the identity token is exchanged with the OAuth form, and pulls
    let login = RegistryAuth::IdentityToken(identity);
    engine.pull_as(PRIVATE, None, &login, &mut |_| {}).unwrap();
    assert!(guarded.asked().contains(&"POST /token -> 200".to_owned()));
    let made_up = RegistryAuth::IdentityToken("not-a-token".into());
    let (message, _) = refused(&engine, "guarded.test/team/app:2", &made_up);
    assert!(message.contains("refused the login"), "{message}");
    // a Basic registry checks the password itself and has no identity token to give
    let (_, engine) = up(Scheme::Basic);
    let check = |login| Session::new(engine.wire(), HOST, login).check();
    assert_eq!(check(ana(PASSWORD)).unwrap(), None);
    assert!(check(ana("not it")).is_err());
    let unusable = check(RegistryAuth::IdentityToken("t".into())).unwrap_err();
    assert!(
        unusable
            .message
            .ends_with("it wants a user name and a password, and this login is a token"),
        "{unusable:?}"
    );
}

#[test]
fn a_registry_token_is_sent_as_it_is() {
    let (guarded, engine) = up(Scheme::Bearer);
    // a token for the repository, got the way a person would get one
    let session = Session::new(engine.wire(), HOST, ana(PASSWORD));
    let url = format!("{}/v2/team/app/manifests/1", Guarded::origin());
    assert_eq!(session.send("GET", &url, &[], None).unwrap().status, 200);
    let token = format!("doze-test-token-{}", guarded.auth.stats().issued);
    let before = guarded.auth.stats().token_requests;
    let login = RegistryAuth::RegistryToken(token);
    engine.pull_as(PRIVATE, None, &login, &mut |_| {}).unwrap();
    assert_eq!(
        guarded.auth.stats().token_requests,
        before,
        "no token is asked for"
    );
    let stale = RegistryAuth::RegistryToken("stale".into());
    let (message, _) = refused(&engine, "guarded.test/team/app:2", &stale);
    assert!(message.contains("refused the login"), "{message}");
}

#[test]
fn an_expired_token_is_renewed_once_and_nothing_goes_to_another_origin() {
    let (guarded, engine) = up(Scheme::Bearer);
    let session = Session::new(engine.wire(), HOST, ana(PASSWORD));
    let url = format!("{}/v2/team/app/manifests/1", Guarded::origin());
    assert_eq!(session.send("GET", &url, &[], None).unwrap().status, 200);
    assert_eq!(session.send("GET", &url, &[], None).unwrap().status, 200);
    assert_eq!(
        guarded.auth.stats().token_requests,
        1,
        "the token is kept for its scope"
    );
    guarded.auth.expire_tokens();
    guarded.asked();
    assert_eq!(session.send("GET", &url, &[], None).unwrap().status, 200);
    assert_eq!(
        guarded.asked(),
        [
            "GET /v2/team/app/manifests/1 -> 401 +auth",
            "GET /token -> 200 +auth",
            "GET /v2/team/app/manifests/1 -> 200 +auth",
        ]
    );
    // where a registry redirects a download gets no Authorization
    let _ = session.send("GET", "https://cdn.test/blob?sig=1", &[], None);
    assert_eq!(
        guarded.asked(),
        ["GET https://cdn.test/blob?sig=1 -> elsewhere"]
    );
}

#[test]
fn a_limit_is_told_with_the_registrys_retry_after_and_nothing_is_tried_again() {
    let (guarded, engine) = up(Scheme::Basic);
    guarded.auth.limit_after(0, Some(30));
    let (message, hint) = refused(&engine, OPEN, &RegistryAuth::Anonymous);
    assert_eq!(
        message,
        "guarded.test is limiting requests and says to try again in 30 s"
    );
    assert!(hint.starts_with("nothing was tried again"));
    assert_eq!(guarded.asked().len(), 1, "one request, no second try");
    let kept = engine.needs();
    assert_eq!(kept[0].details["refusal"], "rate-limited");
    assert_eq!(kept[0].details["retry_after_secs"], "30");
    guarded.auth.limit_after(0, None);
    let (message, _) = refused(&engine, OPEN, &RegistryAuth::Anonymous);
    assert_eq!(
        message,
        "guarded.test is limiting requests and did not say when to try again"
    );
    assert!(!engine.needs()[0].details.contains_key("retry_after_secs"));
    guarded.auth.unlimit();
    engine.pull(OPEN, None, &mut |_| {}).unwrap();
    assert!(engine.needs().is_empty());
}

/// A registry whose challenge sends logins to a token service over plain HTTP on another host.
struct PlainRealm;

impl Wire for PlainRealm {
    fn send(&self, request: WireRequest<'_, '_>) -> Result<HttpResponse, Error> {
        assert!(
            request.url.starts_with("https://far.test/"),
            "nothing may be sent to {}",
            request.url
        );
        Ok(HttpResponse {
            status: 401,
            headers: vec![(
                "WWW-Authenticate".into(),
                r#"Bearer realm="http://tokens.far.test/token",service="far""#.into(),
            )],
            body: Box::new(std::io::empty()),
        })
    }
}

#[test]
fn plain_http_is_for_this_machine_only() {
    assert_eq!(registry_origin("localhost:5000"), "http://localhost:5000");
    assert_eq!(registry_origin("127.0.0.1:5000"), "http://127.0.0.1:5000");
    assert_eq!(registry_origin("[::1]:5000"), "http://[::1]:5000");
    assert_eq!(
        registry_origin("192.168.1.5:5000"),
        "https://192.168.1.5:5000"
    );
    assert_eq!(
        registry_origin("registry.internal"),
        "https://registry.internal"
    );
    assert!(!is_loopback("localhost.example.com"));
    // a login is not sent to a token service over plain HTTP on another host
    let session = Session::new(&PlainRealm, "far.test", ana(PASSWORD));
    let error = session
        .send("GET", "https://far.test/v2/a/manifests/1", &[], None)
        .unwrap_err();
    assert_eq!(
        session.failure(&error).1,
        Some(Refusal::Unusable(
            "its token service is not reached over HTTPS".into()
        ))
    );
    // a registry that does not speak HTTPS is told what the engine speaks
    let (_, engine) = up(Scheme::Basic);
    let fault = engine
        .pull("192.168.1.5:5000/app:1", None, &mut |_| {})
        .unwrap_err();
    assert!(
        fault
            .hint
            .unwrap_or_default()
            .starts_with("the engine speaks HTTPS to every registry but"),
        "{}",
        fault.message
    );
}
