//! Pulls side by side (`engine/images/pulls.rs`): different images do not wait for each other, one image asked
//! for twice is one pull, a layer two images share is fetched and converted once, and what a pull is writing is
//! not collected.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use doze_containers_proto::{ErrorCode, Fault};
use doze_dockerapi::body::RegistryAuth;
use doze_fs::sim::SimFs;
use doze_oci::{Digest, Error, HttpRequest, HttpResponse, Transport};

use crate::cancel::Cancel;
use crate::engine::{Engine, LayerStep, PullEvent};
use crate::state::ImageRecord;
use crate::testkit::{FakeVmm, World, config, eventually, joined, within};

#[derive(Default)]
struct State {
    /// What is asked for with one of these in its URL gets no answer until it is taken out.
    shut: BTreeSet<String>,
    /// Every URL asked for.
    asked: Vec<String>,
    /// The URLs that wait for their answer.
    waiting: Vec<String>,
}

/// Registries on any host, each with images of one shared layer and one of their own; any part can be shut.
#[derive(Default)]
pub(super) struct Shelves {
    documents: BTreeMap<String, Vec<u8>>,
    state: Mutex<State>,
    opened: Condvar,
}

/// A tar of one file.
pub(super) fn layer(name: &str) -> Vec<u8> {
    let mut header = tar::Header::new_ustar();
    header.set_mode(0o644);
    header.set_size(name.len() as u64);
    let mut tar = tar::Builder::new(Vec::new());
    tar.append_data(&mut header, name, name.as_bytes()).unwrap();
    tar.into_inner().unwrap()
}

/// The digest of the layer every image has at its bottom.
fn shared() -> Digest {
    Digest::of(&layer("shared"))
}

impl Shelves {
    /// With `images` as `host/name`, each tagged 1.
    pub(super) fn with(images: &[&str]) -> Arc<Self> {
        let own = |image: &&str| {
            let name = image.split_once('/').unwrap().1;
            (
                image.to_string(),
                vec!["shared".to_owned(), name.to_owned()],
            )
        };
        Self::of(images.iter().map(own).collect(), &[])
    }

