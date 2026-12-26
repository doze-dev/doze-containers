//! Through the Docker API on a socket, the calls of Docker's specification that the engine does not serve as
//! containers and images: swarm (Docker's own 503 outside a swarm), plugins (an empty list, the rest refused),
//! refusals by name, `/build/cancel`, and `/distribution/{name}/json` asked of a registry. None is `page not found`.

use std::os::unix::net::UnixListener;
use std::sync::Arc;

use doze_dockerapi::body::{AuthConfig, encode_registry_auth};
use doze_fs::sim::SimFs;
use doze_oci::Digest;
use doze_oci_registry::testauth::Scheme;

use super::build_login::http;
use crate::testkit::guarded::{Guarded, USER};
use crate::testkit::registry::image;
use crate::testkit::{World, config, engine};

const PASSWORD: &str = "correct horse";

/// An engine on a socket of its own, its registry the guarded one; the socket's path.
fn serving(tag: &str) -> (Arc<crate::engine::Engine<SimFs>>, std::path::PathBuf) {
    let engine = engine(&SimFs::new(), &Arc::new(World::default()), config());
    engine.set_wire(Box::new(Guarded::new(Scheme::Bearer, PASSWORD)));
    let socket = on_socket(&engine, tag);
    (engine, socket)
}

/// `engine` served on a socket of its own: the socket's path.
pub(super) fn on_socket(
    engine: &Arc<crate::engine::Engine<SimFs>>,
    tag: &str,
) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("dzun-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("engine.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let serving = Arc::clone(engine);
    std::thread::spawn(move || crate::serve::accept(&serving, &listener));
    socket
}

/// The status line's code and the body of an answer.
pub(super) fn split(answer: &str) -> (u16, &str) {
    let code = answer.get(9..12).unwrap_or_default().parse().unwrap_or(0);
    let body = answer.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    (code, body)
}

/// A JSON body, chunked or not.
pub(super) fn json(answer: &str) -> serde_json::Value {
    let body = split(answer).1;
    let start = body.find(['{', '[']).unwrap();
    let end = body.rfind(['}', ']']).unwrap();
    serde_json::from_str(&body[start..=end]).unwrap()
}

/// Docker's words outside a swarm, as they are in a JSON body.
const NOT_A_MANAGER: &str = "This node is not a swarm manager. Use \\\"docker swarm init\\\" or \\\"docker swarm join\\\" to connect this node to swarm and try again.";

/// A call, the status it gets and what its message says.
const CALLS: &[(&str, u16, &str)] = &[
    ("GET /v1.54/swarm", 503, NOT_A_MANAGER),
    ("GET /v1.54/services", 503, NOT_A_MANAGER),
    ("GET /v1.54/nodes/abc", 503, NOT_A_MANAGER),
    ("POST /v1.54/secrets/create", 503, NOT_A_MANAGER),
    ("GET /configs", 503, NOT_A_MANAGER),
    ("GET /v1.54/tasks/abc/logs?stdout=1", 503, NOT_A_MANAGER),
    (
        "POST /v1.54/swarm/leave",
        503,
        "This node is not part of a swarm",
    ),
    (
        "PUT /v1.54/volumes/data?version=1",
        503,
        "volume update only valid for cluster volumes, but swarm is unavailable",
    ),
    (
        "POST /v1.54/swarm/init",
        501,
        "Doze Containers does not do swarm mode",
    ),
    (
        "POST /v1.54/swarm/join",
        501,
        "Doze Containers does not do swarm mode",
    ),
    (
        "POST /v1.54/plugins/pull?remote=vieux/sshfs",
        501,
        "Doze Containers does not do Docker plugins",
    ),
    (
        "GET /v1.54/plugins/vieux/sshfs:latest/json",
        501,
        "does not do Docker plugins",
    ),
    (
        "GET /v1.54/images/search?term=nginx",
        501,
        "Doze Containers does not search for images",
    ),
    (
        "GET /v1.54/containers/web/attach/ws?stream=1",
        501,
        "does not attach over a WebSocket",
    ),
    (
        "POST /v1.54/containers/web/checkpoints",
        501,
        "does not checkpoint containers",
    ),
    ("POST /v1.54/build/cancel", 400, "build ID not provided"),
];

