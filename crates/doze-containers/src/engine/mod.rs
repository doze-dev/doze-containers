//! The engine: what the control protocol and the Docker socket both ask, done once.
//!
//! One [`Engine`] per daemon. Its state is behind one mutex that is never held across a call to the agent, a
//! registry or a client; each container has a lock of its own that serialises the operations on it (two
//! `start`s, a `stop` during a `start`). Everything that waits (a `wait`, a `stop`'s grace) waits on one
//! condition variable that every change of a container signals.

pub(crate) mod balloon;
pub use commit::CommitSpec;
mod binds;
mod commit;
mod convert;
#[cfg(test)]
pub(crate) use convert::STREAMED;
mod exec;
mod exits;
mod files;
mod health;
mod hosted;
pub use hosted::{HOST_BRIDGE, HOST_BRIDGE_PREFIX};
pub mod hub;
mod images;
pub mod life;
mod listen;
pub mod net;
mod net_ops;
mod ports;
mod push;
mod reclaim;
mod reconcile;
mod remove;
mod rmi;
mod saveload;
mod sleep;
mod start;
mod timers;
mod udp;
mod views;
mod vm;
mod volumes;
mod watch;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use doze_containers_policy::{Service, Vm, WarmWindow};
use doze_containers_proto::control::{Exec, Sleep};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_fs::fs::Fs;
use doze_oci::{BlobStore, ImageConfig, Transport};
use doze_runspec::{ContainerRequest, Health, RestartState};

use crate::agent::Agent;
use crate::config::Config;
use crate::logs::Logs;
use crate::state::images::{clear_staging, settle};
use crate::state::{ContainerRecord, DockerEvent, Happening, Store, What};
use crate::util::now_nanos;
use crate::vmm::Vmm;

pub use exec::ExecView;
pub use hub::Hub;
pub use images::PullEvent;
pub use push::PushEvent;
pub use rmi::BuildCachePrune;
pub use timers::Timers;

/// What this machine's wakes cost, measured on it (UX section 8, point 5): kept in `calibration.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Calibration {
    /// The last wakes, in milliseconds, oldest first; at most twenty.
    pub wake_ms: Vec<u64>,
    /// The warm VM's footprint with nothing running, as last sampled.
    pub warm_bytes: Option<u64>,
}

impl Calibration {
    /// The median of the kept wakes.
    #[must_use]
    pub fn wakes_in_ms(&self) -> Option<u64> {
        let mut sorted = self.wake_ms.clone();
        sorted.sort_unstable();
        sorted.get(sorted.len() / 2).copied()
    }
}

/// What `container.create` needs, in the engine's own terms: the control protocol's `Create` and what only a
/// Docker client says.
#[derive(Debug, Clone, Default)]
pub struct CreateSpec {
    /// The name; `None` and the engine makes one up.
    pub name: Option<String>,
    /// The image: a reference or a digest.
    pub image: String,
    /// What to run and how.
    pub request: ContainerRequest,
    /// When it sleeps.
    pub sleep: Sleep,
    /// The stack it belongs to.
    pub stack: Option<String>,
    /// Remove it when it exits.
    pub auto_remove: bool,
    /// The Docker client's create body, kept for `inspect`.
    pub docker: Option<serde_json::Value>,
    /// Bind sources that must exist (`--mount`); a missing `-v` source is made instead.
    pub bind_must_exist: std::collections::BTreeSet<String>,
}

/// What the engine keeps about a container while the daemon lives and does not write down.
#[derive(Debug, Default)]
pub(crate) struct Runtime {
    /// Counts the container's starts: a timer set for one start does nothing after the next.
    pub generation: u64,
    /// The agent's ticket of the running first process.
    pub ticket: Option<StreamTicket>,
    /// Its process id in the guest.
    pub pid: u32,
    /// When it last started, on this daemon's clock.
    pub started: Option<Instant>,
    /// Its restart policy's memory.
    pub restart: RestartState,
    /// Its health, when it has a check.
    pub health: Option<Health>,
    /// Its sleep policy, when it sleeps.
    pub service: Option<Service>,
    /// Frozen by the sleep policy (not by the user's `pause`).
    pub frozen: bool,
    /// Connections being carried to its published ports right now: it does not sleep under them.
    pub carrying: u32,
    /// `stop` was asked and its exit has not been seen yet.
    pub stopping: bool,
    /// Whether it has a DNS server of its own (it is on a user-defined network).
    pub embedded_dns: bool,
    /// The host ports its listeners hold, kept while it sleeps so that a wake binds the same ones.
    pub bound: Vec<doze_runspec::net::Published>,
    /// The hub's run number of the current process: what an exit waits for.
    pub run: u64,
    /// How many times it has exited while this daemon watched.
    pub exits: u64,
}

