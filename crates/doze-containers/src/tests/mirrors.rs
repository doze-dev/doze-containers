//! Mirrors of Docker Hub (`engine.configure`'s `mirrors`): a pull of one of Docker Hub's images asks each in
//! order and falls back to Docker Hub; another registry's images ask none.

use std::sync::{Arc, Mutex};

use doze_containers_proto::ErrorCode;
use doze_containers_proto::control::Configure;
use doze_fs::sim::SimFs;
use doze_oci::{Digest, Error, HttpRequest, HttpResponse, Transport};

use crate::engine::Engine;
use crate::testkit::{FakeVmm, World, config};

/// Registries by origin: what each has is served, a `down` origin fails to connect, any other answers 404. Every
/// URL asked is noted.
struct Origins {
    documents: Vec<(String, Vec<u8>)>,
    down: Vec<&'static str>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Origins {
    /// The fixture image as `library/app:1`, at each of `origins`.
    fn with_app_at(origins: &[&str], down: &[&'static str]) -> (Self, Arc<Mutex<Vec<String>>>) {
        let (manifest, config, layer) = crate::testkit::registry::image("no");
        let mut documents = Vec::new();
        for origin in origins {
            let base = format!("{origin}/v2/library/app");
            documents.push((format!("{base}/manifests/1"), manifest.clone()));
            documents.push((
                format!("{base}/blobs/{}", Digest::of(&config)),
                config.clone(),
            ));
            documents.push((
                format!("{base}/blobs/{}", Digest::of(&layer)),
                layer.clone(),
            ));
        }
        let asked = Arc::new(Mutex::new(Vec::new()));
        let origins = Self {
            documents,
            down: down.to_vec(),
            asked: Arc::clone(&asked),
        };
        (origins, asked)
    }
}

impl Transport for Origins {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, Error> {
        self.asked.lock().unwrap().push(request.url.clone());
        if self
            .down
            .iter()
            .any(|origin| request.url.starts_with(origin))
        {
            return Err(Error::Transport("connection refused".into()));
        }
        let found = self.documents.iter().find(|(url, _)| *url == request.url);
        Ok(match found {
            Some((_, bytes)) => HttpResponse {
                status: 200,
                headers: vec![
                    (
                        "Content-Type".into(),
                        "application/vnd.oci.image.manifest.v1+json".into(),
                    ),
                    ("Content-Length".into(), bytes.len().to_string()),
                ],
                body: Box::new(std::io::Cursor::new(bytes.clone())),
            },
            None => HttpResponse {
                status: 404,
                headers: Vec::new(),
                body: Box::new(std::io::empty()),
            },
        })
    }
}

const HUB: &str = "https://registry-1.docker.io";

fn with_mirrors(origins: Origins, mirrors: &[&str]) -> Arc<Engine<SimFs>> {
    on_disk(&SimFs::new(), origins, mirrors)
}

fn on_disk(fs: &SimFs, origins: Origins, mirrors: &[&str]) -> Arc<Engine<SimFs>> {
    let world = Arc::new(World::default());
    let vmm = Arc::new(FakeVmm(world));
    let engine = Engine::open(config(), fs.clone(), vmm, Box::new(origins)).unwrap();
    let mirrors = mirrors.iter().map(|m| (*m).to_owned()).collect();
    engine
        .configure(Configure {
            mirrors: Some(mirrors),
            ..Configure::default()
        })
        .unwrap();
    engine
}

/// The origins asked, each once, in the order they were first asked.
fn order(asked: &Mutex<Vec<String>>) -> Vec<String> {
    let mut origins: Vec<String> = Vec::new();
    for url in asked.lock().unwrap().iter() {
        let origin = url.split("/v2/").next().unwrap().to_owned();
        if !origins.contains(&origin) {
            origins.push(origin);
        }
    }
    origins
}

#[test]
fn a_pull_from_docker_hub_asks_each_mirror_in_order_and_takes_the_first_that_has_it() {
    let (a, b) = ("https://a.mirror.test", "http://b.mirror.test:5000");
    let (origins, asked) = Origins::with_app_at(&[b, HUB], &[]);
    let engine = with_mirrors(origins, &[a, b]);
    engine.pull("app:1", None, &mut |_| {}).unwrap();
    assert_eq!(
        order(&asked),
        [a, b],
        "a has no such image (404): b is asked, Docker Hub never"
    );
    let urls = asked.lock().unwrap().clone();
    assert!(
        urls.iter()
            .any(|u| u.starts_with(b) && u.contains("/blobs/")),
        "the layers too: {urls:?}"
    );
    assert!(engine.image("app:1").is_ok());
}

#[test]
fn a_mirror_that_is_down_or_fails_falls_back_to_docker_hub() {
    let (a, b) = ("https://a.mirror.test", "https://b.mirror.test");
    let (origins, asked) = Origins::with_app_at(&[HUB], &[a]);
    let engine = with_mirrors(origins, &[a, b]);
    engine.pull("library/app:1", None, &mut |_| {}).unwrap();
    assert_eq!(
        order(&asked),
        [a, b, HUB],
        "down, then not there, then Docker Hub"
    );
    assert!(engine.image("app:1").is_ok());
}

#[test]
fn a_pull_this_machine_stops_asks_no_further_mirror() {
    let (a, b) = ("https://a.mirror.test", "https://b.mirror.test");
    let (origins, asked) = Origins::with_app_at(&[a, b, HUB], &[]);
    let fs = SimFs::new();
    let engine = on_disk(&fs, origins, &[a, b]);
    // The disk is full: what the first mirror sends cannot be kept, and no other's could be.
    fs.set_capacity(Some(0));
    let why = engine.pull("app:1", None, &mut |_| {}).unwrap_err();
    assert_eq!(order(&asked), [a], "{}", why.message);
    // With room, the same pull is the first mirror's.
    fs.set_capacity(None);
    asked.lock().unwrap().clear();
    engine.pull("app:1", None, &mut |_| {}).unwrap();
    assert_eq!(order(&asked), [a]);
}

#[test]
fn what_no_mirror_and_not_docker_hub_has_fails_in_docker_hubs_words() {
    let a = "https://a.mirror.test";
    let (origins, asked) = Origins::with_app_at(&[], &[]);
    let engine = with_mirrors(origins, &[a]);
    let why = engine.pull("app:1", None, &mut |_| {}).unwrap_err();
    assert_eq!(why.code, ErrorCode::Registry);
    assert_eq!(order(&asked), [a, HUB]);
    assert!(!why.message.contains("a.mirror.test"), "{}", why.message);
}

#[test]
fn another_registrys_images_ask_no_mirror() {
    let (origins, asked) = Origins::with_app_at(&[HUB], &[]);
    let engine = with_mirrors(origins, &["https://a.mirror.test"]);
    let _ = engine.pull("ghcr.io/library/app:1", None, &mut |_| {});
    assert_eq!(order(&asked), ["https://ghcr.io"]);
}
