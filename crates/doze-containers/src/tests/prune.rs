//! Docker's prunes: what "dangling" means, the same to the list and to the prune, and a prune that goes on past
//! what changed after it listed.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;

use doze_containers_proto::{ErrorCode, Fault};

use super::doze::listening;
use super::life::up;
use crate::docker::pruned;
use crate::testkit::IMAGE;

pub(super) fn ask(socket: &Path, method: &str, path: &str) -> String {
    let mut s = UnixStream::connect(socket).unwrap();
    let request = format!(
        "{method} /v1.47{path} HTTP/1.1\r\nHost: docker\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    s.write_all(request.as_bytes()).unwrap();
    let mut answer = String::new();
    let _ = s.read_to_string(&mut answer);
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    answer
}

/// `{"dangling":["true"]}`, percent-encoded.
const DANGLING: &str = "%7B%22dangling%22%3A%5B%22true%22%5D%7D";

/// An image committed with no name is kept under a name of the engine's own. The list's `dangling=true` showed
/// it and `docker image prune` never took it: the prune asked for no stored reference at all.
#[test]
fn what_the_list_calls_dangling_is_what_the_prune_takes() {
    let (_fs, _world, engine) = up();
    let digest = {
        let mut inner = engine.lock();
        let image = inner.store.images.first_mut().unwrap();
        image.references = vec![format!("docker.io/library/committed@{}", image.digest)];
        image.origin = Some(crate::state::COMMITTED.to_owned());
        image.digest.to_string()
    };
    let socket = listening(&engine, "dangling");

    let listed = ask(&socket, "GET", &format!("/images/json?filters={DANGLING}"));
    assert!(
        listed.contains(&digest),
        "the list calls it dangling: {listed}"
    );
    let pruned = ask(&socket, "POST", "/images/prune");
    assert!(pruned.contains(&digest), "and the prune takes it: {pruned}");
    assert!(engine.images().is_empty());
}

/// An image pulled by digest has a reference its client gave: not dangling to either, as in Docker.
#[test]
fn an_image_known_by_digest_is_dangling_to_neither() {
    let (_fs, _world, engine) = up();
    let socket = listening(&engine, "bydigest");
    // The second: a real repository that is called what the engine calls an image loaded with no name.
    for repository in ["registry.test/app", "docker.io/library/loaded"] {
        let digest = {
            let mut inner = engine.lock();
            let image = inner.store.images.first_mut().unwrap();
            image.references = vec![format!("{repository}@{}", image.top)];
            image.digest.to_string()
        };
        let listed = ask(&socket, "GET", &format!("/images/json?filters={DANGLING}"));
        assert!(!listed.contains(&digest), "{repository}: {listed}");
        let pruned = ask(&socket, "POST", "/images/prune");
        assert!(!pruned.contains(&digest), "{repository}: {pruned}");
        assert_eq!(engine.images().len(), 1, "{repository}: {IMAGE} stays");
    }
}

/// What a prune listed and then found gone (a `--rm` container that exited by itself) or in use is passed over;
/// the prune used to answer 409 or 404 for the whole of it, after deleting part of its list.
#[test]
fn a_prune_passes_over_what_went_or_came_into_use_and_fails_on_anything_else() {
    let refused = |code| Err::<(), Fault>(Fault::new(code, "x"));
    assert!(matches!(pruned(Ok::<u8, Fault>(1)), Ok(Some(1))));
    assert!(matches!(pruned(refused(ErrorCode::NotFound)), Ok(None)));
    assert!(matches!(pruned(refused(ErrorCode::Conflict)), Ok(None)));
    assert!(pruned(refused(ErrorCode::Host)).is_err());
}
/// Docker's `container prune` leaves a removed container's anonymous volume (moby `daemon/prune.go`: `ContainerRmConfig{}`).
#[test]
fn a_container_prune_keeps_the_anonymous_volumes() {
    let (_fs, world, engine) = up();
    let spec = crate::engine::CreateSpec {
        name: Some("pg".into()),
        image: IMAGE.into(),
        request: doze_runspec::ContainerRequest {
            mounts: vec![doze_runspec::Mount::Volume {
                name: None,
                target: "/var/lib/postgresql/data".into(),
                read_only: false,
                nocopy: false,
                subpath: None,
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    let pg = engine.create(spec).unwrap();
    let volume = pg.anonymous_volumes[0].clone();
    engine.start(&pg.id).unwrap();
    engine.stop(&pg.id, None).unwrap();
    let socket = listening(&engine, "prunevolumes");
    ask(&socket, "POST", "/containers/prune");
    assert!(engine.inspect(&pg.id).is_err());
    let released = world.state.lock().unwrap().released.clone();
    assert!(
        engine.volumes().iter().any(|(v, _)| v.name == volume),
        "the volume went too: released {released:?}"
    );
}
