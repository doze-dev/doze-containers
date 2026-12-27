//! BuildKit builds: plain `docker build` on a current docker CLI.
//!
//! With buildx installed (every current CLI), `docker build` speaks BuildKit's gRPC to the engine (`POST /grpc`,
//! `POST /session`, both upgraded to cleartext HTTP/2). The engine serves neither itself: it runs an upstream
//! `buildkitd` as a container of its own (the builder, [`builder`]), relays both to it through `doze-h2`
//! ([`grpc`], [`session`]), rewrites the one request an upstream BuildKit cannot do (`Solve` with Moby's own
//! exporter, [`solve`]) and records the result in the engine's store ([`import`]).
//!
//! - **The builder** is pulled on the first build, pinned by digest ([`image`]), keeps its cache in a volume, and
//!   is stopped (not idled) [`IDLE`] after the last build, so that nothing it holds keeps the VM up.
//! - **The import** is a push: the builder pushes the image to the engine's own registry, which it reaches on its
//!   own `127.0.0.1:`[`REGISTRY_PORT`] (the agent's `engine-ports`: nothing listens on the host or on any
//!   network). A layer the engine has already is not sent (the registry answers "there" for it).
//! - **Credentials**: the docker CLI serves its logins over the session and `buildkitd` pulls and pushes with
//!   them itself; the engine's own registry session is used only to fetch the builder.

pub mod builder;
pub mod grpc;
pub mod image;
pub mod import;
pub mod later;
pub mod mirror;
pub mod progress;
pub mod registry;
pub mod session;
pub mod solve;
pub mod usage;

use std::collections::BTreeMap;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long the builder runs after the last build has ended. It is stopped then, not left idle: a running
/// container holds the VM awake, and BuildKit's 75 MB is the VM's.
pub const IDLE: Duration = Duration::from_secs(60);

/// The port on the builder's own `127.0.0.1` that leads to the engine's registry.
pub const REGISTRY_PORT: u16 = 15_000;

/// What each connection to [`REGISTRY_PORT`] is announced as, by the agent.
pub const REGISTRY_SOCKET: &str = "buildkit-registry";

/// The port `buildkitd` listens on in the VM (on the builder's own network). On a Linux host it listens on a
/// Unix socket in its volume instead: the host's own users could reach a port on its bridge.
pub const GRPC_PORT: u16 = 1234;

/// The builder's container, volume and network: hidden from Docker's lists, refused to Docker's removals.
pub const NAME: &str = "doze-builder";
/// The volume that keeps BuildKit's state (its cache) across stops and VM sleeps.
pub const VOLUME: &str = "doze-builder-state";

/// The label on everything the engine runs for itself; its value says what for.
pub const MANAGED_LABEL: &str = doze_containers_proto::labels::MANAGED;

/// The repository the builder pushes each build to, under a tag of the build's own.
pub const PUSHED_REPOSITORY: &str = "doze-build";

/// BuildKit's cache is kept under this many bytes by BuildKit's own collection (`--builder-cache-bytes`).
pub const CACHE_KEEP_BYTES: u64 = 10_000_000_000;

/// The builder's settings, from the daemon's flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// Where the builder's image comes from: the pinned reference, or a company mirror of it.
    pub image: String,
    /// Whether the image is BuildKit's rootless one, run without privileges (a Linux host).
    pub rootless: bool,
    /// How long it runs after the last build.
    pub idle: Duration,
    /// What BuildKit keeps of its cache.
    pub cache_keep_bytes: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self::for_host(false)
    }
}

impl Settings {
    /// The defaults on a Linux host (`hosted`, rootless) or in the VM.
    #[must_use]
    pub fn for_host(hosted: bool) -> Self {
        Self {
            image: image::pinned(hosted).to_owned(),
            rootless: hosted,
            idle: IDLE,
            cache_keep_bytes: CACHE_KEEP_BYTES,
        }
    }
}

/// Where the builder is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Phase {
    /// No container: the next build makes one.
    #[default]
    Stopped,
    /// Being fetched or started, by the build that came first; others wait for it.
    Starting,
    /// Its container, running.
    Running { id: String },
    /// No build uses it, and its container is being removed; a build that comes now waits, and makes another.
    Stopping,
}

/// What BuildKit's cache held when the engine last asked (just before each stop): `docker system df` says it
/// without waking anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CacheFigure {
    pub bytes: u64,
    pub at_ms: u64,
}

