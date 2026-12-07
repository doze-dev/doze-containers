//! No login leaves the engine but to its registry: not into the daemon's log, an event, a notice, an inspect or
//! the text of an error.
//!
//! The daemon's log is its standard error, so the proof needs a process whose standard error can be read whole.
//! [`nothing_of_a_login_is_logged_told_or_shown`] runs this test binary again for [`scenario`] alone, uncaptured,
//! and reads everything that process wrote: its standard error is the log, and on its standard output the
//! scenario prints every answer a client got, every event frame of both protocols, every notice, and the lists
//! and inspects. The parent then looks for the planted password, the tokens the registry handed out, and every
//! header that carried them. Every way a login arrives is walked: Basic, Bearer with a password, an identity
//! token, a registry token, a login that fails, a limit (429), headers and bodies that do not parse, and a push.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use doze_dockerapi::body::{AuthConfig, encode_registry_auth};
use doze_fs::sim::SimFs;
use doze_oci_registry::testauth::{REFRESH_PREFIX, Scheme, TOKEN_PREFIX};

use crate::engine::Engine;
use crate::testkit::guarded::{Guarded, HOST, USER};
use crate::testkit::{World, config, engine};

/// The planted password. No part of the engine may write it anywhere.
const PASSWORD: &str = "pw-PLANTED-7f3a9c51";
/// A wrong password, as secret as the right one: a typo is one letter from it.
const WRONG: &str = "pw-PLANTED-wrong-22e1";
/// A token nobody issued, sent as an identity token and as a registry token.
const MADE_UP: &str = "tok-PLANTED-made-up-9b";
const CHILD: &str = "DOZE_SECRETS_SCENARIO";
const PRIVATE: &str = "fromImage=guarded.test%2Fteam%2Fapp&tag=1";
const NAME: &str = "guarded.test/team/app:1";

fn listening(engine: &Arc<Engine<SimFs>>, name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dzsec-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("engine.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let engine = Arc::clone(engine);
    std::thread::spawn(move || crate::serve::accept(&engine, &listener));
    path
}

/// One Docker API request; the whole answer as text.
fn http(socket: &Path, method: &str, target: &str, auth: Option<&str>, body: &str) -> String {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let mut head = format!(
        "{method} {target} HTTP/1.1\r\nHost: docker\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if !body.is_empty() {
        head.push_str("Content-Type: application/json\r\n");
    }
    if let Some(auth) = auth {
        head.push_str(&format!("X-Registry-Auth: {auth}\r\n"));
    }
    stream
        .write_all(format!("{head}\r\n{body}").as_bytes())
        .unwrap();
    let mut out = Vec::new();
    let _ = stream.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

/// Every event frame the control protocol has kept, as it sends them.
fn control_events(socket: &Path) -> String {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(700)))
        .unwrap();
    stream
        .write_all(b"{\"hello\":{\"proto\":1,\"client\":\"test\"}}\n{\"id\":1,\"op\":\"events\",\"since\":0}\n{\"id\":2,\"op\":\"engine.status\"}\n")
        .unwrap();
    let mut out = String::new();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    while reader.read_line(&mut line).is_ok_and(|n| n > 0) {
        out.push_str(&line);
        line.clear();
    }
    out
}

fn header(config: &AuthConfig) -> String {
    encode_registry_auth(config)
}

fn password(password: &str) -> AuthConfig {
    AuthConfig {
        username: USER.into(),
        password: password.into(),
        serveraddress: HOST.into(),
        ..AuthConfig::default()
    }
}

/// Every header value the scenario sends: none of them may come back out either.
fn headers() -> Vec<String> {
    let token = |identity: &str, registry: &str| AuthConfig {
        identitytoken: identity.into(),
        registrytoken: registry.into(),
        serveraddress: HOST.into(),
        ..AuthConfig::default()
    };
    vec![
        header(&password(PASSWORD)),
        header(&password(WRONG)),
        header(&token(MADE_UP, "")),
        header(&token("", MADE_UP)),
    ]
}

fn show(what: &str, text: &str) {
    println!("=== {what}\n{text}");
}

