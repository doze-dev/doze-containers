//! The test guard (`testauth`): what a registry that asks answers, so that a client's authentication is checked
//! against the conversation real registries hold.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines
)]

mod support;

use std::io::Read;

use doze_oci_registry::testauth::{
    Account, REFRESH_PREFIX, SERVICE, Scheme, TOKEN_PREFIX, TestAuth,
};
use doze_oci_registry::{Headers, Method, Request};
use serde_json::Value;
use support::World;

const ORIGIN: &str = "https://registry.test";
/// `ana:s3cret`.
const ANA: &str = "Basic YW5hOnMzY3JldA==";
/// `ana:wrong`.
const WRONG: &str = "Basic YW5hOndyb25n";
/// `bo:pw`: an account with no rights.
const BO: &str = "Basic Ym86cHc=";

struct Reply {
    status: u16,
    headers: Headers,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
    fn challenge(&self) -> &str {
        self.headers.get("WWW-Authenticate").unwrap()
    }
}

fn guard(scheme: Scheme) -> TestAuth {
    TestAuth::new(scheme)
        .account(Account {
            username: "ana".into(),
            password: "s3cret".into(),
            pull: vec!["team/app".into()],
            push: vec!["team/own".into()],
        })
        .account(Account {
            username: "bo".into(),
            password: "pw".into(),
            pull: vec![],
            push: vec![],
        })
        .public("open/app")
}

