//! For this crate's tests: an agent and a VM made of a few maps, and a registry made of three byte strings.
//! Nothing here touches a VM, a network or the real disk.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    missing_docs,
    unreachable_pub
)]

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use doze_containers_proto::guest::{
    Answer, Capabilities, ContainerState, Event, Listing, Op, ProcessListing,
};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_fs::sim::SimFs;
use doze_oci::{Digest, Error, HttpRequest, HttpResponse, Transport};

use crate::agent::{Agent, AgentEvent, Duplex};
use crate::config::Config;
use crate::engine::Engine;
use crate::vmm::{VmStatus, Vmm};

pub const IMAGE: &str = "registry.test/app:1";

#[derive(Default)]
struct Held {
    state: Option<ContainerState>,
    ticket: Option<String>,
    exited: Option<(i32, bool)>,
}

#[derive(Default)]
pub struct State {
    pub vm_up: bool,
    pub boots: u32,
    pub stops: u32,
    pub deadline: Option<u64>,
    /// A deadline fired: the guest was asked to shut down and powers off at this time (the helper's grace).
    pub powers_off_at: Option<u64>,
    /// Containers whose first process ignores SIGTERM.
    pub stubborn: Vec<String>,
    /// Every request the agent got, by name.
    pub calls: Vec<String>,
    pub volumes: Vec<String>,
    /// The bridges the agent was told to make.
    pub networks: Vec<String>,
    events: Option<Sender<AgentEvent>>,
    missed: Vec<Event>,
    held: BTreeMap<String, Held>,
    execs: HashMap<String, String>,
    streams: HashMap<String, UnixStream>,
}

/// The fake guest: what the agent holds, and whether the VM is up.
#[derive(Default)]
pub struct World {
    pub state: Mutex<State>,
}

impl World {
    /// The helper's deadline: once it has passed, the guest powers off, whoever is connected. Says whether it
    /// did so now.
    fn enforce_deadline(state: &mut State) -> bool {
        let now = crate::util::now_ms();
        if let Some(at) = state.deadline.filter(|at| now >= *at) {
            // The guest is told to shut down; it takes a little while, and nothing cancels it.
            state.deadline = None;
            state.powers_off_at = Some(at.max(now).saturating_add(100));
        }
        if state.powers_off_at.is_some_and(|at| now >= at) && state.vm_up {
            state.powers_off_at = None;
            state.vm_up = false;
            state.stops += 1;
            state.held.clear();
            state.streams.clear();
            state.events = None;
            return true;
        }
        false
    }