/// Everything a client can read back of what the engine remembers.
fn everything_kept(engine: &Arc<Engine<SimFs>>, socket: &Path) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let events = format!("/events?since=0&until={}", now + 1);
    show("docker events", &http(socket, "GET", &events, None, ""));
    show("control events and status", &control_events(socket));
    for need in engine.needs() {
        show("notice", &serde_json::to_string(&need.view()).unwrap());
        show("notice, debug", &format!("{need:?}"));
    }
    show("images", &http(socket, "GET", "/images/json", None, ""));
    let inspect = "/images/guarded.test%2Fteam%2Fapp:1/json";
    show("image inspect", &http(socket, "GET", inspect, None, ""));
    show("info", &http(socket, "GET", "/info", None, ""));
    show("engine view", &format!("{:?}", engine.engine_view()));
}

fn pulls(socket: &Path, what: &str, auth: Option<&str>) {
    let target = format!("/images/create?{PRIVATE}");
    show(what, &http(socket, "POST", &target, auth, ""));
    // gone again, so that the next pull asks the registry
    let _ = http(
        socket,
        "DELETE",
        "/images/guarded.test%2Fteam%2Fapp:1",
        None,
        "",
    );
}

fn walk(scheme: Scheme, name: &str) {
    let guarded = Guarded::new(scheme, PASSWORD);
    let engine = engine(&SimFs::new(), &Arc::new(World::default()), config());
    engine.set_wire(Box::new(guarded.clone()));
    let socket = listening(&engine, name);
    let body = |config: &AuthConfig| serde_json::to_string(config).unwrap();
    // docker login: right, wrong, a token nobody issued, a body that does not parse
    let login = http(&socket, "POST", "/auth", None, &body(&password(PASSWORD)));
    let mut identity = String::new();
    let login = match login.split_once("\"IdentityToken\":\"") {
        Some((before, rest)) => {
            let (token, after) = rest.split_once('"').unwrap();
            identity = token.to_owned();
            // the one place a token is handed to the client, by Docker's own contract: checked, then left out
            format!(
                "{before}\"IdentityToken\":\"<{} bytes, for the client>{after}",
                token.len()
            )
        }
        None => login,
    };
    assert_eq!(
        identity.starts_with(REFRESH_PREFIX),
        scheme == Scheme::Bearer
    );
    show("login", &login);
    show(
        "login, wrong password",
        &http(&socket, "POST", "/auth", None, &body(&password(WRONG))),
    );
    let unparsed =
        format!(r#"{{"username":"{USER}","password":["{PASSWORD}"],"serveraddress":"{HOST}"}}"#);
    show(
        "login, a body that does not parse",
        &http(&socket, "POST", "/auth", None, &unparsed),
    );
    pull_walk(&guarded, &engine, &socket, &identity);
}

/// docker pull with every kind of login, then the ones that fail, then what the engine kept.
fn pull_walk(guarded: &Guarded, engine: &Arc<Engine<SimFs>>, socket: &Path, identity: &str) {
    let sent = headers();
    let bearer = !identity.is_empty();
    // docker pull: every kind of login, then the ones that fail
    pulls(socket, "pull, the password", Some(&sent[0]));
    if bearer {
        let with_identity = header(&AuthConfig {
            identitytoken: identity.to_owned(),
            serveraddress: HOST.into(),
            ..AuthConfig::default()
        });
        pulls(socket, "pull, the identity token", Some(&with_identity));
        let issued = guarded.auth.stats().issued;
        let with_token = header(&AuthConfig {
            registrytoken: format!("{TOKEN_PREFIX}{issued}"),
            serveraddress: HOST.into(),
            ..AuthConfig::default()
        });
        pulls(socket, "pull, a registry token", Some(&with_token));
    }
    pulls(socket, "pull, a wrong password", Some(&sent[1]));
    pulls(
        socket,
        "pull, an identity token nobody issued",
        Some(&sent[2]),
    );
    pulls(
        socket,
        "pull, a registry token nobody issued",
        Some(&sent[3]),
    );
    pulls(socket, "pull, no login", None);
    guarded.auth.limit_after(0, Some(30));
    pulls(socket, "pull, limited", Some(&sent[0]));
    guarded.auth.unlimit();
    // headers that are not a login: JSON of the wrong shape that holds the password (a parser would quote it),
    // and the bare password where base64 is due
    let misshapen = doze_dockerapi::body::RegistryAuth::Basic {
        username: "{\"password\"".into(),
        password: format!("[\"{PASSWORD}\"]}}"),
    };
    let misshapen = misshapen
        .basic_authorization()
        .unwrap()
        .replace("Basic ", "");
    pulls(
        socket,
        "pull, a header of the wrong shape",
        Some(&misshapen),
    );
    pulls(
        socket,
        "pull, a header that is the password",
        Some(PASSWORD),
    );
    // and one that works, left in place for the lists and the inspect
    let target = format!("/images/create?{PRIVATE}");
    show(
        "pull, kept",
        &http(socket, "POST", &target, Some(&sent[0]), ""),
    );
    push_walk(socket, &sent);
    engine
        .pull("guarded.test/team/absent:1", None, &mut |_| {})
        .unwrap_err();
    everything_kept(engine, socket);
}

/// docker push: with the login, with a wrong one, with none.
fn push_walk(socket: &Path, sent: &[String]) {
    let tag = "/images/guarded.test%2Fteam%2Fapp:1/tag?repo=guarded.test%2Fteam%2Fown&tag=2";
    show("tag", &http(socket, "POST", tag, None, ""));
    let push = "/images/guarded.test%2Fteam%2Fown/push?tag=2";
    show(
        "push, the password",
        &http(socket, "POST", push, Some(&sent[0]), ""),
    );
    show(
        "push, a wrong password",
        &http(socket, "POST", push, Some(&sent[1]), ""),
    );
    show("push, no login", &http(socket, "POST", push, None, ""));
}

/// The walk itself. A plain run of the tests passes through: it has work only in the process the test below
/// starts.
#[test]
fn scenario() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    walk(Scheme::Basic, "basic");
    walk(Scheme::Bearer, "bearer");
    println!("=== the walk ended");
}