fn send(
    world: &World,
    auth: &TestAuth,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Reply {
    let mut request = Request::new(Method::parse(method), target).body(body);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let response = auth.handle(&world.reg, ORIGIN, request);
    let length: u64 = response.header("Content-Length").unwrap().parse().unwrap();
    let mut out = Vec::new();
    response.body.into_reader().read_to_end(&mut out).unwrap();
    if method != "HEAD" {
        assert_eq!(length, out.len() as u64);
    }
    Reply {
        status: response.status,
        headers: response.headers,
        body: out,
    }
}

fn token(world: &World, auth: &TestAuth, target: &str, basic: Option<&str>) -> Reply {
    let headers: Vec<(&str, &str)> = basic.map(|b| ("Authorization", b)).into_iter().collect();
    send(world, auth, "GET", target, &headers, b"")
}

#[test]
fn basic_asks_takes_the_right_password_and_denies_what_an_account_may_not() {
    let world = World::new();
    world.push_image("team/app", "1", 1);
    world.push_image("open/app", "1", 2);
    let auth = guard(Scheme::Basic);
    let private = "/v2/team/app/manifests/1";
    let asked = send(&world, &auth, "GET", private, &[], b"");
    assert_eq!(asked.status, 401);
    assert_eq!(asked.challenge(), format!("Basic realm=\"{SERVICE}\""));
    assert_eq!(asked.json()["errors"][0]["code"], "UNAUTHORIZED");
    let wrong = send(
        &world,
        &auth,
        "GET",
        private,
        &[("Authorization", WRONG)],
        b"",
    );
    assert_eq!(wrong.status, 401);
    let right = send(
        &world,
        &auth,
        "GET",
        private,
        &[("Authorization", ANA)],
        b"",
    );
    assert_eq!(right.status, 200);
    let denied = send(&world, &auth, "GET", private, &[("Authorization", BO)], b"");
    assert_eq!(denied.status, 403);
    assert_eq!(denied.json()["errors"][0]["code"], "DENIED");
    // pull does not give push
    let upload = "/v2/team/app/blobs/uploads/";
    let push = send(
        &world,
        &auth,
        "POST",
        upload,
        &[("Authorization", ANA)],
        b"",
    );
    assert_eq!(push.status, 403);
    let own = "/v2/team/own/blobs/uploads/";
    let push = send(&world, &auth, "POST", own, &[("Authorization", ANA)], b"");
    assert_eq!(push.status, 202);
    // a public repository is pulled by anybody, and `/v2/` wants a login
    let open = send(&world, &auth, "GET", "/v2/open/app/manifests/1", &[], b"");
    assert_eq!(open.status, 200);
    assert_eq!(send(&world, &auth, "GET", "/v2/", &[], b"").status, 401);
    let base = send(&world, &auth, "GET", "/v2/", &[("Authorization", BO)], b"");
    assert_eq!(base.status, 200);
    let head = send(&world, &auth, "HEAD", private, &[], b"");
    assert_eq!((head.status, head.body.len()), (401, 0));
}

#[test]
fn bearer_challenges_with_the_scope_and_a_token_carries_what_its_account_may() {
    let world = World::new();
    world.push_image("team/app", "1", 1);
    world.push_image("open/app", "1", 2);
    let auth = guard(Scheme::Bearer);
    let private = "/v2/team/app/manifests/1";
    let asked = send(&world, &auth, "GET", private, &[], b"");
    assert_eq!(asked.status, 401);
    assert_eq!(
        asked.challenge(),
        format!(
            "Bearer realm=\"{ORIGIN}/token\",service=\"{SERVICE}\",scope=\"repository:team/app:pull\""
        )
    );
    let url = "/token?service=doze-test-registry&scope=repository%3Ateam%2Fapp%3Apull";
    // nobody gets a token, but one that opens nothing private
    let anonymous = token(&world, &auth, url, None);
    assert_eq!(anonymous.status, 200);
    let nobody = anonymous.json()["token"].as_str().unwrap().to_owned();
    assert!(nobody.starts_with(TOKEN_PREFIX));
    let bearer = format!("Bearer {nobody}");
    let again = send(
        &world,
        &auth,
        "GET",
        private,
        &[("Authorization", &bearer)],
        b"",
    );
    assert_eq!(again.status, 401);
    assert!(again.challenge().ends_with(",error=\"insufficient_scope\""));
    // a wrong password is refused at the token endpoint
    let wrong = token(&world, &auth, url, Some(WRONG));
    assert_eq!(wrong.status, 401);
    assert_eq!(
        wrong.json()["errors"][0]["message"],
        "incorrect username or password"
    );
    // the right one opens the repository, and only it
    let granted = token(&world, &auth, url, Some(ANA)).json();
    assert_eq!(granted["expires_in"], 300);
    assert_eq!(granted["token"], granted["access_token"]);
    assert!(granted.get("refresh_token").is_none());
    let bearer = format!("Bearer {}", granted["token"].as_str().unwrap());
    let got = send(
        &world,
        &auth,
        "GET",
        private,
        &[("Authorization", &bearer)],
        b"",
    );
    assert_eq!(got.status, 200);
    let other = send(
        &world,
        &auth,
        "GET",
        "/v2/open/app/manifests/1",
        &[("Authorization", &bearer)],
        b"",
    );
    assert_eq!(other.status, 401, "a token is for its scope");
    // an expired token is asked for again
    auth.expire_tokens();
    let late = send(
        &world,
        &auth,
        "GET",
        private,
        &[("Authorization", &bearer)],
        b"",
    );
    assert_eq!(late.status, 401);
    assert!(!late.challenge().contains("insufficient_scope"));
    assert_eq!(auth.stats().token_requests, 3);
}

#[test]
fn push_scopes_mounts_and_the_oauth_form() {
    let world = World::new();
    world.push_image("team/app", "1", 1);
    let auth = guard(Scheme::Bearer);
    let upload = &format!(
        "/v2/team/own/blobs/uploads/?mount=sha256:{}&from=team/app",
        "a".repeat(64)
    );
    let asked = send(&world, &auth, "POST", upload, &[], b"");
    assert!(
        asked
            .challenge()
            .ends_with("scope=\"repository:team/own:pull,push repository:team/app:pull\"")
    );
    // a login: no scope, a refresh token asked for
    let login = token(
        &world,
        &auth,
        "/token?service=x&offline_token=true",
        Some(ANA),
    )
    .json();
    let refresh = login["refresh_token"].as_str().unwrap().to_owned();
    assert!(refresh.starts_with(REFRESH_PREFIX));
    let base = format!("Bearer {}", login["token"].as_str().unwrap());
    let ok = send(
        &world,
        &auth,
        "GET",
        "/v2/",
        &[("Authorization", &base)],
        b"",
    );
    assert_eq!(ok.status, 200);
    // the refresh token buys an access token for both scopes, in one form
    let form = format!(
        "grant_type=refresh_token&refresh_token={refresh}&service=x&client_id=t&scope=repository%3Ateam%2Fown%3Apull%2Cpush+repository%3Ateam%2Fapp%3Apull"
    );
    let bought = send(&world, &auth, "POST", "/token", &[], form.as_bytes());
    assert_eq!(bought.status, 200);
    let bought = bought.json();
    assert!(bought.get("token").is_none(), "OAuth names it access_token");
    let bearer = format!("Bearer {}", bought["access_token"].as_str().unwrap());
    let started = send(
        &world,
        &auth,
        "POST",
        upload,
        &[("Authorization", &bearer)],
        b"",
    );
    assert_eq!(started.status, 202);
    // push asked of a repository the account may only pull is granted as pull
    let form =
        "grant_type=password&username=ana&password=s3cret&scope=repository:team/app:pull,push";
    let less = send(&world, &auth, "POST", "/token", &[], form.as_bytes()).json();
    let bearer = format!("Bearer {}", less["access_token"].as_str().unwrap());
    let app = "/v2/team/app/blobs/uploads/";
    let refused = send(
        &world,
        &auth,
        "POST",
        app,
        &[("Authorization", &bearer)],
        b"",
    );
    assert_eq!(refused.status, 401);
    let pulled = send(
        &world,
        &auth,
        "GET",
        "/v2/team/app/manifests/1",
        &[("Authorization", &bearer)],
        b"",
    );
    assert_eq!(pulled.status, 200);
    let bad = send(
        &world,
        &auth,
        "POST",
        "/token",
        &[],
        b"grant_type=refresh_token&refresh_token=no",
    );
    assert_eq!(bad.status, 401);
}

#[test]
fn the_limit_answers_429_with_and_without_retry_after() {
    let world = World::new();
    world.push_image("open/app", "1", 2);
    let auth = guard(Scheme::Basic);
    let open = "/v2/open/app/manifests/1";
    auth.limit_after(1, Some(7));
    assert_eq!(send(&world, &auth, "GET", open, &[], b"").status, 200);
    let limited = send(&world, &auth, "GET", open, &[], b"");
    assert_eq!(limited.status, 429);
    assert_eq!(limited.headers.get("Retry-After"), Some("7"));
    assert_eq!(limited.json()["errors"][0]["code"], "TOOMANYREQUESTS");
    auth.limit_after(0, None);
    let limited = send(&world, &auth, "GET", open, &[], b"");
    assert_eq!(
        (limited.status, limited.headers.get("Retry-After")),
        (429, None)
    );
    auth.unlimit();
    assert_eq!(send(&world, &auth, "GET", open, &[], b"").status, 200);
    let stats = auth.stats();
    assert_eq!((stats.limited, stats.passed), (2, 2));
}
