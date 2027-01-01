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

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, mpsc::Sender};
use std::time::Duration;
use std::{io::Write, os::unix::net::UnixStream, path::Path};

use doze_containers_proto::guest::{ContainerState, Event};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_fs::sim::SimFs;

use crate::agent::{Agent, AgentEvent};
use crate::config::Config;
use crate::engine::Engine;
use crate::vmm::{VmSize, VmStatus, Vmm};

mod agent;
mod dials;
mod ends;
mod execs;
pub mod guarded;
pub mod registry;
pub mod shares;
pub mod wakes;

pub use ends::{Ending, read_to_end};

use agent::FakeAgent;
pub use registry::Registry;

pub const IMAGE: &str = "registry.test/app:1";

/// Something a test has happen in the middle of a request.
pub type Then = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Held {
    state: Option<ContainerState>,
    ticket: Option<String>,
    exited: Option<(i32, bool)>,
    started: Option<std::time::Instant>,
}

#[derive(Default)]
pub struct State {
    pub vm_up: bool,
    /// The data disk's file has gone; the next boot makes one, with nothing on it.
    pub disk_missing: bool,
    pub boots: u32,
    pub stops: u32,
    pub deadline: Option<u64>,
    /// A deadline fired: the guest was asked to shut down and powers off at this time (the helper's grace).
    pub powers_off_at: Option<u64>,
    /// Every balloon target the engine set, in order (`None`: all memory back).
    pub balloons: Vec<Option<u32>>,
    /// The size the next VM starts with, and the size the one that is up (or the last one) started with.
    pub size_next: Option<VmSize>,
    pub size: Option<VmSize>,
    /// What the fake helper reports of the VM's memory, when set (else a footprint of 100 MB and nothing more).
    pub memory: Option<VmStatus>,
    /// Every process ends the moment it starts: its exit is sent before the answer to `start` (`true` on a fresh VM).
    pub ends_at_once: bool,
    /// Every process ends as its start is answered: its exit is sent from another thread, 0 to 300 us after the
    /// answer leaves (as an `echo` does on a warm VM), so that it races the engine's recording of the start.
    pub ends_racing: bool,
    /// Every exec's program cannot be run: the agent refuses it with this exit code, as for a missing `/bin/sh`.
    pub exec_fails: Option<u8>,
    /// A container's program listens this long after its start: a dial before then is refused unless it waits, and the
    /// agent says until then that nothing listens.
    pub listens_after: Option<std::time::Duration>,
    /// The exit codes of the next execs, each ending a moment after its start with `said` on its output; the last one
    /// is every later exec's too. Empty: an exec runs until the test ends it.
    pub exec_ends: std::collections::VecDeque<(i32, &'static str)>,
    /// An exec that runs is not ended by a kill (it waits for a disk that does not answer).
    pub exec_deaf: bool,
    /// What a server dialled by the readiness probe answers.
    pub http_answer: &'static str,
    /// Streams are sessions as on the agent's dial port: frames both ways, carried on the guest's side by the
    /// agent's own relay; and the guest's end of the connection is never closed (as when the framework loses a
    /// half-close), so that only the end frames can end a stream.
    pub framed: bool,
    /// The guest's ends of framed streams, kept open.
    pub wires: Vec<UnixStream>,
    /// Tickets of processes that have ended: their stream, opened later, is at its end at once.
    ended: std::collections::HashSet<String>,
    /// The extended attributes of a path of `writable`, as `archive-get` sends them.
    pub xattrs: HashMap<String, Vec<(String, Vec<u8>)>>,
    /// The writable layer `changes` and `archive-get` answer from: a path, what happened to it, and a file's
    /// contents (`None` for a directory).
    pub writable: Vec<(
        String,
        doze_containers_proto::guest::ChangeKind,
        Option<Vec<u8>>,
    )>,
    /// Archives waiting for their stream to be opened, by ticket.
    archives: HashMap<String, Vec<u8>>,
    /// Tickets of `archive-put`s whose stream is not open yet, and every archive unpacked so far.
    unpacks: std::collections::HashSet<String>,
    pub unpacked: Vec<Vec<u8>>,
    /// The signals sent to containers, in order.
    pub signals: Vec<(String, i32)>,
    /// Containers whose first process ignores SIGTERM.
    pub stubborn: Vec<String>,
    /// Containers whose first process has no handler for any signal but SIGKILL: the kernel throws the others away, and
    /// the agent says so when it is asked.
    pub deaf: Vec<String>,
    /// Containers whose first process has ended by itself with output that nobody reads: there is no process for a signal,
    /// and the exit is told once the kill lets the output go.
    pub unread: Vec<String>,
    /// Containers whose first process takes long to die once it is killed (it waits for a disk): [`World::exit`] ends it.
    pub dying: Vec<String>,
    /// Every signal is refused, the kill too.
    pub refuses_signals: bool,
    /// What the agent's next looks at whether a signal would be heard come to, before it answers by `deaf`: `Some(false)`
    /// that it would not, `None` that the look could not tell.
    pub looks: std::collections::VecDeque<Option<bool>>,
    /// The ports one container listens on, in place of `listening`'s.
    pub listening_of: HashMap<String, Vec<u16>>,
    /// The container of every `start`, in order.
    pub started: Vec<String>,
    /// Every request the agent got, by name.
    pub calls: Vec<String>,
    /// The container that has each volume mounted, by the volume's name.
    pub mounted: std::collections::BTreeMap<String, String>,
    /// The requests of this name the agent answers with an error.
    pub failing: Option<&'static str>,
    /// Run once, in the middle of the agent's next request of this name (before it answers): what happens to the
    /// engine while a request is in flight, without a clock.
    pub at_call: Option<(&'static str, Then)>,
    /// Run once, as the helper is told of the bind device's next set and before it opens any folder of it.
    pub at_binds: Option<Then>,
    /// What the engine wants called when a full flush of the disk fails, and whether every flush is to be a full one.
    pub at_failed_flush: Option<Box<dyn FnOnce(String) + Send>>,
    pub full_flush: bool,
    /// Run once, in the middle of the helper's next stop of the VM (before it is down).
    pub at_stop: Option<Then>,
    /// The firewall policy the agent holds (the last one it applied), and how long applying one takes.
    pub firewall: Option<doze_runspec::net::Policy>,
    pub firewall_ms: u64,
    pub volumes: Vec<String>,
    /// What a volume holds, as the agent measures it when sizes are asked for (unset: not measured).
    pub volume_bytes: HashMap<String, u64>,
    /// The bridges the agent was told to make.
    pub networks: Vec<String>,
    /// The layer paths of every `prepare`, in order.
    pub layers: Vec<String>,
    /// Every `release`, in order, whether the agent held the container or not: the container and the volumes
    /// named.
    pub released: Vec<(String, Vec<String>)>,
    /// How many of the next releases the agent refuses, because an exec of the container is still ending.
    pub refuses_release: u32,
    /// The same of the next starts.
    pub refuses_start: u32,
    /// The ports every running container listens on, as an agent with the `listening` feature says (`None`: without it).
    pub listening: Option<Vec<u16>>,
    /// The ports every running container listens on its loopback alone, as an agent with the `listeners` feature
    /// says (`None`: without it). Its open ports are `listening`'s.
    pub loopback: Option<Vec<u16>>,
    /// How many `stats` requests the agent answered.
    pub stats_asked: u64,
    /// The containers' programs use no CPU of their own: not even the millisecond for each `stats`.
    pub cpu_idle: bool,
    /// They use one CPU all the time, from the next `stats` on.
    pub cpu_busy: bool,
    /// The CPU time each exec takes, in microseconds, counted with its container's.
    pub exec_cpu_usec: u64,
    /// CPU time used so far beside a millisecond for each `stats`, and when it was last asked for.
    pub cpu_used: (u64, Option<std::time::Instant>),
    /// Bytes the containers have written to the disk (`None`: the guest does not count them).
    pub written: Option<u64>,
    /// The last `start` request, as its wire JSON.
    pub last_start: Option<serde_json::Value>,
    /// The bind device and the agent's shares.
    pub shares: shares::Shares,
    events: Option<Sender<AgentEvent>>,
    missed: Vec<Event>,
    held: BTreeMap<String, Held>,
    execs: HashMap<String, String>,
    /// Dials made and not opened yet, by ticket.
    dials: HashMap<String, dials::Waits>,
    /// The agent's dial port, when it has one ([`World::give_dial_port`]).
    dial_port: Option<std::sync::Arc<crate::handover::Handover>>,
    /// Whether the agent on it knows windows (`doze_session::FEATURE`).
    windows: bool,
    /// How many dials wait in the agent for a port to listen, now and at most.
    pub dialling: usize,
    pub dialling_most: usize,
    pub streams: HashMap<String, UnixStream>,
    /// The engine's ends of sessions made before they are opened, by ticket (`World::socket_connection`).
    waiting: HashMap<String, UnixStream>,
}

/// The fake guest: what the agent holds, and whether the VM is up.
#[derive(Default)]
pub struct World {
    pub state: Mutex<State>,
}

/// A container's first process, as `top` lists it.
fn first_process() -> doze_containers_proto::guest::ProcessInfo {
    doze_containers_proto::guest::ProcessInfo {
        pid: 42,
        container_pid: 1,
        ppid: 1,
        uid: 0,
        gid: 0,
        state: "S".into(),
        tty: None,
        cpu_usec: 0,
        start_unix_secs: 0,
        command: vec!["bun".into(), "server.ts".into()],
        stdio: None,
    }
}

/// Freezes a container as its sleep policy does once it is idle, without the wait: the policy counts it frozen, then the
/// agent is asked.
pub fn doze(engine: &Engine<SimFs>, id: &str) {
    let agent = engine.lock().agent.clone().unwrap();
    if let Some(service) = engine
        .lock()
        .runtime
        .get_mut(id)
        .and_then(|r| r.service.as_mut())
    {
        let at = service.deadline().unwrap();
        assert_eq!(
            service.tick(at),
            Some(doze_containers_policy::ServiceAction::Freeze)
        );
    }
    engine.freeze_idle(id, &agent);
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
        Self::running_in(&self.state.lock().unwrap())
    }

    fn running_in(state: &State) -> Vec<String> {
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

    /// The agent loses a container's root (as an agent that came after the one that prepared it has).
    pub fn forget(&self, id: &str) {
        self.state.lock().unwrap().held.remove(id);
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
        Self::end(&mut self.state.lock().unwrap(), id, code, false);
    }

    /// The kernel kills the container's first process for want of memory.
    pub fn exit_oom(&self, id: &str) {
        Self::end(&mut self.state.lock().unwrap(), id, 137, true);
    }

    fn end(state: &mut State, id: &str, code: i32, oom: bool) {
        let Some(held) = state.held.get_mut(id) else {
            return;
        };
        let Some(ticket) = held.ticket.take() else {
            return;
        };
        held.state = Some(ContainerState::Exited);
        held.exited = Some((code, oom));
        state.streams.remove(&ticket);
        state.ended.insert(ticket.clone());
        let event = Event::Exited {
            container: id.to_owned(),
            stdio: StreamTicket(ticket),
            exit_code: code,
            oom,
            dropped_bytes: 0,
        };
        match &state.events {
            Some(events) => drop(events.send(AgentEvent::Guest(event))),
            None => state.missed.push(event),
        }
    }

    /// The ports a container's program listens on now: none before `listens_after`.
    fn heard(state: &State, id: &str) -> Vec<u16> {
        let started = state.held.get(id).and_then(|h| h.started);
        let late = state
            .listens_after
            .zip(started)
            .is_some_and(|(d, at)| at.elapsed() < d);
        let own = state.listening_of.get(id).or(state.listening.as_ref());
        let listening = own.cloned().unwrap_or_default();
        if late { Vec::new() } else { listening }
    }

    /// What `archive-get` of `path` answers: its stat, and a tar of it (a directory with what is under it).
    fn archive_of(
        state: &State,
        path: &str,
    ) -> Result<(doze_containers_proto::guest::PathStat, Vec<u8>), Fault> {
        let (_, _, contents) = state
            .writable
            .iter()
            .find(|(p, _, _)| p == path)
            .ok_or_else(|| {
                Fault::new(
                    ErrorCode::NotFound,
                    format!("Could not find the file {path} in container"),
                )
            })?;
        let base = path.rsplit('/').next().unwrap_or_default().to_owned();
        let mut out = tar::Builder::new(Vec::new());
        let mut add = |name: &str, contents: &Option<Vec<u8>>, at: &str| {
            let xattrs = state.xattrs.get(at).into_iter().flatten();
            let records: Vec<(String, &[u8])> = xattrs
                .map(|(k, v)| (format!("SCHILY.xattr.{k}"), v.as_slice()))
                .collect();
            out.append_pax_extensions(records.iter().map(|(k, v)| (k.as_str(), *v)))
                .unwrap();
            let mut header = tar::Header::new_gnu();
            match contents {
                Some(bytes) => {
                    header.set_entry_type(tar::EntryType::Regular);
                    header.set_size(bytes.len() as u64);
                    header.set_mode(0o644);
                    out.append_data(&mut header, name, &bytes[..]).unwrap();
                }
                None => {
                    header.set_entry_type(tar::EntryType::Directory);
                    header.set_size(0);
                    header.set_mode(0o755);
                    out.append_data(&mut header, format!("{name}/"), std::io::empty())
                        .unwrap();
                }
            }
        };
        add(&base, contents, path);
        if contents.is_none() {
            for (p, _, c) in &state.writable {
                if let Some(rest) = p.strip_prefix(&format!("{path}/")) {
                    add(&format!("{base}/{rest}"), c, p);
                }
            }
        }
        let stat = doze_containers_proto::guest::PathStat {
            name: base,
            size: contents.as_ref().map_or(0, |c| c.len() as u64),
            mode: if contents.is_some() {
                0o100_644
            } else {
                0o040_755
            },
            mtime_secs: 0,
            mtime_nanos: 0,
            link_target: String::new(),
        };
        Ok((stat, out.into_inner().unwrap()))
    }

    /// The guest says something unasked (`Event::Pressure`: it is short of memory; `Event::Disk`: its disk's level).
    pub fn event(&self, event: Event) {
        if let Some(events) = &self.state.lock().unwrap().events {
            let _ = events.send(AgentEvent::Guest(event));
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
            if std::mem::take(&mut state.disk_missing) {
                state.volumes.clear();
            }
            state.size = state.size_next;
            state.shares.reset();
            state.vm_up = true;
        }
        Ok(existed)
    }
    fn missing_disk(&self) -> Result<Option<std::path::PathBuf>, Fault> {
        let state = self.0.state.lock().unwrap();
        let missing = state.disk_missing && !state.vm_up;
        Ok(missing.then(|| "/data/vm/data.img".into()))
    }
    fn running(&self) -> bool {
        self.0.state.lock().unwrap().vm_up
    }
    fn set_size(&self, size: VmSize) {
        self.0.state.lock().unwrap().size_next = Some(size);
    }
    fn set_full_flush(&self, on: bool) {
        self.0.state.lock().unwrap().full_flush = on;
    }
    fn when_a_flush_fails(&self, then: Box<dyn FnOnce(String) + Send>) {
        self.0.state.lock().unwrap().at_failed_flush = Some(then);
    }
    fn size(&self) -> Option<VmSize> {
        self.0.state.lock().unwrap().size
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
        let memory = self.0.state.lock().unwrap().memory;
        self.running().then(|| {
            memory.unwrap_or(VmStatus {
                pid: 1,
                footprint_bytes: 100 << 20,
                started_ms: 1,
                ..VmStatus::default()
            })
        })
    }
    fn stop(&self, _grace: Duration) -> Result<(), Fault> {
        let mut state = self.0.state.lock().unwrap();
        if let Some(then) = state.at_stop.take() {
            drop(state);
            then();
            state = self.0.state.lock().unwrap();
        }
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
    fn balloon(&self, target_mb: Option<u32>) {
        self.0.state.lock().unwrap().balloons.push(target_mb);
    }
    fn set_binds(
        &self,
        dirs: &BTreeMap<String, String>,
        gone: &BTreeSet<String>,
    ) -> Result<bool, Fault> {
        let then = self.0.state.lock().unwrap().at_binds.take();
        if let Some(then) = then {
            then();
        }
        self.0.state.lock().unwrap().shares.set(dirs, gone)
    }
}

pub fn config() -> Config {
    let mut config = Config::new(Path::new("/data"), Path::new("/run"), Path::new("/assets"));
    config.idle_exit_ms = Some(0);
    // The fake guest's address is no address: published ports go the `dial` road.
    config.relay_via_vm = false;
    // A machine of a known size, whatever runs the tests: 16 GiB and 8 cores; the VM's own, 2 GiB and 4.
    config.machine_memory_mb = 16 * 1024;
    config.machine_cpus = 8;
    // Tests bind folders under the temporary directory, wherever this host keeps it.
    config.share_roots = std::fs::canonicalize(std::env::temp_dir())
        .into_iter()
        .collect();
    config
}

/// An engine over a simulated disk and a fake guest.
pub fn engine(fs: &SimFs, world: &Arc<World>, config: Config) -> Arc<Engine<SimFs>> {
    let engine = Engine::open(
        config,
        fs.clone(),
        Arc::new(FakeVmm(Arc::clone(world))),
        Box::new(Registry::new("no")),
    )
    .unwrap();
    ends::end_with_this_test(&engine, world);
    engine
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

/// How long a test waits for anything that should take a moment (a thread's end, a stream's end, an exit),
/// however loaded the machine: past it, the test fails and says what it waited for, instead of hanging.
pub const PATIENCE: Duration = Duration::from_secs(30);

/// Ends what a client sends to a server running in this process, so the server sees the request's end.
///
/// A server that has read what it needs may answer and close before this runs; on macOS the shutdown then fails
/// (ENOTCONN, "Socket is not connected": seen on macOS with a program that cannot run). There is nothing left to
/// end, and the answer is read next, so that is not a failure. Any other error is.
pub fn end_request(client: &UnixStream) {
    match client.shutdown(std::net::Shutdown::Write) {
        Err(e) if e.kind() != std::io::ErrorKind::NotConnected => panic!("ending the request: {e}"),
        _ => {}
    }
}

#[test]
fn a_request_to_a_server_that_has_already_closed_ends_without_a_failure() {
    let (client, server) = UnixStream::pair().unwrap();
    drop(server);
    end_request(&client);
    let (client, mut server) = UnixStream::pair().unwrap();
    end_request(&client);
    let mut rest = Vec::new();
    std::io::Read::read_to_end(&mut server, &mut rest).unwrap();
    assert!(rest.is_empty(), "the server sees the end of the request");
}

/// A thread's result, waited for at most [`PATIENCE`].
pub fn joined<T>(thread: std::thread::JoinHandle<T>, what: &str) -> T {
    let until = std::time::Instant::now() + PATIENCE;
    while !thread.is_finished() {
        assert!(
            std::time::Instant::now() < until,
            "not done within {PATIENCE:?}: {what}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    match thread.join() {
        Ok(value) => value,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// `work` on a thread of its own, its result waited for at most [`PATIENCE`] (for a blocking call that has no
/// bound of its own, such as a read of a stream with no read timeout).
pub fn within<T: Send + 'static>(what: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
    joined(std::thread::spawn(work), what)
}

/// The engine's `wait` for `name`, given up after [`PATIENCE`] (its `gone` then says the client left).
pub fn waited<F: doze_fs::fs::Fs>(
    engine: &Engine<F>,
    name: &str,
    what: crate::engine::life::WaitFor,
) -> Result<i32, Fault> {
    let until = std::time::Instant::now() + PATIENCE;
    engine
        .wait(name, what, &|| std::time::Instant::now() >= until)
        .inspect_err(|f| {
            assert!(
                f.code != ErrorCode::Cancelled,
                "{name} was not {what:?} within {PATIENCE:?}"
            );
        })
}
