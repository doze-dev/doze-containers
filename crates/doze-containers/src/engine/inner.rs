//! What the engine holds in memory behind its one lock, and what it keeps about each container and exec while
//! the daemon lives.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use doze_containers_policy::{Service, Vm};
use doze_containers_proto::control::Exec;
use doze_containers_proto::{Fault, StreamTicket};
use doze_fs::fs::Fs;
use doze_oci::ImageConfig;
use doze_runspec::{Health, RestartState};

#[cfg(doc)]
use super::Engine;
use super::{Hub, Ticket, binds, listen};
use crate::agent::Agent;
use crate::state::{Happening, Store};
use doze_containers_proto::ErrorCode;

use super::fault;

/// What this machine's wakes cost, measured on it: kept in `calibration.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Calibration {
    /// The last wakes, in milliseconds, oldest first; at most twenty.
    pub wake_ms: Vec<u64>,
    /// The warm VM's footprint with nothing running, as last sampled.
    pub warm_bytes: Option<u64>,
    /// The VM's last wake: what a client that connects later is told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_wake: Option<crate::state::WakeRecord>,
    /// The last whole waits of a connection to a sleeping container's published port while the VM slept too
    /// (the VM's wake and the container's start together), in milliseconds, oldest first; at most twenty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connect_ms: Vec<u64>,
}

impl Calibration {
    /// The median of the kept wakes.
    #[must_use]
    pub fn wakes_in_ms(&self) -> Option<u64> {
        median(&self.wake_ms)
    }

    /// The median of the kept waits of a connection that woke a container and the VM.
    #[must_use]
    pub fn connect_wakes_in_ms(&self) -> Option<u64> {
        median(&self.connect_ms)
    }

    /// One more such wait; the oldest goes past twenty.
    pub(crate) fn connected(&mut self, took_ms: u64) {
        self.connect_ms.push(took_ms);
        let extra = self.connect_ms.len().saturating_sub(20);
        self.connect_ms.drain(..extra);
    }
}

fn median(of: &[u64]) -> Option<u64> {
    let mut sorted = of.to_vec();
    sorted.sort_unstable();
    sorted.get(sorted.len() / 2).copied()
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
    /// When the one timer set for its sleep policy fires (milliseconds since the epoch); `None`: none is set.
    /// A timer that fires and is not this one does nothing ([`Engine::schedule_service`]).
    pub service_timer: Option<u64>,
    /// Its sleep policy's timer found it in use and set no other: the end of that use starts its idle time.
    pub used_when_due: bool,
    /// Frozen by the sleep policy (not by the user's `pause`).
    pub frozen: bool,
    /// Connections being carried to its published ports right now: it does not sleep under them.
    pub carrying: u32,
    /// Clients attached to it that can type into it right now: it does not sleep under them either.
    pub typing: u32,
    /// Its failed exits, as the "keeps exiting" rule counts them.
    pub failures: doze_containers_policy::Exits,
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
    /// It sleeps and is being woken right now: the wake's cause. It reads `waking` meanwhile.
    pub waking: Option<String>,
    /// Its memory in bytes as the agent last said it in a `stats` the engine asked for, and when: of this run.
    pub memory: Option<(u64, Instant)>,
    /// When a change of its use (a connection, the idle clock) was last told ([`Engine::tell_use`]).
    pub use_told: Option<Instant>,
    /// A change of its use waits to be told once [`super::sleep::USE_TOLD`] is up.
    pub use_pending: bool,
    /// Uses under way that wake a container of its group, itself perhaps (`peers.rs`): it is kept up until they are over.
    pub wanted: u32,
    /// What it was as it was last put to sleep, from then until somebody has waited for it to be back (`peers/back.rs`).
    pub returning: Option<super::peers::Returning>,
    /// A look is due because a neighbour keeps it awake (`peers.rs`): one timer, however often it is asked.
    pub held: bool,
    /// The TCP ports it listens on as the agent last said them, and when it was asked ([`Engine::look_listening`]).
    /// Kept while it sleeps (its last known list), and replaced at the next look of a later run.
    pub listening: Option<(super::listening::Heard, Instant)>,
    /// The ports of this run that listen on its loopback alone, and since when.
    pub alone: super::listening::Alone,
    /// The run whose log says that a port listens on the loopback alone (`ports/held.rs`).
    pub alone_told: Option<u64>,
    /// Whether this run is ready, and what is probed until it is (`ready.rs`).
    pub ready: super::ready::Run,
    /// The run whose log says that no more clients may wait for it (`ports/held.rs`).
    pub full_told: Option<u64>,
    /// What this run binds from the Mac (`binds/replaced.rs`).
    pub binds: Vec<super::binds::Bound>,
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
    /// The engine's own look at the container (a readiness or health probe): it keeps nothing awake.
    pub probe: bool,
}

impl ExecState {
    /// Whether it is a use of its container right now: it runs, and somebody asked for it.
    pub(crate) fn in_use(&self) -> bool {
        self.running && !self.probe
    }