#[test]
fn nothing_of_a_login_is_logged_told_or_shown() {
    let me = std::env::current_exe().unwrap();
    let ran = std::process::Command::new(me)
        .args([
            "tests::secrets::scenario",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&ran.stdout).into_owned();
    let log = String::from_utf8_lossy(&ran.stderr).into_owned();
    assert!(ran.status.success(), "{said}\n{log}");
    // the walk went where it says: each path answered as it should, and the log was really the log
    for (text, least) in [
        ("=== the walk ended", 1),
        ("Login Succeeded", 2),
        ("Downloaded newer image for guarded.test/team/app:1", 6),
        ("refused the login", 6),
        ("wants a login", 2),
        ("says to try again in 30 s", 2),
        ("invalid X-Registry-Auth header", 2),
        ("the body is not the JSON of a login", 2),
        ("pull-failed", 2),
        ("Mounted from team/app", 2),
        ("2: digest: sha256:", 2),
    ] {
        let found = said.matches(text).count();
        assert!(
            found >= least,
            "{text:?} was said {found} times, not {least}:\n{said}"
        );
    }
    let logged = log.matches(&format!("pull {NAME}: ")).count();
    assert!(logged >= 6, "the daemon's log has {logged} pulls:\n{log}");
    // and nothing of any login is in any of it
    let basic = |password: &str| {
        let auth = doze_dockerapi::body::RegistryAuth::Basic {
            username: USER.into(),
            password: password.into(),
        };
        auth.basic_authorization().unwrap().replace("Basic ", "")
    };
    let mut planted = vec![
        PASSWORD.to_owned(),
        WRONG.to_owned(),
        MADE_UP.to_owned(),
        TOKEN_PREFIX.to_owned(),
        REFRESH_PREFIX.to_owned(),
        basic(PASSWORD),
        basic(WRONG),
        "Bearer ".to_owned(),
        "Basic ".to_owned(),
    ];
    planted.extend(headers());
    for secret in &planted {
        for (name, text) in [
            ("what clients were told", &said),
            ("the daemon's log", &log),
        ] {
            let at = text.find(secret.as_str());
            assert!(
                at.is_none(),
                "{secret:?} is in {name}:\n{}",
                text.get(at.unwrap_or(0).saturating_sub(300)..)
                    .unwrap_or_default()
            );
        }
    }
}