/// An exec: made, perhaps started, perhaps ended.
#[derive(Debug, Clone)]
pub(crate) struct ExecState {
    pub container: String,
    pub spec: Exec,
    pub ticket: StreamTicket,
    pub running: bool,
    pub pid: u32,
    pub exit_code: Option<i32>,
    pub detach_keys: Vec<u8>,
    /// When it was made (milliseconds since the epoch): the oldest finished ones are forgotten first.
    pub made_ms: u64,
    /// The client asked for its standard input (Docker's `AttachStdin`); without it the process reads nothing.
    pub stdin: bool,
}

/// What a control-protocol stream ticket opens.
#[derive(Debug, Clone)]
pub enum Ticket {
    /// A container's log.
    Logs {
        /// The container's id.
        container: String,
        /// Stay open for more.
        follow: bool,
        /// Only this many records from the end.
        tail: Option<u64>,
    },
    /// A container's first process.
    Attach {
        /// The container's id.
        container: String,
    },
    /// An exec, by its id.
    Exec {
        /// The exec's id.
        exec: String,
    },
}

pub(crate) struct Inner<F: Fs> {
    pub store: Store<F>,
    pub vm: Vm,
    pub agent: Option<Arc<dyn Agent>>,
    pub step: Option<String>,
    pub problem: Option<Fault>,
    pub runtime: HashMap<String, Runtime>,
    pub hubs: HashMap<String, Arc<Hub>>,
    pub locks: HashMap<String, Arc<Mutex<()>>>,
    pub execs: BTreeMap<String, ExecState>,
    pub tickets: HashMap<String, Ticket>,
    /// Containers the agent holds a prepared root for.
    pub held: HashSet<String>,
    pub subscribers: Vec<Sender<Arc<Happening>>>,
    pub configs: HashMap<String, Arc<ImageConfig>>,
    /// Clients connected, and things in flight that are nobody's connection (a pull, a start).
    pub busy: u32,
    pub last_use_ms: u64,
    pub clock_set: Option<(Instant, std::time::SystemTime)>,
    pub volumes_bytes: u64,
    pub containers_bytes: u64,
    /// The exit codes of containers removed a moment ago, for a `wait` that outlives its container.
    pub departed: HashMap<String, i32>,
    /// Each volume's size as the agent last measured it.
    pub volume_sizes: HashMap<String, u64>,
    /// When each reference was last resolved at its registry.
    pub asked: HashMap<String, Instant>,
    /// Why the next wake happens, said by whoever is about to ask for the VM.
    pub wake_cause: Option<String>,
    /// The last real wakes' milliseconds and the warm VM's footprint: what `status` quotes for this machine.
    pub calibration: Calibration,
    /// The balloon is inflated right now (a reclaim is under way): a start lets it go first.
    pub reclaiming: bool,
    /// The balloon inflated now is a reclaim under load (it keeps headroom, and starts do not let it go).
    pub reclaim_under_load: bool,
    /// The heartbeat runs ([`Engine::heartbeat`]).
    pub heartbeating: bool,
    /// The continuous balloon's ticks run ([`Engine::start_balloon`]).
    pub ballooning: bool,
    /// Exits that came before their start had recorded the process, by ticket ([`Engine::exited`]).
    pub early_exits: HashMap<String, (i32, bool)>,
    /// Containers whose ports on the Mac are being let go ([`Engine::close_ports`]).
    pub ports_closing: std::collections::HashSet<String>,
    /// Addresses of published ports this engine let go of, and when ([`Engine::close_ports`]): bound again
    /// soon after, one the kernel has not let go of yet is tried again.
    pub ports_let_go: HashMap<std::net::SocketAddr, Instant>,
    /// What the continuous balloon lets the guest keep, in MB; `None`, all of it.
    pub balloon_mb: Option<u64>,
    /// No shrinking until then: the guest was short of memory.
    pub balloon_hold_off: Option<Instant>,
    /// The directories of the Mac the VM's bind device shows, by host path.
    pub shares: binds::Shares,
    /// Starts in flight: no reclaim while one is.
    pub starting: u32,
    /// When the last reclaim began.
    pub last_reclaim_at: Option<Instant>,
    /// What the last reclaim gave back.
    pub last_reclaim: Option<doze_containers_proto::control::ReclaimView>,
    /// The Mac's memory pressure as the warm window was last told it.
    pub host_pressure: Option<doze_containers_policy::Pressure>,
    /// A container has run since the guest's freed memory was last asked back.
    pub touched: bool,
    /// Networks whose bridge the agent has.
    pub guest_nets: HashSet<String>,
    /// The firewall policy the agent was last sent.
    pub policy_sent: Option<doze_runspec::net::Policy>,
    /// What the VM's own interface got from the Mac.
    pub uplink: Option<doze_containers_proto::guest::UplinkInfo>,
    /// `Config::hosted`, where the plans are made.
    pub hosted: bool,
    /// The listeners on the Mac of each container's published ports.
    pub listeners: HashMap<String, Vec<listen::Bound>>,
}