#[derive(Debug, Default)]
pub struct State {
    pub phase: Phase,
    /// Connections being relayed (`/grpc`, `/session`): the builder is not stopped under them.
    pub open: usize,
    /// When the last of them ended.
    pub last_used: Option<Instant>,
    /// Bumped at each stop and start: a stop timer set before is then stale.
    pub generation: u64,
    pub cache: Option<CacheFigure>,
    /// Builds that asked for `--pull` and have not ended, by the repository each pushes to: while any is in
    /// flight the local-image mirror answers nothing.
    pub pulling: BTreeMap<String, ()>,
    /// What the engine did for the next build before the builder answered (fetched it): said once, at the head
    /// of the next build's progress.
    pub step: Option<progress::Step>,
    /// The build's names, by the tag it pushes under, until it is imported.
    pub pending: BTreeMap<String, solve::Import>,
}

/// The builder's state, beside the engine's own.
#[derive(Debug, Default)]
pub struct Kit {
    state: Mutex<State>,
    changed: Condvar,
}

impl Kit {
    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until the builder is neither starting nor stopping; returns the state then.
    pub fn settled(&self) -> MutexGuard<'_, State> {
        self.once_not(&[Phase::Starting, Phase::Stopping])
    }

    /// Waits until the builder is in none of `phases`; returns the state then.
    pub fn once_not(&self, phases: &[Phase]) -> MutexGuard<'_, State> {
        let mut state = self.lock();
        while phases.contains(&state.phase) {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        state
    }

    pub fn notify(&self) {
        self.changed.notify_all();
    }
}

/// `POST /grpc` and `POST /session`: the connection is taken over at once and relayed to the builder, which is
/// started (fetched the first time) meanwhile; what the CLI sends waits for it ([`later`]).
///
/// # Errors
/// None: once taken over, a builder that cannot be had ends the connection (the daemon's log says why).
#[allow(clippy::print_stderr)] // WHY: the fetch of the builder, and a builder that could not be had, are in the daemon's log
pub(crate) fn answer<F: doze_fs::fs::Fs>(
    x: &mut crate::docker::Exchange<'_, F>,
    route: &doze_dockerapi::Route,
) -> Result<(), doze_dockerapi::ApiError> {
    let engine = std::sync::Arc::clone(x.engine);
    let headers = x.head.headers.clone();
    let Some(client) = x.switch("h2c") else {
        return Ok(());
    };
    engine.builder_opened();
    let builder = later::Later::new();
    let (up, set) = (
        std::sync::Arc::clone(&engine),
        std::sync::Arc::clone(&builder),
    );
    let _ = std::thread::Builder::new()
        .name("builder-up".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            let mut fetch: Option<(String, std::time::SystemTime)> = None;
            let had = up
                .builder_up(&mut |said| {
                    eprintln!("buildkit: {said}");
                    fetch = Some((format!("[doze] {said}"), std::time::SystemTime::now()));
                })
                .and_then(|id| up.builder_connect(&id, std::time::Duration::ZERO));
            if let Some((name, started)) = fetch {
                let completed = std::time::SystemTime::now();
                // Said by the first progress any connection asks for: buildx asks for workers on one connection
                // and builds on another.
                up.kit.lock().step = Some(progress::Step {
                    name,
                    started,
                    completed,
                });
            }
            if let Err(why) = &had {
                eprintln!("buildkit: the builder could not be had: {}", why.message);
            }
            set.set(had.map_err(|f| f.message));
        });
    match route {
        doze_dockerapi::Route::Session => session::serve(&headers, client, &builder),
        _ => grpc::serve(&engine, client, &builder),
    }
    builder.close();
    engine.builder_closed();
    Ok(())
}

/// Whether a container, volume or network is one the engine runs for itself (the builder's): hidden from Docker's
/// lists and prunes, and refused to Docker's removals.
#[must_use]
pub fn is_managed(labels: &BTreeMap<String, String>) -> bool {
    doze_containers_proto::labels::is_managed(labels)
}

/// Docker's answer to a removal of something the engine runs for itself.
#[must_use]
pub fn refusal(what: &str) -> doze_dockerapi::ApiError {
    doze_dockerapi::ApiError::Conflict(format!(
        "{what} is the engine's builder for docker build, and stops by itself a minute after a build; to free its cache: docker buildx prune"
    ))
}