    /// With each image's layers by name, but for the blobs of `lacking`: those are answered "not found".
    fn of(images: Vec<(String, Vec<String>)>, lacking: &[&str]) -> Arc<Self> {
        let mut documents = BTreeMap::new();
        for (image, layers) in images {
            let (host, name) = image.split_once('/').unwrap();
            let layers: Vec<Vec<u8>> = layers.iter().map(|l| layer(l)).collect();
            let ids: Vec<String> = layers.iter().map(|l| Digest::of(l).to_string()).collect();
            let config = serde_json::json!({
                "architecture": "arm64", "os": "linux", "config": { "Cmd": ["/bin/true"] },
                "rootfs": { "type": "layers", "diff_ids": ids },
            });
            let config = config.to_string().into_bytes();
            let described: Vec<_> = layers
                .iter()
                .map(|l| {
                    serde_json::json!({
                        "mediaType": "application/vnd.oci.image.layer.v1.tar",
                        "digest": Digest::of(l), "size": l.len(),
                    })
                })
                .collect();
            let manifest = serde_json::json!({
                "schemaVersion": 2, "mediaType": "application/vnd.oci.image.manifest.v1+json",
                "config": {
                    "mediaType": "application/vnd.oci.image.config.v1+json",
                    "digest": Digest::of(&config), "size": config.len(),
                },
                "layers": described,
            });
            let base = format!("https://{host}/v2/{name}");
            documents.insert(
                format!("{base}/manifests/1"),
                manifest.to_string().into_bytes(),
            );
            let lacks = |blob: &Vec<u8>| lacking.iter().any(|l| layer(l) == *blob);
            for blob in layers.into_iter().filter(|b| !lacks(b)).chain([config]) {
                documents.insert(format!("{base}/blobs/{}", Digest::of(&blob)), blob);
            }
        }
        Arc::new(Self {
            documents,
            ..Self::default()
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn shut(&self, part: &str) {
        self.state().shut.insert(part.to_owned());
    }

    fn open(&self, part: &str) {
        self.state().shut.remove(part);
        self.opened.notify_all();
    }

    /// How many requests with `part` in their URL there were.
    fn asked(&self, part: &str) -> usize {
        let state = self.state();
        state.asked.iter().filter(|u| u.contains(part)).count()
    }

    /// Returns once `many` requests with `part` in their URL wait for an answer.
    fn until_waiting(&self, part: &str, many: usize) {
        eventually(part, || {
            let state = self.state();
            state.waiting.iter().filter(|u| u.contains(part)).count() == many
        });
    }
}

pub(super) struct Way(pub(super) Arc<Shelves>);

impl Transport for Way {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, Error> {
        let url = &request.url;
        let mut state = self.0.state();
        state.asked.push(url.clone());
        state.waiting.push(url.clone());
        let mut state = self
            .0
            .opened
            .wait_while(state, |s| s.shut.iter().any(|part| url.contains(part)))
            .unwrap();
        let at = state.waiting.iter().position(|u| u == url).unwrap();
        state.waiting.remove(at);
        let found = self.0.documents.get(url).cloned();
        Ok(HttpResponse {
            status: if found.is_some() { 200 } else { 404 },
            headers: Vec::new(),
            body: Box::new(std::io::Cursor::new(found.unwrap_or_default())),
        })
    }
}

pub(super) type Engined = Arc<Engine<SimFs>>;

fn engine_on(shelves: &Arc<Shelves>) -> (SimFs, Engined) {
    engine_with(shelves, config())
}

fn engine_with(shelves: &Arc<Shelves>, config: crate::config::Config) -> (SimFs, Engined) {
    let fs = SimFs::new();
    let vmm = Arc::new(FakeVmm(Arc::new(World::default())));
    let way = Box::new(Way(Arc::clone(shelves)));
    let engine = Engine::open(config, fs.clone(), vmm, way).unwrap();
    (fs, engine)
}

/// One client's pull on a thread of its own: its end, its steps, and how it is made to leave.
pub(super) struct Client {
    pull: std::thread::JoinHandle<Result<ImageRecord, Fault>>,
    pub(super) steps: Arc<Mutex<Vec<PullEvent>>>,
    quit: Arc<Cancel>,
}

pub(super) fn pull(engine: &Engined, image: &str) -> Client {
    let (engine, image) = (Arc::clone(engine), format!("{image}:1"));
    let (steps, quit) = (Arc::default(), Arc::<Cancel>::default());
    let (told, left) = (Arc::clone(&steps), Arc::clone(&quit));
    let pull = std::thread::spawn(move || {
        let told: Arc<Mutex<Vec<PullEvent>>> = told;
        let mut step = |step| told.lock().unwrap().push(step);
        engine.pull_until(&image, None, &RegistryAuth::Anonymous, &left, &mut step)
    });
    Client { pull, steps, quit }
}

impl Client {
    pub(super) fn end(self) -> Result<ImageRecord, Fault> {
        joined(self.pull, "a pull")
    }

    fn done(&self) -> usize {
        let steps = self.steps.lock().unwrap();
        let done = |s: &&PullEvent| {
            matches!(
                s,
                PullEvent::Layer {
                    state: LayerStep::Done,
                    ..
                }
            )
        };
        steps.iter().filter(done).count()
    }
}

#[test]
fn a_registry_that_does_not_answer_holds_up_no_other_registrys_images() {
    let shelves = Shelves::with(&["silent.test/a", "good.test/b"]);
    shelves.shut("silent.test");
    let (_, engine) = engine_on(&shelves);
    let silent = pull(&engine, "silent.test/a");
    shelves.until_waiting("silent.test", 1);
    pull(&engine, "good.test/b").end().unwrap();
    assert!(!silent.pull.is_finished());
    shelves.open("silent.test");
    silent.end().unwrap();
}

#[test]
fn an_image_asked_for_twice_is_one_pull_that_both_follow() {
    let shelves = Shelves::with(&["r.test/a"]);
    let own = Digest::of(&layer("a")).to_string();
    shelves.shut(&own);
    let (_, engine) = engine_on(&shelves);
    let first = pull(&engine, "r.test/a");
    shelves.until_waiting(&own, 1);
    // The second comes half-way, and is told what was done before it came.
    let second = pull(&engine, "r.test/a");
    eventually("told of the first layer", || second.done() == 1);
    shelves.open(&own);
    eventually("both told all", || first.done() == 2 && second.done() == 2);
    // How far a layer is on its way is told as of when each looks (`counts.rs`).
    let steps = |client: &Client| {
        let mut steps = client.steps.lock().unwrap().clone();
        steps.retain(|s| {
            !matches!(
                s,
                PullEvent::Layer {
                    state: LayerStep::Fetching,
                    ..
                }
            )
        });
        steps
    };
    assert_eq!(steps(&first), steps(&second), "the same steps");
    assert_eq!(first.end().unwrap(), second.end().unwrap());
    assert_eq!(shelves.asked("/manifests/"), 1);
    assert_eq!(shelves.asked("/blobs/"), 3);
}

#[test]
fn a_layer_two_images_share_is_fetched_and_converted_once() {
    let shelves = Shelves::with(&["r.test/a", "r.test/b"]);
    let both = shared().to_string();
    shelves.shut(&both);
    let (fs, engine) = engine_on(&shelves);
    let (a, b) = (pull(&engine, "r.test/a"), pull(&engine, "r.test/b"));
    // Each has its own layer; one of them waits for the shared one's answer, and the other for that one.
    eventually("both are at the shared layer", || {
        shelves.asked("/blobs/") == 5
    });
    shelves.until_waiting(&both, 1);
    shelves.open(&both);
    let (a, b) = (a.end().unwrap(), b.end().unwrap());
    assert_eq!(shelves.asked(&both), 1);
    assert_eq!(a.layers[0].file, b.layers[0].file, "one converted file");
    // What each converted is remembered, whichever wrote last.
    let known = fs
        .contents(&engine.config.state().join("diffids.json"))
        .unwrap();
    let known: BTreeMap<String, String> = serde_json::from_slice(&known).unwrap();
    assert_eq!(known.len(), 3);
}

#[test]
fn an_image_removed_during_a_pull_goes_at_once_and_its_files_with_the_pulls_end() {
    let shelves = Shelves::with(&["r.test/old", "r.test/new"]);
    let own = Digest::of(&layer("new")).to_string();
    let (fs, engine) = engine_on(&shelves);
    let old = pull(&engine, "r.test/old").end().unwrap();
    shelves.shut(&own);
    let new = pull(&engine, "r.test/new");
    shelves.until_waiting(&own, 1);
    // The new one counts on the shared layer that only the old one names.
    let removing = Arc::clone(&engine);
    within("the removal does not wait", move || {
        removing.remove_image("r.test/old:1", false).unwrap()
    });
    assert!(engine.image("r.test/old:1").is_err());
    let file = |n: usize| engine.config.layers().join(&old.layers[n].file);
    assert!(fs.contents(&file(1)).is_some(), "kept while the pull runs");
    shelves.open(&own);
    let new = new.end().unwrap();
    assert_eq!(new.layers[0].file, old.layers[0].file);
    assert!(fs.contents(&file(0)).is_some());
    assert!(fs.contents(&file(1)).is_none(), "collected at the end");
    assert_eq!(engine.blobs().size(&old.layers[1].blob).unwrap(), None);
}

#[test]
fn a_client_that_leaves_ends_its_pull_at_once_and_not_another_clients() {
    let shelves = Shelves::with(&["r.test/a", "r.test/b"]);
    let own = Digest::of(&layer("a")).to_string();
    shelves.shut(&own);
    let (_, engine) = engine_on(&shelves);
    let (first, second) = (pull(&engine, "r.test/a"), pull(&engine, "r.test/a"));
    shelves.until_waiting(&own, 1);
    eventually("both follow", || first.done() == 1 && second.done() == 1);
    first.quit.cancel();
    assert_eq!(first.end().unwrap_err().code, ErrorCode::Cancelled);
    assert!(!second.pull.is_finished());
    second.quit.cancel();
    assert_eq!(second.end().unwrap_err().code, ErrorCode::Cancelled);
    assert!(engine.needs().is_empty(), "nobody is told of a failure");
    // The registry is still silent for the ended pull, which holds nobody: the image asked for again is a pull
    // of its own, that begins from the layer the first one had whole.
    let again = pull(&engine, "r.test/a");
    shelves.until_waiting(&own, 2);
    assert_eq!(shelves.asked(&shared().to_string()), 1);
    shelves.open(&own);
    again.end().unwrap();
    assert!(engine.image("r.test/a:1").is_ok());
}

#[test]
fn a_few_images_at_once_from_one_registry_and_the_next_when_one_ends() {
    let names = ["r.test/a", "r.test/b", "r.test/c", "r.test/d"];
    let shelves = Shelves::with(&names);
    shelves.shut("/manifests/");
    let (_, engine) = engine_on(&shelves);
    let clients: Vec<Client> = names.iter().map(|n| pull(&engine, n)).collect();
    shelves.until_waiting("/manifests/", 3);
    std::thread::sleep(std::time::Duration::from_millis(30));
    assert_eq!(shelves.asked("/manifests/"), 3);
    shelves.open("/manifests/");
    for client in clients {
        client.end().unwrap();
    }
    assert_eq!(shelves.asked("/manifests/"), 4);
}

/// Two images with the same two layers, which their registry has lost. Each pull has asked for one of them and
/// waits to ask for the other when the answers come: neither may wait for what the other failed to fetch.
#[test]
fn two_pulls_that_each_fail_at_a_layer_the_other_wants_both_end() {
    let large = |name: &str| name.repeat(2000);
    let (first, second) = (large("p"), large("q"));
    let layers = |all: [&str; 3]| all.map(str::to_owned).to_vec();
    let images = vec![
        ("r.test/a".to_owned(), layers([&first, "x", "y"])),
        ("r.test/b".to_owned(), layers([&second, "y", "x"])),
    ];
    let shelves = Shelves::of(images, &["x", "y"]);
    let blob = |name: &str| Digest::of(&layer(name)).to_string();
    for name in [&first, &second, "x", "y"] {
        shelves.shut(&blob(name));
    }
    // Two downloads at once for each: its large layer, and the first of the small ones.
    let mut two = config();
    two.pull_workers = 2;
    let (_, engine) = engine_with(&shelves, two);
    let a = pull(&engine, "r.test/a");
    shelves.until_waiting(&blob("x"), 1);
    let b = pull(&engine, "r.test/b");
    shelves.until_waiting(&blob("y"), 1);
    // With its large layer fetched, each comes to the layer the other is asking for.
    shelves.open(&blob(&first));
    shelves.open(&blob(&second));
    std::thread::sleep(std::time::Duration::from_millis(50));
    shelves.open(&blob("x"));
    shelves.open(&blob("y"));
    assert_eq!(a.end().unwrap_err().code, ErrorCode::Registry);
    assert_eq!(b.end().unwrap_err().code, ErrorCode::Registry);
}

/// What one client of a busy engine does: pulls, some given up, loads, tags, removals and cleans, in an order of its
/// own.
fn busy(engine: &Engined, images: &[String], archive: &[u8], mut seed: u64) {
    for _ in 0..40 {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let image = &images[(seed >> 40) as usize % images.len()];
        match (seed >> 33) % 8 {
            0..=2 => drop(engine.pull(&format!("{image}:1"), None, &mut |_| {})),
            3 => {
                let client = pull(engine, image);
                client.quit.cancel();
                let _ = client.end();
            }
            4 => drop(engine.load(&mut std::io::Cursor::new(archive))),
            5 => drop(engine.tag(&format!("{image}:1"), "r.test/tagged:1")),
            6 => drop(engine.reclaim_disk(false, false)),
            _ => drop(engine.remove_image(&format!("{image}:1"), true)),
        }
    }
}

/// Every image the engine lists has all its files.
fn whole(fs: &SimFs, engine: &Engined) {
    for image in engine.images() {
        for layer in &image.layers {
            let name = layer.file_name();
            assert!(
                fs.contents(&engine.config.layers().join(&name)).is_some(),
                "{name}"
            );
            assert!(engine.blobs().verify(&layer.blob).unwrap());
        }
        for blob in [&image.digest, &image.top, &image.config] {
            assert!(engine.blobs().verify(blob).unwrap());
        }
    }
}

/// Four clients at once, each in an order of its own, the engine killed at any moment: the next one has only whole
/// images, pulls each again, and when all are removed nothing is left on the disk.
#[test]
fn whatever_the_order_and_the_kill_images_are_whole_and_nothing_is_left_behind() {
    let names = ["r.test/a", "r.test/b", "q.test/c", "q.test/d"];
    let images = names.map(str::to_owned);
    let shelves = Shelves::with(&names);
    let (_, first) = engine_on(&shelves);
    first.pull("r.test/a:1", None, &mut |_| {}).unwrap();
    let mut archive = Vec::new();
    first
        .save(&["r.test/a:1".to_owned()], &mut archive)
        .unwrap();
    for round in 0..24_u64 {
        let (fs, engine) = engine_on(&shelves);
        if round > 0 {
            fs.halt_after(round * round * 7);
        }
        std::thread::scope(|all| {
            for client in 0..4 {
                let (engine, images, archive) = (&engine, &images, &archive);
                all.spawn(move || busy(engine, images, archive, round * 31 + client));
            }
        });
        if round == 0 {
            eventually("nobody writes", || engine.lock().writers == 0);
            whole(&fs, &engine);
        }
        let fs = fs.process_restart();
        let engine = crate::engine::Engine::open(
            config(),
            fs.clone(),
            Arc::new(FakeVmm(Arc::new(World::default()))),
            Box::new(Way(Arc::clone(&shelves))),
        )
        .unwrap();
        whole(&fs, &engine);
        for image in &images {
            engine
                .pull(&format!("{image}:1"), None, &mut |_| {})
                .unwrap();
        }
        whole(&fs, &engine);
        eventually("nobody writes", || engine.lock().writers == 0);
        engine.reclaim_disk(false, false).unwrap();
        assert_eq!(
            fs.names(&engine.config.layers()),
            Vec::<String>::new(),
            "{round}"
        );
        assert_eq!(engine.blobs().list().unwrap(), Vec::new(), "{round}");
    }
}