impl<F: Fs> Inner<F> {
    fn new(store: Store<F>, vm: Vm, calibration: Calibration) -> Self {
        Self {
            store,
            vm,
            agent: None,
            hosted: false,
            step: None,
            problem: None,
            runtime: HashMap::new(),
            hubs: HashMap::new(),
            locks: HashMap::new(),
            execs: BTreeMap::new(),
            tickets: HashMap::new(),
            held: HashSet::new(),
            subscribers: Vec::new(),
            configs: HashMap::new(),
            busy: 0,
            last_use_ms: crate::util::now_ms(),
            clock_set: None,
            volumes_bytes: 0,
            containers_bytes: 0,
            departed: HashMap::new(),
            volume_sizes: HashMap::new(),
            asked: HashMap::new(),
            wake_cause: None,
            calibration,
            reclaiming: false,
            reclaim_under_load: false,
            heartbeating: false,
            ballooning: false,
            early_exits: HashMap::new(),
            ports_closing: std::collections::HashSet::new(),
            ports_let_go: HashMap::new(),
            balloon_mb: None,
            balloon_hold_off: None,
            touched: false,
            starting: 0,
            shares: binds::Shares::new(),
            last_reclaim_at: None,
            last_reclaim: None,
            host_pressure: None,
            guest_nets: HashSet::new(),
            policy_sent: None,
            uplink: None,
            listeners: HashMap::new(),
        }
    }
}

/// See the module documentation.
pub struct Engine<F: Fs> {
    /// The settings it was opened with.
    pub config: Config,
    pub(crate) fs: F,
    /// The registry over the engine's own blob store: one store, two ways in.
    pub(crate) registry: doze_registry::Registry<F>,
    pub(crate) logs: Logs<F>,
    pub(crate) vmm: Arc<dyn Vmm>,
    pub(crate) transport: Box<dyn Transport + Send + Sync>,
    /// What pushes go out through, when the daemon gave one.
    pub(crate) upload: std::sync::OnceLock<Box<dyn crate::transport::Upload + Send + Sync>>,
    pub(crate) timers: Arc<Timers>,
    pub(crate) inner: Mutex<Inner<F>>,
    pub(crate) changed: Condvar,
    /// Whether requests may be served: false from `hold_until_resumed` until `resume` has ended.
    resumed: std::sync::atomic::AtomicBool,
    pub(crate) waking: Mutex<()>,
    /// The stages of the wake in progress and when each ended: written to the daemon's log by the start that
    /// caused it, so that where a cold start's time goes is known.
    pub(crate) stages: Mutex<Vec<(&'static str, Instant)>>,
    pub(crate) pulling: Mutex<()>,
    /// FSEvents on the shared directories, told to the agent.
    pub(crate) watch: Mutex<watch::Watch>,
}

impl<F: Fs> std::fmt::Debug for Engine<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// A disk error as a fault.
pub(crate) fn host(e: impl std::fmt::Display) -> Fault {
    Fault::new(ErrorCode::Host, e.to_string())
}

pub(crate) fn fault(code: ErrorCode, message: impl Into<String>) -> Fault {
    Fault::new(code, message)
}

impl<F: Fs> Engine<F> {
    /// Opens the engine over its data directory: the state, the blob store, the logs. Starts nothing.
    ///
    /// # Errors
    /// The disk refuses, or the state is not what this engine wrote.
    pub fn open(
        config: Config,
        fs: F,
        vmm: Arc<dyn Vmm>,
        transport: Box<dyn Transport + Send + Sync>,
    ) -> io::Result<Arc<Self>> {
        let mut store = Store::open(fs.clone(), &config.state())?;
        let registry = doze_registry::Registry::open(
            fs.clone(),
            &config.store(),
            doze_registry::Config::default(),
            doze_registry::SystemClock,
        )
        .map_err(io::Error::other)?;
        let blobs = registry.blobs();
        doze_fs::fs::create_dirs_durably(&fs, &config.layers())?;
        clear_staging(&fs, &config.layers())?;
        settle(&mut store, blobs, &config.layers(), None)?;
        volumes::default_networks(&mut store)?;
        // On a Linux host the default bridge is moved off Docker's name and range, once.
        if config.hosted
            && hosted::localize_default_bridge(&mut store.net.state, &crate::host::routes())
        {
            store.save_net(true)?;
        }
        let bridge_id = store
            .networks
            .get("bridge")
            .map(|n| n.id.clone())
            .unwrap_or_default();
        if let Some(bridge) = store
            .net
            .state
            .networks
            .iter_mut()
            .find(|n| n.is_default_bridge() && n.id.len() != 64)
        {
            bridge.id = bridge_id;
            store.save_net(true)?;
        }
        let logs = Logs::open(fs.clone(), &config.logs(), config.log_bytes)?;
        let calibration = doze_fs::fs::read_file(&fs, &config.state().join("calibration.json"))?
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let vm = Vm::new(WarmWindow::For(config.warm_ms));
        let engine = Arc::new(Self {
            fs,
            registry,
            logs,
            vmm,
            transport,
            upload: std::sync::OnceLock::new(),
            timers: Timers::start(),
            inner: Mutex::new(Inner {
                hosted: config.hosted,
                ..Inner::new(store, vm, calibration)
            }),
            changed: Condvar::new(),
            resumed: std::sync::atomic::AtomicBool::new(true),
            waking: Mutex::new(()),
            stages: Mutex::new(Vec::new()),
            watch: Mutex::new(watch::Watch::default()),
            pulling: Mutex::new(()),
            config,
        });
        Ok(engine)
    }