#[test]
fn swarm_plugins_and_refusals_answer_as_docker_or_by_name_never_page_not_found() {
    let (_engine, socket) = serving("calls");
    for &(call, status, says) in CALLS {
        let answer = http(&socket, &format!("{call} HTTP/1.1"), b"");
        let (code, body) = split(&answer);
        assert_eq!(code, status, "{call}: {answer}");
        assert!(
            body.starts_with("{\"message\":\"") && body.contains(says),
            "{call}: {answer}"
        );
    }
    let plugins = http(&socket, "GET /v1.54/plugins HTTP/1.1", b"");
    assert_eq!(split(&plugins).0, 200, "{plugins}");
    assert_eq!(json(&plugins), serde_json::json!([]));
    let cancel = http(&socket, "POST /v1.54/build/cancel?id=abc HTTP/1.1", b"");
    assert_eq!(split(&cancel), (200, ""), "{cancel}");
    // an unknown path is still Docker's 404
    let unknown = http(&socket, "GET /v1.54/nothing/here HTTP/1.1", b"");
    assert_eq!(split(&unknown).0, 404);
    assert!(unknown.contains("page not found"), "{unknown}");
}

#[test]
fn distribution_inspect_asks_the_registry_and_pulls_nothing() {
    let (engine, socket) = serving("dist");
    let (manifest, _, _) = image("no");
    let ask = |name: &str, auth: Option<&str>| {
        let head = match auth {
            Some(auth) => {
                format!("GET /v1.54/distribution/{name}/json HTTP/1.1\r\nX-Registry-Auth: {auth}")
            }
            None => format!("GET /v1.54/distribution/{name}/json HTTP/1.1"),
        };
        http(&socket, &head, b"")
    };
    let open = ask("guarded.test/open/app:1", None);
    assert_eq!(split(&open).0, 200, "{open}");
    assert_eq!(
        json(&open),
        serde_json::json!({
            "Descriptor": {
                "mediaType": "application/vnd.oci.image.manifest.v1+json",
                "digest": Digest::of(&manifest).to_string(),
                "size": manifest.len(),
            },
            "Platforms": [{ "architecture": "arm64", "os": "linux" }],
        })
    );
    // by digest too
    let pinned = ask(
        &format!("guarded.test/open/app@{}", Digest::of(&manifest)),
        None,
    );
    assert_eq!(split(&pinned).0, 200, "{pinned}");
    // a private repository wants the login sent with the request, and a bad header is no login (as Docker)
    let private = ask("guarded.test/team/app:1", None);
    assert!(private.contains("wants a login"), "{private}");
    let garbled = ask("guarded.test/team/app:1", Some("%%%"));
    assert!(garbled.contains("wants a login"), "{garbled}");
    let login = encode_registry_auth(&AuthConfig {
        username: USER.into(),
        password: PASSWORD.into(),
        ..AuthConfig::default()
    });
    let allowed = ask("guarded.test/team/app:1", Some(&login));
    assert_eq!(split(&allowed).0, 200, "{allowed}");
    // a tag the registry does not have, a name that is not one, an image id
    let missing = ask("guarded.test/open/app:9", None);
    assert_eq!(split(&missing).0, 404, "{missing}");
    assert!(missing.contains("no such manifest"), "{missing}");
    assert_eq!(split(&ask("Not%20A%20Name", None)).0, 400);
    let id = ask(&"a".repeat(64), None);
    assert!(id.contains("no manifest found for full image ID"), "{id}");
    // nothing was pulled
    assert!(engine.image("guarded.test/open/app:1").is_err());
}

/// `/version` says whose engine this is, and has the word clients tell an engine of Docker's API by: Floci lower-cases the
/// platform's and every component's name and looks for "podman", then for "docker" or "moby".
#[test]
fn version_names_this_engine_and_what_it_is_compatible_with() {
    let (_engine, socket) = serving("version");
    let version = json(&http(&socket, "GET /version HTTP/1.1", b""));
    let platform = version["Platform"]["Name"].as_str().unwrap();
    assert!(platform.starts_with("Doze Containers"), "{platform}");
    let components = version["Components"].as_array().unwrap();
    let names: Vec<String> = components
        .iter()
        .filter_map(|c| c["Name"].as_str())
        .chain([platform])
        .map(str::to_lowercase)
        .collect();
    assert!(names.iter().any(|n| n.contains("docker")), "{names:?}");
    assert!(!names.iter().any(|n| n.contains("podman")), "{names:?}");
}
