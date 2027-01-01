//! The engine: what the control protocol and the Docker socket both ask, done once.
//!
//! One [`Engine`] per daemon. Its state is behind one mutex that is never held across a call to the agent, a
//! registry or a client; each container has a lock of its own that serialises the operations on it (two
//! `start`s, a `stop` during a `start`). Everything that waits (a `wait`, a `stop`'s grace) waits on one
//! condition variable that every change of a container signals.

pub(crate) mod balloon;
pub use commit::CommitSpec;
mod aside;
mod binds;
mod change;
mod clean;
pub mod clock;
mod closing;
mod commit;
mod convert;
mod cpufit;
mod create;
mod distribution;
#[cfg(test)]
pub(crate) use convert::STREAMED;
pub(crate) use volumes::stacks_own;
mod browse;
mod ending;
mod exec;
mod exits;
mod files;
mod health;
mod hosted;
mod hostnet;
pub(crate) use hosted::host_pools;
pub use hosted::{HOST_BRIDGE, HOST_BRIDGE_PREFIX};
pub mod hub;
mod images;
mod inner;
mod kill;
pub mod life;
mod listen;
pub(crate) mod listening;
#[cfg(target_os = "macos")]
pub(crate) mod names;
// No `.doze` names for containers on Linux (the registry is one person's; that engine is a system service).
#[cfg(not(target_os = "macos"))]
#[path = "names_off.rs"]
pub(crate) mod names;
pub mod needs;
pub mod net;
mod net_ops;
pub mod own;
mod peers;
mod ports;
mod push;
mod ready;
mod reclaim;
mod reconcile;
mod remove;
pub(crate) mod removing;
mod rmi;
mod rouse;
mod there;
pub(crate) use rouse::Came;
pub use rouse::{CONTAINER, ENGINE, Roused, Trigger, phase_of, roused};
mod saveload;
mod settings;
pub(crate) mod sleep;
mod stacked;
mod start;
pub(crate) use stacked::Down;
#[cfg(test)]
pub(crate) use stacked::STACK_CLIENT;
mod stock;

pub(crate) use inner::resolve;
mod tickets;
mod timers;
mod udp;
mod views;
mod vm;
mod volumes;
mod watch;

use std::io;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use doze_containers_policy::Vm;
use doze_containers_proto::control::Sleep;
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_oci::{BlobStore, Transport};
use doze_runspec::ContainerRequest;

use crate::config::Config;
use crate::logs::Logs;
use crate::state::images::{Collect, clear_staging, settle};
use crate::state::{ContainerRecord, DockerEvent, Happening, Store, What};
use crate::util::now_nanos;
use crate::vmm::Vmm;

pub use exec::{ExecView, HangsUp};
pub use hub::Hub;
pub use images::{LayerStep, PullEvent};
pub use inner::Calibration;
pub(crate) use inner::{ExecState, Inner, Runtime};
pub use push::PushEvent;
pub use rmi::BuildCachePrune;
pub use tickets::Ticket;
pub use timers::Timers;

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

/// See the module documentation.
pub struct Engine<F: Fs> {
    /// The settings it was opened with.
    pub config: Config,
    pub(crate) fs: F,
    /// The registry over the engine's own blob store: one store, two ways in.
    pub(crate) registry: doze_oci_registry::Registry<F>,
    pub(crate) logs: Logs<F>,
    pub(crate) vmm: Arc<dyn Vmm>,
    /// The way out to registries the engine was opened with: `GET`s only.
    pub(crate) transport: crate::remote::GetOnly,
    /// The way out the daemon gave: every method a login or a push needs.
    pub(crate) wire: std::sync::OnceLock<Box<dyn crate::remote::Wire>>,
    pub(crate) timers: Timers,
    pub(crate) inner: Mutex<Inner<F>>,
    pub(crate) changed: Condvar,
    /// Whether requests may be served: false from `hold_until_resumed` until `resume` has ended.
    resumed: std::sync::atomic::AtomicBool,
    pub(crate) waking: Mutex<()>,
    /// The stages of the wake in progress and when each ended: written to the daemon's log by the start that
    /// caused it, so that where a cold start's time goes is known.
    pub(crate) stages: Mutex<Vec<(&'static str, Instant)>>,
    /// What times a wake and its stages.
    pub clock: clock::Clock,
    /// The pulls under way, and what they share (`images/pulls.rs`).
    pub(crate) pulls: Arc<images::Pulls>,
    /// The engine itself: a pull runs on a thread of its own.
    me: std::sync::Weak<Self>,
    /// The agent's last answer about every container, for askers of one container each (`views.rs`).
    pub(crate) shared_stats: Mutex<views::SharedStats>,
    /// Held from a change of the set of shared folders until the helper's device shows it: the helper's set is
    /// replaced whole, so two changes that each sent "the whole set" in the other order took a folder away from
    /// under a container (`binds.rs`). Taken before `inner`, never with it held.
    pub(crate) binds_sync: Mutex<()>,
    /// The shared folders whose disk has not answered (`binds/look.rs`).
    pub(crate) looks: binds::Looks,
    /// FSEvents on the shared directories, told to the agent.
    pub(crate) watch: Mutex<watch::Watch>,
    /// The builder BuildKit builds are relayed to (`build/kit`).
    pub(crate) kit: crate::build::kit::Kit,
    /// The `.doze` names of every named container, published ports or not (`names.rs`). Taken after `inner`,
    /// never before it.
    pub(crate) names: Mutex<names::Names>,
    /// The settings a person changes, as kept in `settings.json` (`settings.rs`). Never taken with `inner` held.
    pub(crate) settings: Mutex<crate::settings::Settings>,
    /// The clients that wait for a container (`ports/held.rs`). Taken after `inner`, never before it.
    pub(crate) holds: ports::Holds,
    /// What of them the way out to registries reads before each request.
    pub(crate) outbound: Arc<crate::settings::outbound::Outbound>,
}

impl<F: Fs> std::fmt::Debug for Engine<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// The default bridge in the network state takes its record's id when it has no full one of its own.
fn give_bridge_its_id<F: Fs>(store: &mut Store<F>) -> io::Result<()> {
    let bridge_id = store
        .networks
        .get("bridge")
        .map(|n| n.id.clone())
        .unwrap_or_default();
    let networks = &mut store.net.state.networks;
    let Some(bridge) = networks
        .iter_mut()
        .find(|n| n.is_default_bridge() && n.id.len() != 64)
    else {
        return Ok(());
    };
    bridge.id = bridge_id;
    store.save_net(true)
}

/// What a follower of a log does when the log's process has ended ([`Engine::log_goes_on`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Following {
    /// The container has stopped: the follower is done.
    Ended,
    /// The container sleeps: the follower waits for its next process.
    Asleep,
    /// The container is up and its output is not carried yet, or its exit is not recorded yet.
    Between,
}

