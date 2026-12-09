//! A build whose base image is private (`X-Registry-Config`), and `docker search`, through the Docker API on
//! a socket.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;
use std::time::Duration;

use doze_dockerapi::body::{AuthConfig, encode_registry_config};
use doze_fs::sim::SimFs;
use doze_oci_registry::testauth::Scheme;

use crate::testkit::guarded::{Guarded, HOST, USER};
use crate::testkit::{World, config, engine};

const PASSWORD: &str = "correct horse";

/// One Docker API request with a body of bytes; the whole answer as text.
fn http(socket: &std::path::Path, head: &str, body: &[u8]) -> String {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let head = format!(
        "{head}\r\nHost: docker\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    let mut out = Vec::new();
    let _ = stream.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

fn context() -> Vec<u8> {
    let dockerfile = b"FROM guarded.test/team/app:1\nLABEL built=here\n";
    let mut out = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(dockerfile.len() as u64);
    header.set_mode(0o644);
    header.set_entry_type(tar::EntryType::Regular);
    out.append_data(&mut header, "Dockerfile", &dockerfile[..])
        .unwrap();
    out.into_inner().unwrap()
}

#[test]
fn a_build_pulls_a_private_base_with_the_login_sent_for_its_registry_and_search_is_refused_in_words()
 {
    let guarded = Guarded::new(Scheme::Bearer, PASSWORD);
    let engine = engine(&SimFs::new(), &Arc::new(World::default()), config());
    engine.set_wire(Box::new(guarded.clone()));
    let dir = std::env::temp_dir().join(format!("dzbl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("engine.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let serving = Arc::clone(&engine);
    std::thread::spawn(move || crate::serve::accept(&serving, &listener));

    // no login: the build fails at FROM, and says what the registry wants
    let build = "POST /build?t=built:1 HTTP/1.1\r\nContent-Type: application/x-tar";
    let refused = http(&socket, build, &context());
    assert!(
        refused.contains("guarded.test wants a login, or has no such repository")
            && refused.contains("docker login guarded.test"),
        "{refused}"
    );
    assert!(engine.image("built:1").is_err());
    // the login for another registry is not sent to this one; the one for this registry is
    let login = |host: &str| {
        let config = AuthConfig {
            username: USER.into(),
            password: PASSWORD.into(),
            ..AuthConfig::default()
        };
        encode_registry_config(&BTreeMap::from([(host.to_owned(), config)]))
    };
    let other = format!("{build}\r\nX-Registry-Config: {}", login("other.test"));
    assert!(http(&socket, &other, &context()).contains("wants a login"));
    let ours = format!(
        "{build}\r\nX-Registry-Config: {}",
        login(&format!("https://{HOST}/v1/"))
    );
    let built = http(&socket, &ours, &context());
    assert!(built.contains("Successfully tagged built:1"), "{built}");
    assert!(engine.image("built:1").is_ok());

    let search = http(&socket, "GET /v1.54/images/search?term=nginx HTTP/1.1", b"");
    assert!(search.starts_with("HTTP/1.1 501"), "{search}");
    assert!(
        search.contains("Doze Containers does not search for images"),
        "{search}"
    );
    // Swarm and plugins: the same shape, never a bare `page not found` (audit 2026-12-09, `docker swarm init`).
    for (call, says) in [
        (
            "POST /v1.54/swarm/init",
            "on this machine, and `docker compose` runs several together",
        ),
        ("GET /v1.54/services", "does not do swarm mode"),
        ("GET /secrets", "does not do swarm mode"),
        ("GET /v1.54/plugins", "does not do Docker plugins"),
    ] {
        let refused = http(&socket, &format!("{call} HTTP/1.1"), b"");
        assert!(refused.starts_with("HTTP/1.1 501"), "{call}: {refused}");
        assert!(refused.contains(says), "{call}: {refused}");
    }
    let unknown = http(&socket, "GET /v1.54/nothing/here HTTP/1.1", b"");
    assert!(unknown.contains("page not found"), "{unknown}");
}