    /// Notes the end of a stage of a wake, if one is being timed.
    pub(crate) fn stage(&self, name: &'static str) {
        let mut stages = self.stages.lock().unwrap_or_else(PoisonError::into_inner);
        if !stages.is_empty() {
            stages.push((name, Instant::now()));
        }
    }

    /// The blob store: the engine's and the registry's, one instance.
    pub(crate) fn blobs(&self) -> &BlobStore<F> {
        self.registry.blobs()
    }

    /// From now until [`Engine::resume`] has ended, a request waits before it is served
    /// ([`Engine::wait_resumed`]). A daemon calls it before it listens: a request that came in the first moment
    /// of a daemon that came back (socket activation starts it for that request) found containers the agent
    /// still runs not yet taken over, and `docker exec` of one answered "is not running" (409), seen on Linux.
    pub fn hold_until_resumed(&self) {
        self.resumed
            .store(false, std::sync::atomic::Ordering::Release);
    }

    /// Waits until the engine has taken up what a daemon before it left (at most `most`).
    pub fn wait_resumed(&self, most: std::time::Duration) {
        if self.resumed.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        let until = Instant::now() + most;
        let mut inner = self.lock();
        while !self.resumed.load(std::sync::atomic::Ordering::Acquire) && Instant::now() < until {
            inner = self
                .changed
                .wait_timeout(inner, std::time::Duration::from_millis(50))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// `resume` has ended: requests are served.
    pub(crate) fn resumed(&self) {
        self.resumed
            .store(true, std::sync::atomic::Ordering::Release);
        let _inner = self.lock();
        self.changed.notify_all();
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Inner<F>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The lock that serialises operations on one container.
    pub(crate) fn container_lock(&self, id: &str) -> Arc<Mutex<()>> {
        Arc::clone(self.lock().locks.entry(id.to_owned()).or_default())
    }

    /// Records that something happened and tells everyone listening.
    pub(crate) fn emit(&self, inner: &mut Inner<F>, what: What, docker: Option<DockerEvent>) {
        let at = u64::try_from(now_nanos()).unwrap_or(u64::MAX);
        let Ok(event) = inner.store.events.append(at, what, docker) else {
            return;
        };
        let event = Arc::new(event);
        inner
            .subscribers
            .retain(|tx| tx.send(Arc::clone(&event)).is_ok());
    }

    /// A container's event, with Docker's name for it and the attributes Docker gives it.
    pub(crate) fn emit_container(
        &self,
        inner: &mut Inner<F>,
        record: &ContainerRecord,
        action: &str,
    ) {
        let mut attributes = record.request.labels.clone();
        attributes.insert("image".into(), record.image.clone());
        attributes.insert("name".into(), record.name.clone());
        if action == "die" {
            attributes.insert("exitCode".into(), record.exit_code.unwrap_or(0).to_string());
        }
        let docker = DockerEvent {
            kind: "container".into(),
            action: action.to_owned(),
            id: record.id.clone(),
            attributes,
        };
        let what = if action == "destroy" {
            What::ContainerRemoved {
                id: record.id.clone(),
            }
        } else {
            What::Container {
                id: record.id.clone(),
            }
        };
        self.emit(inner, what, Some(docker));
        self.changed.notify_all();
    }

    /// Everything that happens from now on, and what the log still holds from `since` on.
    pub fn subscribe(&self, since: Option<u64>) -> (Vec<Happening>, Receiver<Arc<Happening>>) {
        let (tx, rx) = channel();
        let mut inner = self.lock();
        let past = since
            .map(|s| inner.store.events.since(s))
            .unwrap_or_default();
        inner.subscribers.push(tx);
        (past, rx)
    }

    /// The id of the container a client names: its id, its name (with or without Docker's slash), or a prefix
    /// of its id that fits no other.
    ///
    /// # Errors
    /// `not-found`, or `invalid` for a prefix that fits several, in Docker's words.
    pub fn resolve(&self, name: &str) -> Result<String, Fault> {
        resolve(&self.lock(), name)
    }

    /// Says why the VM is about to be needed, for the wake's event. The last to say so before a wake is the cause.
    pub fn because(&self, cause: impl Into<String>) {
        let mut inner = self.lock();
        if inner.agent.is_none() {
            inner.wake_cause = Some(cause.into());
        }
    }

    /// Starts the wake now, on a thread of its own, for a request that is very likely to need the VM in a moment
    /// (UX section 8, point 3). Does nothing if the VM is up or already waking.
    pub fn wake_early(self: &Arc<Self>, cause: &str) {
        if self.lock().vm.state() != doze_containers_policy::VmState::Stopped {
            return;
        }
        self.because(format!("early, for {cause}"));
        let engine = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("early-wake".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                let _ = engine.agent();
            });
    }

    /// A client connected, or something began that must keep the daemon alive. Pair with [`Engine::idle`].
    pub fn busy(&self) {
        let mut inner = self.lock();
        inner.busy += 1;
        inner.last_use_ms = crate::util::now_ms();
    }

    /// The other half of [`Engine::busy`].
    pub fn idle(&self) {
        let mut inner = self.lock();
        inner.busy = inner.busy.saturating_sub(1);
        inner.last_use_ms = crate::util::now_ms();
    }

    /// A stream ticket of the control protocol: the right to open one stream, once.
    ///
    /// # Errors
    /// The system's random generator cannot be read.
    pub fn issue(&self, ticket: Ticket) -> Result<StreamTicket, Fault> {
        let name = crate::util::random_hex(16).map_err(host)?;
        self.lock().tickets.insert(name.clone(), ticket);
        Ok(StreamTicket(name))
    }

    /// The same under a name the caller chose (an exec's own ticket, so that the event of its end names it).
    pub fn issue_as(&self, name: &StreamTicket, ticket: Ticket) {
        self.lock().tickets.insert(name.0.clone(), ticket);
    }

    /// Takes a ticket: it opens nothing a second time.
    #[must_use]
    pub fn redeem(&self, ticket: &StreamTicket) -> Option<Ticket> {
        self.lock().tickets.remove(&ticket.0)
    }

    /// The hub of a container: where its output is shared out and its input comes in.
    pub(crate) fn hub(&self, id: &str) -> Arc<Hub> {
        Arc::clone(self.lock().hubs.entry(id.to_owned()).or_default())
    }
}

pub(crate) fn resolve<F: Fs>(inner: &Inner<F>, name: &str) -> Result<String, Fault> {
    let containers = &inner.store.containers;
    if containers.contains_key(name) {
        return Ok(name.to_owned());
    }
    let bare = name.strip_prefix('/').unwrap_or(name);
    if let Some(found) = containers.values().find(|c| c.name == bare) {
        return Ok(found.id.clone());
    }
    let mut matches = containers
        .keys()
        .filter(|id| !name.is_empty() && id.starts_with(name));
    match (matches.next(), matches.next()) {
        (Some(id), None) => Ok(id.clone()),
        (Some(_), Some(_)) => Err(fault(
            ErrorCode::Invalid,
            format!("multiple IDs found with provided prefix: {name}"),
        )),
        _ => Err(fault(
            ErrorCode::NotFound,
            format!("No such container: {name}"),
        )),
    }
}

#[cfg(test)]
pub(crate) fn balloon_next_for_tests(current_mb: u64, used_mb: u64, whole_mb: u64) -> Option<u64> {
    balloon::next_target(current_mb, used_mb, whole_mb)
}