    /// Whether it is a look of the engine's own at that container with that command, which runs.
    pub(crate) fn probes(&self, id: &str, argv: &[String]) -> bool {
        self.probe && self.running && self.container == id && self.spec.argv == argv
    }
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
    /// The volumes the guest of this boot said it has; none, it was not asked (`there.rs`).
    pub guest_volumes: Option<Arc<std::collections::BTreeSet<String>>>,
    /// Volumes being removed (`removing.rs`).
    pub removing: std::collections::BTreeSet<String>,
    /// Everyone listening to events, each under the number its subscription got.
    pub subscribers: Vec<(u64, Sender<Arc<Happening>>)>,
    /// The number of the last subscription.
    pub subscribed: u64,
    pub configs: HashMap<String, Arc<ImageConfig>>,
    /// How often the engine was asked to stop: nothing is woken after that for a use that came before (`rouse.rs`'s
    /// [`super::Came`]).
    pub stops: u64,
    /// Clients connected, and things in flight that are nobody's connection (a pull, a start).
    pub busy: u32,
    pub last_use_ms: u64,
    pub clock_set: Option<(Instant, std::time::SystemTime)>,
    pub volumes_bytes: u64,
    /// What the engine's own volumes hold: the builder's cache, which no list of volumes shows.
    pub build_cache_bytes: u64,
    pub containers_bytes: u64,
    /// The exit codes of containers removed a moment ago, for a `wait` that outlives its container.
    pub departed: HashMap<String, i32>,
    /// Each volume's size as the agent last measured it.
    pub volume_sizes: HashMap<String, u64>,
    /// When each reference was last resolved at its registry: written by a pull that asked, and by nothing else.
    pub asked: HashMap<String, Instant>,
    /// The containers told, in their log, that their CPU limits were brought within the VM (`cpufit.rs`).
    pub cpu_fit_said: std::collections::HashSet<String>,
    /// Who is writing an image's blobs and layers: while there is one, nothing is collected
    /// (`images/writing.rs`).
    pub writers: usize,
    /// A collection was passed over for a writer: the last one to end makes it.
    pub collection_owed: bool,
    /// The mirrors that did not answer, and when: not asked again for a while (`images/mirrors.rs`).
    pub silent_mirrors: HashMap<String, Instant>,
    /// Why the next wake happens, said by whoever is about to ask for the VM.
    pub wake_cause: Option<String>,
    /// The control client that said it ([`crate::asker`]), if one did.
    pub wake_client: Option<String>,
    /// The daemon's own resident memory, as last measured.
    pub own: super::own::Own,
    /// The VM's last wake by this daemon, on the engine's clock: what a container's wake that waited for it
    /// takes its engine part from.
    pub vm_woke: Option<super::rouse::VmWoke>,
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
    /// Starts in flight, until the record says that the container runs: no reclaim while one is, and the engine's stop
    /// waits for them.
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
    /// What needs the person right now, oldest first ([`Engine::needs`]).
    pub needs: Vec<super::needs::Need>,
    /// The listeners on the Mac of each container's published ports.
    pub listeners: HashMap<String, Vec<listen::Bound>>,
    /// When the VM last became awake or asleep, as this daemon saw it (milliseconds since the epoch).
    pub vm_since_ms: Option<u64>,
    /// Why the VM last went to sleep before its warm window ran out; cleared when it wakes.
    pub slept_because: Option<String>,
    /// `engine.stop` with `exit` was done: the daemon exits now ([`Engine::exit_asked`]).
    pub exit_asked: bool,
    /// Told (one byte) when `exit_asked` is set, so the daemon's main thread, which sleeps on it, wakes then
    /// ([`Engine::set_exit_waker`]).
    pub exit_waker: Option<Box<dyn Fn() + Send>>,
    /// How many containers ran when the engine's state was last told (an `Engine` event); `None`: never told.
    /// A container's start or end that changes it tells the engine's state too (`status -w` counts them).
    pub told_running: Option<usize>,
    /// What was last told of the stock ([`Engine::retell`]).
    pub told: super::stock::Told,
    /// The stages of the start that last ended its timing ([`Engine::log_stages`]): taken by the wake that
    /// caused it.
    pub start_stages: Vec<(String, u64)>,
}

impl<F: Fs> Inner<F> {
    /// The containers running now, as the engine's state counts them: running or paused, and not asleep.
    pub(crate) fn running(&self) -> usize {
        self.store
            .containers
            .values()
            .filter(|c| {
                matches!(
                    c.phase,
                    crate::state::Phase::Running | crate::state::Phase::Paused
                ) && !c.asleep
            })
            .count()
    }

    pub(super) fn new(store: Store<F>, vm: Vm, calibration: Calibration) -> Self {
        let mut made = Self {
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
            removing: std::collections::BTreeSet::new(),
            guest_volumes: None,
            subscribers: Vec::new(),
            subscribed: 0,
            configs: HashMap::new(),
            busy: 0,
            last_use_ms: crate::util::now_ms(),
            clock_set: None,
            stops: 0,
            volumes_bytes: 0,
            build_cache_bytes: 0,
            containers_bytes: 0,
            departed: HashMap::new(),
            volume_sizes: HashMap::new(),
            asked: HashMap::new(),
            cpu_fit_said: std::collections::HashSet::new(),
            writers: 0,
            collection_owed: false,
            silent_mirrors: HashMap::new(),
            wake_cause: None,
            wake_client: None,
            own: super::own::Own::default(),
            vm_woke: None,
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
            needs: Vec::new(),
            listeners: HashMap::new(),
            vm_since_ms: None,
            slept_because: None,
            exit_asked: false,
            exit_waker: None,
            told_running: None,
            start_stages: Vec::new(),
            told: super::stock::Told::default(),
        };
        // What a client reads on connecting is the stock now; only what changes after is told.
        made.told = super::stock::Told::of(&made);
        made
    }
}

/// The id of the container a client names: its id, its name (with or without Docker's slash), or a prefix of its id
/// that fits no other.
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