    pub fn running(&self) -> Vec<String> {
        let state = self.state.lock().unwrap();
        state
            .held
            .iter()
            .filter(|(_, h)| {
                matches!(
                    h.state,
                    Some(ContainerState::Running | ContainerState::Paused)
                )
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub fn holds(&self, id: &str) -> bool {
        self.state.lock().unwrap().held.contains_key(id)
    }

    /// The process writes to its standard output.
    pub fn output(&self, id: &str, stream: u8, bytes: &[u8]) {
        let state = self.state.lock().unwrap();
        let ticket = state.held[id].ticket.clone().unwrap();
        let mut frame = vec![stream, 0, 0, 0];
        frame.extend_from_slice(&u32::try_from(bytes.len()).unwrap().to_be_bytes());
        frame.extend_from_slice(bytes);
        (&state.streams[&ticket]).write_all(&frame).unwrap();
    }

    /// The container's first process ends.
    pub fn exit(&self, id: &str, code: i32) {
        let mut state = self.state.lock().unwrap();
        Self::end(&mut state, id, code);
    }

    fn end(state: &mut State, id: &str, code: i32) {
        let Some(held) = state.held.get_mut(id) else {
            return;
        };
        let Some(ticket) = held.ticket.take() else {
            return;
        };
        held.state = Some(ContainerState::Exited);
        held.exited = Some((code, false));
        state.streams.remove(&ticket);
        let event = Event::Exited {
            container: id.to_owned(),
            stdio: StreamTicket(ticket),
            exit_code: code,
            oom: false,
            dropped_bytes: 0,
        };
        match &state.events {
            Some(events) => drop(events.send(AgentEvent::Guest(event))),
            None => state.missed.push(event),
        }
    }

    /// The VM dies under the engine.
    pub fn crash(&self) {
        let mut state = self.state.lock().unwrap();
        state.vm_up = false;
        state.held.clear();
        state.streams.clear();
        if let Some(events) = state.events.take() {
            let _ = events.send(AgentEvent::Gone);
        }
    }
}

pub struct FakeVmm(pub Arc<World>);
struct FakeAgent(Arc<World>);

impl Vmm for FakeVmm {
    fn ensure(&self) -> Result<bool, Fault> {
        let mut state = self.0.state.lock().unwrap();
        // As the helper: a deadline that has not passed is taken away; a VM a deadline is shutting down is
        // waited for, and a new one started.
        World::enforce_deadline(&mut state);
        state.deadline = None;
        while state.powers_off_at.is_some() {
            drop(state);
            std::thread::sleep(Duration::from_millis(10));
            state = self.0.state.lock().unwrap();
            World::enforce_deadline(&mut state);
        }
        let existed = state.vm_up;
        if !existed {
            state.boots += 1;
            state.vm_up = true;
        }
        Ok(existed)
    }
    fn running(&self) -> bool {
        self.0.state.lock().unwrap().vm_up
    }
    fn connect(&self, events: Sender<AgentEvent>) -> Result<Arc<dyn Agent>, Fault> {
        let mut state = self.0.state.lock().unwrap();
        for event in std::mem::take(&mut state.missed) {
            let _ = events.send(AgentEvent::Guest(event));
        }
        state.events = Some(events);
        Ok(Arc::new(FakeAgent(Arc::clone(&self.0))))
    }
    fn status(&self) -> Option<VmStatus> {
        self.running().then_some(VmStatus {
            pid: 1,
            footprint_bytes: 100 << 20,
            started_ms: 1,
        })
    }
    fn stop(&self, _grace: Duration) -> Result<(), Fault> {
        let mut state = self.0.state.lock().unwrap();
        state.vm_up = false;
        state.stops += 1;
        state.held.clear();
        state.streams.clear();
        state.events = None;
        Ok(())
    }
    fn set_deadline(&self, at_ms: Option<u64>) {
        self.0.state.lock().unwrap().deadline = at_ms;
    }
}

fn done() -> Result<Answer, Fault> {
    Ok(Answer::Done {})
}

impl FakeAgent {
    fn signal(state: &mut State, container: &str, signal: i32) {
        let ignores = signal != 9 && state.stubborn.iter().any(|s| s == container);
        if !ignores && matches!(signal, 9 | 15 | 2 | 3) {
            World::end(state, container, 128 + signal);
        }
    }
}

impl Agent for FakeAgent {
    // WHY: the fake agent answers every request of the guest protocol in one match, read top to bottom.
    #[allow(clippy::too_many_lines)]
    fn call(&self, op: Op) -> Result<Answer, Fault> {
        let mut state = self.0.state.lock().unwrap();
        if World::enforce_deadline(&mut state) || !state.vm_up {
            return Err(Fault::new(
                ErrorCode::Internal,
                "unexpected EOF: the guest powered off",
            ));
        }
        if !state.vm_up {
            return Err(Fault::new(ErrorCode::Internal, "the VM is down"));
        }
        let name = serde_json::to_value(&op).unwrap()["op"]
            .as_str()
            .unwrap()
            .to_owned();
        state.calls.push(name);
        match op {
            Op::Prepare { container, .. } => {
                state
                    .held
                    .entry(container)
                    .or_default()
                    .state
                    .get_or_insert(ContainerState::Prepared);
                done()
            }
            Op::Start {
                container, stdio, ..
            } => {
                let held = state
                    .held
                    .get_mut(&container)
                    .ok_or_else(|| Fault::new(ErrorCode::NotFound, "not prepared"))?;
                held.state = Some(ContainerState::Running);
                held.ticket = Some(stdio.0);
                held.exited = None;
                Ok(Answer::Started { pid: 42 })
            }
            Op::Exec {
                container, stdio, ..
            } => {
                state.execs.insert(stdio.0, container);
                Ok(Answer::Started { pid: 43 })
            }
            Op::Signal {
                container, signal, ..
            } => {
                Self::signal(&mut state, &container, signal);
                done()
            }
            Op::Freeze { container } | Op::Thaw { container } => {
                let frozen = state.calls.last().is_some_and(|c| c == "freeze");
                if let Some(held) = state.held.get_mut(&container) {
                    held.state = Some(if frozen {
                        ContainerState::Paused
                    } else {
                        ContainerState::Running
                    });
                }
                done()
            }
            Op::Release { container, .. } => {
                state.held.remove(&container);
                done()
            }
            Op::List => Ok(Answer::Listed(
                state
                    .held
                    .iter()
                    .map(|(id, h)| Listing {
                        container: id.clone(),
                        state: h.state.unwrap_or(ContainerState::Prepared),
                        exited: h.exited,
                        processes: h
                            .ticket
                            .iter()
                            .map(|t| ProcessListing {
                                stdio: StreamTicket(t.clone()),
                                pid: 42,
                                first: true,
                                buffered_bytes: 0,
                                dropped_bytes: 0,
                            })
                            .collect(),
                    })
                    .collect(),
            )),
            Op::VolumeCreate { name, .. } => {
                state.volumes.push(name);
                done()
            }
            Op::VolumeRemove { name } => {
                state.volumes.retain(|v| *v != name);
                done()
            }
            Op::Uplink => Ok(Answer::Uplink(doze_containers_proto::guest::UplinkInfo {
                interface: "eth0".into(),
                address: "192.168.64.2/24".parse().ok(),
                router: "192.168.64.1".parse().ok(),
                resolvers: vec!["192.168.64.1".parse().unwrap()],
                ..Default::default()
            })),
            Op::NetworkCreate(spec) => {
                state.networks.push(spec.name);
                done()
            }
            Op::NetworkRemove { name } => {
                state.networks.retain(|n| *n != name);
                done()
            }
            Op::Dial { container, .. } => {
                match state.held.get(&container).and_then(|h| h.ticket.as_ref()) {
                    Some(_) => done(),
                    None => Err(Fault::new(ErrorCode::Host, "connection refused")),
                }
            }
            Op::Stats => Ok(Answer::Stats(Vec::new())),
            _ => done(),
        }
    }

    fn open_stream(&self, ticket: &StreamTicket) -> Result<Box<dyn Duplex>, Fault> {
        let (ours, theirs) =
            UnixStream::pair().map_err(|e| Fault::new(ErrorCode::Internal, e.to_string()))?;
        if ticket.0.starts_with("d-") {
            // A dialled connection: the "server" in the container answers once and closes.
            let mut server = ours;
            std::thread::spawn(move || {
                let mut request = [0u8; 4];
                let _ = std::io::Read::read(&mut server, &mut request);
                let _ = server.write_all(b"pong");
            });
            return Ok(Box::new(theirs));
        }
        self.0
            .state
            .lock()
            .unwrap()
            .streams
            .insert(ticket.0.clone(), ours);
        Ok(Box::new(theirs))
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            kernel: "fake".into(),
            features: Vec::new(),
            architectures: vec!["arm64".into()],
            cpus: 2,
            memory_bytes: 1 << 30,
        }
    }

    fn close(&self) {
        self.0.state.lock().unwrap().events = None;
    }
}

/// One file in a plain tar: the smallest layer there is.
fn tar(name: &str, contents: &[u8]) -> Vec<u8> {
    let mut header = [0u8; 512];
    header[..name.len()].copy_from_slice(name.as_bytes());
    header[100..108].copy_from_slice(b"0000644\0");
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    header[124..136].copy_from_slice(format!("{:011o}\0", contents.len()).as_bytes());
    header[136..148].copy_from_slice(b"00000000000\0");
    header[148..156].copy_from_slice(b"        ");
    header[156] = b'0';
    header[257..265].copy_from_slice(b"ustar\x0000");
    let sum: u32 = header.iter().map(|b| u32::from(*b)).sum();
    header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    let mut out = header.to_vec();
    out.extend_from_slice(contents);
    out.resize(out.len().div_ceil(512) * 512 + 1024, 0);
    out
}

/// A registry that serves one image, [`IMAGE`], of one layer; and counts what it is asked.
pub struct Registry {
    documents: BTreeMap<String, (String, Vec<u8>)>,
    pub requests: Mutex<Vec<String>>,
}

impl Registry {
    pub fn new(restart: &str) -> Self {
        let layer = tar("hello.txt", b"hello from a layer\n");
        let diff = Digest::of(&layer);
        let config = format!(
            r#"{{"architecture":"arm64","os":"linux","config":{{"Cmd":["/bin/true"],"Env":["PATH=/bin"],"Labels":{{"restart":"{restart}"}}}},"rootfs":{{"type":"layers","diff_ids":["{diff}"]}}}}"#
        )
        .into_bytes();
        let manifest = format!(
            r#"{{"schemaVersion":2,"mediaType":"application/vnd.oci.image.manifest.v1+json","config":{{"mediaType":"application/vnd.oci.image.config.v1+json","digest":"{}","size":{}}},"layers":[{{"mediaType":"application/vnd.oci.image.layer.v1.tar","digest":"{diff}","size":{}}}]}}"#,
            Digest::of(&config),
            config.len(),
            layer.len()
        )
        .into_bytes();
        let base = "https://registry.test/v2/app";
        let mut documents = BTreeMap::new();
        documents.insert(
            format!("{base}/manifests/1"),
            (
                "application/vnd.oci.image.manifest.v1+json".to_owned(),
                manifest,
            ),
        );
        documents.insert(
            format!("{base}/blobs/{}", Digest::of(&config)),
            ("application/octet-stream".to_owned(), config),
        );
        documents.insert(
            format!("{base}/blobs/{diff}"),
            ("application/octet-stream".to_owned(), layer),
        );
        Self {
            documents,
            requests: Mutex::new(Vec::new()),
        }
    }
}

impl Transport for Registry {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, Error> {
        self.requests.lock().unwrap().push(request.url.clone());
        Ok(match self.documents.get(&request.url) {
            Some((kind, bytes)) => HttpResponse {
                status: 200,
                headers: vec![
                    ("Content-Type".into(), kind.clone()),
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

pub fn config() -> Config {
    let mut config = Config::new(Path::new("/data"), Path::new("/run"), Path::new("/assets"));
    config.idle_exit_ms = Some(0);
    // The fake guest's address is no address: published ports go the `dial` road.
    config.relay_via_vm = false;
    config
}

/// An engine over a simulated disk and a fake guest.
pub fn engine(fs: &SimFs, world: &Arc<World>, config: Config) -> Arc<Engine<SimFs>> {
    Engine::open(
        config,
        fs.clone(),
        Arc::new(FakeVmm(Arc::clone(world))),
        Box::new(Registry::new("no")),
    )
    .unwrap()
}

/// Waits (briefly, on the wall clock: the engine's threads are real) until `done`.
pub fn eventually(what: &str, done: impl Fn() -> bool) {
    for _ in 0..2000 {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("never happened: {what}");
}