/// A write of the engine's state whose failure does not fail what was being done (an exit is recorded whatever
/// the disk says): it is said in the daemon's log. Memory then holds the change and the disk does not, and
/// without a word a daemon that comes back reads the older state with nothing to say why.
#[allow(clippy::print_stderr)] // WHY: the daemon's log is its standard error
pub(crate) fn written(result: std::io::Result<()>, what: &str) {
    if let Err(e) = result {
        eprintln!("state: {what} could not be written ({e}): memory holds it, the disk does not");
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
        let registry = doze_oci_registry::Registry::open(
            fs.clone(),
            &config.store(),
            doze_oci_registry::Config::default(),
            doze_oci_registry::SystemClock,
        )
        .map_err(io::Error::other)?;
        Self::forget_builds(&fs, &config.store(), &registry)?;
        let blobs = registry.blobs();
        doze_fs::fs::create_dirs_durably(&fs, &config.layers())?;
        clear_staging(&fs, &config.layers())?;
        settle(&mut store, blobs, &config.layers(), Collect::Nothing)?;
        volumes::default_networks(&mut store)?;
        volumes::own_all(&mut store)?;
        reconcile::look_for_lost_records(&config, &mut store, vmm.running())?;
        // On a Linux host the default bridge is moved off Docker's name and range, once.
        if config.hosted
            && hosted::localize_default_bridge(&mut store.net.state, &crate::host::routes())
        {
            store.save_net(true)?;
        }
        give_bridge_its_id(&mut store)?;
        let logs = Logs::open(fs.clone(), &config.logs(), config.log_bytes)?;
        let calibration = doze_fs::fs::read_file(&fs, &config.state().join("calibration.json"))?
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let kept = crate::settings::load(&fs, &config);
        let vm = Vm::new(vm::initial(&kept, &config));
        // The next VM starts with the kept size; one that is up keeps its own.
        vmm.set_size(settings::size_of(&kept, &config));
        vmm.set_full_flush(kept.full_flush);
        let engine = Arc::new_cyclic(|me| Self {
            fs,
            registry,
            logs,
            vmm,
            transport: crate::remote::GetOnly(transport),
            wire: std::sync::OnceLock::new(),
            timers: Timers::start(),
            inner: Mutex::new(Inner {
                hosted: config.hosted,
                ..Inner::new(store, vm, calibration)
            }),
            changed: Condvar::new(),
            resumed: std::sync::atomic::AtomicBool::new(true),
            waking: Mutex::new(()),
            stages: Mutex::new(Vec::new()),
            clock: clock::Clock::default(),
            shared_stats: Mutex::new(None),
            binds_sync: Mutex::new(()),
            looks: binds::Looks::default(),
            watch: Mutex::new(watch::Watch::default()),
            kit: crate::build::kit::Kit::default(),
            names: Mutex::new(names::Names::new(
                config.names_home.as_deref(),
                &config.control_socket(),
            )),
            pulls: Arc::default(),
            me: std::sync::Weak::clone(me),
            holds: ports::Holds::default(),
            outbound: crate::settings::outbound::Outbound::new(config.system_proxy, &kept),
            settings: Mutex::new(kept),
            config,
        });
        #[cfg(test)]
        crate::testkit::wakes::begin(&engine);
        engine.say_damaged();
        engine.say_elsewhere();
        Ok(engine)
    }

    /// Notes the end of a stage of a wake, if one is being timed.
    pub(crate) fn stage(&self, name: &'static str) {
        let mut stages = self.stages.lock().unwrap_or_else(PoisonError::into_inner);
        if !stages.is_empty() {
            stages.push((name, self.clock.now()));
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
    pub(crate) fn mark_resumed(&self) {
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
        if matches!(what, What::Engine) {
            inner.told_running = Some(inner.running());
        }
        let at = u64::try_from(now_nanos()).unwrap_or(u64::MAX);
        let Ok(event) = inner.store.events.append(at, what, docker) else {
            return;
        };
        let event = Arc::new(event);
        inner
            .subscribers
            .retain(|(_, tx)| tx.send(Arc::clone(&event)).is_ok());
        if stock::touches(event.docker.as_ref()) {
            self.retell(inner);
        }
    }

    /// Tells who listens now, and keeps nothing: for what is out of date by the time somebody asks for it (a download's
    /// count). It has the number of the last event there was, so a reader that resumes from it misses none.
    pub(crate) fn tell_now(&self, what: What) {
        let mut inner = self.lock();
        let event = Arc::new(Happening {
            seq: inner.store.events.next_seq().saturating_sub(1),
            at_nanos: u64::try_from(now_nanos()).unwrap_or(u64::MAX),
            what,
            docker: None,
        });
        inner
            .subscribers
            .retain(|(_, tx)| tx.send(Arc::clone(&event)).is_ok());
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
        // The engine's state counts running containers: a change to that count is told as the engine's too.
        if inner.told_running != Some(inner.running()) {
            self.emit(inner, What::Engine, None);
        }
        self.changed.notify_all();
    }

    /// Everything that happens from now on, and what the log still holds from `since` on.
    pub fn subscribe(&self, since: Option<u64>) -> (Vec<Happening>, Receiver<Arc<Happening>>) {
        let (past, live, _) = self.subscribe_numbered(since);
        (past, live)
    }

    /// [`Engine::subscribe`], with the subscription's number: what [`Engine::unsubscribe`] ends it by. A reader
    /// that blocks in `recv` with no timeout is ended that way, from another thread.
    pub fn subscribe_numbered(
        &self,
        since: Option<u64>,
    ) -> (Vec<Happening>, Receiver<Arc<Happening>>, u64) {
        let (tx, rx) = channel();
        let mut inner = self.lock();
        let past = since
            .map(|s| inner.store.events.since(s))
            .unwrap_or_default();
        inner.subscribed += 1;
        let number = inner.subscribed;
        inner.subscribers.push((number, tx));
        (past, rx, number)
    }

    /// Ends a subscription: its receiver reads what was already sent and then finds the channel closed.
    pub fn unsubscribe(&self, number: u64) {
        self.lock().subscribers.retain(|(n, _)| *n != number);
    }

    /// The id of the container a client names: its id, its name (with or without Docker's slash), or a prefix
    /// of its id that fits no other.
    ///
    /// # Errors
    /// `not-found`, or `invalid` for a prefix that fits several, in Docker's words.
    pub fn resolve(&self, name: &str) -> Result<String, Fault> {
        resolve(&self.lock(), name)
    }

    /// Says why the VM is about to be needed, for the wake's event. The last to say so before a wake begins is the
    /// cause: once it is under way what asks next waits on it and did not cause it. (A `docker run` wakes the VM
    /// at its create, then pulls while it boots; the pull's `POST /images/create` was said as the cause.)
    pub fn because(&self, cause: impl Into<String>) {
        let mut inner = self.lock();
        if inner.agent.is_none() && inner.vm.state() != doze_containers_policy::VmState::Starting {
            inner.wake_cause = Some(cause.into());
            inner.wake_client = crate::asker::client();
        }
    }

    /// Starts the wake now, on a thread of its own, for a request that is very likely to need the VM in a moment.
    /// Does nothing if the VM is up or already waking.
    pub fn wake_early(self: &Arc<Self>, cause: &str) {
        {
            let inner = self.lock();
            // With no warm window (`--warm-secs 0`, or memory pressure at "critical") a VM nothing holds stops
            // at once: an early wake would be a boot thrown away.
            let kept = inner.vm.window() != Some(0);
            if !kept || inner.vm.state() != doze_containers_policy::VmState::Stopped {
                return;
            }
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

    /// The hub of a container: where its output is shared out and its input comes in.
    pub(crate) fn hub(&self, id: &str) -> Arc<Hub> {
        Arc::clone(self.lock().hubs.entry(id.to_owned()).or_default())
    }
}

#[cfg(test)]
pub(crate) fn balloon_next_for_tests(current_mb: u64, used_mb: u64, whole_mb: u64) -> Option<u64> {
    balloon::next_target(current_mb, used_mb, whole_mb)
}
