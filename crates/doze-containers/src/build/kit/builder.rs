//! The builder: `buildkitd` in a container the engine makes, starts and stops itself.
//!
//! It is made again at every start (its state is in the volume [`super::VOLUME`], so nothing is lost), which also
//! gives it the configuration of that moment: the local-image mirror for every registry host a local image names.
//! It is stopped [`super::Settings::idle`] after the last build, and the daemon stays up while it runs (one
//! `busy`), so that the stop is not lost with the daemon.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use doze_containers_proto::control::Sleep;
use doze_containers_proto::guest::{EnginePort, Op};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, Mount, NetworkMode};

use super::{GRPC_PORT, MANAGED_LABEL, NAME, Phase, REGISTRY_PORT, REGISTRY_SOCKET, VOLUME, image};
use crate::agent::Duplex;
use crate::engine::{CreateSpec, Engine, PullEvent, fault};

/// Where `buildkitd` keeps its state, in the container: the volume is mounted here. Rootless, it is the home's.
const STATE_DIR: &str = "/var/lib/buildkit";
const ROOTLESS_STATE_DIR: &str = "/home/user/.local/share/buildkit";

fn state_dir(rootless: bool) -> &'static str {
    if rootless {
        ROOTLESS_STATE_DIR
    } else {
        STATE_DIR
    }
}
/// How long a builder just started may take to listen: the one bounded wait on this path (a wait for a program to
/// listen, as the agent's `dial` does for a published port; nothing is tried again).
const LISTEN_PATIENCE: Duration = Duration::from_secs(30);

/// How the person's settings say registries are reached, for the builder: BuildKit fetches a `FROM` image the
/// engine does not hold by itself, and must go the way `docker pull` goes.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Reach {
    /// The mirrors of Docker Hub, in order, as kept (`scheme://host[:port]`).
    pub mirrors: Vec<String>,
    /// The registries reached without a certificate that checks out, as kept (`host[:port]`).
    pub insecure: Vec<String>,
}

/// What `buildkitd.toml` says of one registry host.
#[derive(Default)]
struct Host {
    mirrors: Vec<String>,
    http: bool,
    insecure: bool,
}

/// `buildkitd.toml`: BuildKit's own collection keeps its cache under `keep_bytes`, and every registry host in
/// `mirrored` is looked for first in the engine's registry on the builder's loopback (local images), then at
/// the registry itself. Docker Hub is asked at the person's mirrors between the two, and a registry they listed
/// as insecure is reached without checking its certificate (`reach`): the same settings a pull goes by.
///
/// With `router` (in the VM: the Mac), RUN steps ask it for names (`[dns]`): the agent answers what a container sends
/// to port 53 of the router as the container's own DNS server does, so a RUN step resolves as a container does
/// (the Mac's resolver, `.doze` names included). BuildKit drops the builder's 127.0.0.11 from RUN's
/// `resolv.conf` (a loopback resolver) and would put public resolvers in its place.
#[must_use]
pub fn config(
    keep_bytes: u64,
    mirrored: &[String],
    router: Option<std::net::IpAddr>,
    reach: &Reach,
) -> String {
    let local = format!("127.0.0.1:{REGISTRY_PORT}");
    let mut text = format!(
        "# Written by doze-containers at each start of the builder.\n[worker.oci]\n  gc = true\n  maxUsedSpace = \"{}MB\"\n\n[registry.\"{local}\"]\n  http = true\n",
        keep_bytes / 1_000_000
    );
    if let Some(router) = router {
        text.push_str(&format!("\n[dns]\n  nameservers = [\"{router}\"]\n"));
    }
    // One table per host (TOML takes each once).
    let mut hosts: BTreeMap<String, Host> = BTreeMap::new();
    for host in mirrored {
        hosts
            .entry(host.clone())
            .or_default()
            .mirrors
            .push(local.clone());
    }
    for mirror in &reach.mirrors {
        let (scheme, at) = mirror.split_once("://").unwrap_or(("https", mirror));
        // The engine's own registry is asked first already, and has its table above.
        if at == local {
            continue;
        }
        let hub = hosts.entry("docker.io".to_owned()).or_default();
        hub.mirrors.push(at.to_owned());
        if scheme == "http" {
            hosts.entry(at.to_owned()).or_default().http = true;
        }
    }
    for host in &reach.insecure {
        hosts.entry(host.clone()).or_default().insecure = true;
    }
    // Its table is written above, once: TOML takes each once, and the builder would not start on two.
    hosts.remove(&local);
    for (name, host) in &hosts {
        text.push_str(&table(name, host));
    }
    text
}

/// One registry host's table of `buildkitd.toml`.
fn table(name: &str, host: &Host) -> String {
    let mut text = format!("\n[registry.\"{name}\"]\n");
    if !host.mirrors.is_empty() {
        let quoted: Vec<String> = host.mirrors.iter().map(|m| format!("\"{m}\"")).collect();
        text.push_str(&format!("  mirrors = [{}]\n", quoted.join(", ")));
    }
    if host.http {
        text.push_str("  http = true\n");
    }
    if host.insecure {
        text.push_str("  insecure = true\n");
    }
    text
}

/// What the container runs: the configuration written from the environment, then `buildkitd` listening where
/// the engine reaches it (a Unix socket in the volume on a Linux host; a port on its own network in the VM).
/// Rootless, it runs under `rootlesskit` as the image's user, with no process sandbox of its own: the container
/// is the sandbox (BuildKit's documented way to run rootless in a container without privileges).
fn command(hosted: bool, rootless: bool) -> Vec<String> {
    let listen = if hosted {
        format!("unix://{}/buildkitd.sock", state_dir(rootless))
    } else {
        format!("tcp://0.0.0.0:{GRPC_PORT}")
    };
    // In the VM, x86-64 programs run through Rosetta (the agent registers it with the kernel). BuildKit's own test
    // for that runs a program in an empty chroot, where Rosetta finds no `/proc/self/exe` and fails, so BuildKit
    // would run every amd64 RUN under its own QEMU. Without the QEMU for x86-64 on its PATH it runs them as they
    // are, and the kernel hands them to Rosetta. Only when Rosetta is registered; a Linux host keeps QEMU.
    let rosetta = if hosted {
        ""
    } else {
        "mount -t binfmt_misc binfmt_misc /proc/sys/fs/binfmt_misc 2>/dev/null; if grep -qx enabled /proc/sys/fs/binfmt_misc/rosetta 2>/dev/null; then rm -f /usr/bin/buildkit-qemu-x86_64; fi; "
    };
    let (dir, run) = if rootless {
        (
            "$HOME/.config/buildkit",
            "rootlesskit buildkitd --oci-worker-no-process-sandbox",
        )
    } else {
        ("/etc/buildkit", "buildkitd")
    };
    let script = format!(
        "{rosetta}mkdir -p {dir} && printf '%s' \"$DOZE_BUILDKITD_TOML\" > {dir}/buildkitd.toml && exec {run} --addr {listen} --config {dir}/buildkitd.toml"
    );
    vec!["sh".into(), "-c".into(), script]
}

impl<F: Fs> Engine<F> {
    /// The builder, running: fetched (the first time) and started if it is not. `fetching` is told once, before
    /// the builder's image is fetched, what it is and how big. Builds that come while it starts wait for it.
    ///
    /// # Errors
    /// The fetch, the VM's wake or the start failed; the builder is then stopped, and the next build tries again.
    pub fn builder_up(self: &Arc<Self>, fetching: &mut dyn FnMut(&str)) -> Result<String, Fault> {
        {
            let mut state = self.kit.settled();
            if let Phase::Running { id } = &state.phase {
                if self.list().iter().any(|c| c.id == *id && Self::is_up(c)) {
                    return Ok(id.clone());
                }
                // It ended by itself (the VM slept under it, or BuildKit died): made again.
                self.idle();
            }
            state.phase = Phase::Starting;
            state.generation += 1;
        }
        let started = self.builder_start(fetching);
        {
            let mut state = self.kit.lock();
            state.phase = match &started {
                Ok(id) => Phase::Running { id: id.clone() },
                Err(_) => Phase::Stopped,
            };
        }
        if started.is_ok() {
            self.busy();
        }
        self.kit.notify();
        started
    }

    fn builder_start(self: &Arc<Self>, fetching: &mut dyn FnMut(&str)) -> Result<String, Fault> {
        let image = self.builder_image(fetching)?;
        if self.volumes().iter().all(|(v, _)| v.name != VOLUME) {
            let labels = BTreeMap::from([(MANAGED_LABEL.to_owned(), "builder".to_owned())]);
            self.volume_create(Some(VOLUME.to_owned()), labels, BTreeMap::new())?;
        }
        if self.network_list().iter().all(|(n, _, _)| n.name != NAME) {
            let request = doze_runspec::net::NetworkRequest {
                name: NAME.to_owned(),
                labels: BTreeMap::from([(MANAGED_LABEL.to_owned(), "builder".to_owned())]),
                ..Default::default()
            };
            self.network_create(request)?;
        }
        if let Ok(old) = self.resolve(NAME) {
            self.remove(&old, true, false)?;
        }
        let record = self.create(self.builder_spec(&image, self.vm_router()))?;
        self.start(&record.id)?;
        let ports = vec![EnginePort {
            port: REGISTRY_PORT,
            name: REGISTRY_SOCKET.to_owned(),
        }];
        self.agent()?.call(Op::EnginePorts {
            container: record.id.clone(),
            ports,
        })?;
        drop(self.builder_connect(&record.id, LISTEN_PATIENCE)?);
        Ok(record.id)
    }

    fn builder_spec(&self, image: &str, router: Option<std::net::IpAddr>) -> CreateSpec {
        let settings = &self.config.builder;
        let mut mirrored = vec!["docker.io".to_owned()];
        for image in self.images() {
            for reference in &image.references {
                let host = reference.split('/').next().unwrap_or_default();
                if reference.contains('/')
                    && host.contains(['.', ':'])
                    && !mirrored.iter().any(|h| h == host)
                {
                    mirrored.push(host.to_owned());
                }
            }
        }
        let kept = self.kept();
        let reach = Reach {
            mirrors: kept.mirrors,
            insecure: kept.insecure,
        };
        // The builder is given the proxy in force at each start, by its record's names (`Engine::proxy_names`):
        // the address, which may hold a password, is not written into its request.
        let env = vec![format!(
            "DOZE_BUILDKITD_TOML={}",
            config(settings.cache_keep_bytes, &mirrored, router, &reach)
        )];
        let request = ContainerRequest {
            entrypoint: Some(command(self.config.hosted, settings.rootless)),
            command: Some(Vec::new()),
            env,
            labels: BTreeMap::from([
                (MANAGED_LABEL.to_owned(), "builder".to_owned()),
                ("dev.doze.buildkit".to_owned(), image::VERSION.to_owned()),
            ]),
            // In the VM the builder is root there, as Docker's own BuildKit is in Docker Desktop's VM. On a Linux
            // host a privileged container would be root on the machine: rootless, it is the image's user with
            // seccomp and AppArmor off (BuildKit makes namespaces and mounts of its own) and no privileges.
            privileged: !settings.rootless,
            security_opts: if settings.rootless {
                [
                    "seccomp=unconfined",
                    "apparmor=unconfined",
                    "systempaths=unconfined",
                ]
                .map(str::to_owned)
                .to_vec()
            } else {
                Vec::new()
            },
            mounts: vec![Mount::Volume {
                name: Some(VOLUME.to_owned()),
                target: state_dir(settings.rootless).to_owned(),
                read_only: false,
                // Rootless, the image's own directory (owned by its user) is copied into the new volume, so that
                // the user owns the volume too.
                nocopy: !settings.rootless,
                subpath: None,
            }],
            network_mode: NetworkMode::Named(NAME.to_owned()),
            ..ContainerRequest::default()
        };
        CreateSpec {
            name: Some(NAME.to_owned()),
            image: image.to_owned(),
            request,
            sleep: Sleep::Never,
            stack: None,
            auto_remove: false,
            docker: None,
            bind_must_exist: std::collections::BTreeSet::new(),
        }
    }

    /// The builder's image, fetched through the engine's own pull the first time (and after a `docker rmi`).
    fn builder_image(&self, fetching: &mut dyn FnMut(&str)) -> Result<String, Fault> {
        let (wanted, rootless) = (&self.config.builder.image, self.config.builder.rootless);
        if self.image(wanted).is_ok() {
            return Ok(wanted.clone());
        }
        let mut told = false;
        let mut progress = |event: PullEvent| {
            if let (PullEvent::Resolved { bytes, .. }, false) = (&event, told) {
                told = true;
                let mb = bytes.div_ceil(1_000_000);
                let from = if *wanted == image::pinned(rootless) {
                    String::new()
                } else {
                    format!(" from {wanted}")
                };
                let version = image::VERSION;
                fetching(&format!(
                    "fetching the builder, once: BuildKit {version}{from}, {mb} MB"
                ));
            }
        };
        self.pull(wanted, None, &mut progress)?;
        if *wanted == image::pinned(rootless) {
            let _ = self.tag(wanted, image::shown_as(rootless));
        }
        Ok(wanted.clone())
    }

    /// A connection to `buildkitd`. `patience` is how long it may take to begin listening (zero: one try).
    ///
    /// # Errors
    /// It does not listen, or the VM is not there.
    pub fn builder_connect(
        self: &Arc<Self>,
        id: &str,
        patience: Duration,
    ) -> Result<Box<dyn Duplex>, Fault> {
        if self.config.hosted {
            return self.builder_connect_host(patience);
        }
        let agent = self.agent()?;
        let ticket = doze_containers_proto::StreamTicket(format!(
            "b-{}-{}",
            std::process::id(),
            crate::util::random_hex(8).unwrap_or_default()
        ));
        agent.call(Op::Dial {
            container: id.to_owned(),
            port: GRPC_PORT,
            address: None,
            stdio: ticket.clone(),
            protocol: None,
            wait_ms: u64::try_from(patience.as_millis()).unwrap_or(30_000),
        })?;
        agent.open_stream(&ticket)
    }

    /// On a Linux host: the Unix socket `buildkitd` made in its volume, which only root can reach.
    fn builder_connect_host(&self, patience: Duration) -> Result<Box<dyn Duplex>, Fault> {
        let path = self
            .config
            .data
            .join("host/volumes")
            .join(VOLUME)
            .join("_data/buildkitd.sock");
        let began = std::time::Instant::now();
        loop {
            match std::os::unix::net::UnixStream::connect(&path) {
                Ok(stream) => return Ok(Box::new(doze_session::unix::Waited(stream))),
                Err(e) if began.elapsed() >= patience => {
                    let text = format!("the builder does not listen at {}: {e}", path.display());
                    return Err(fault(ErrorCode::Host, text));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }

    /// At daemon start: a builder a daemon before left running is taken over and stopped after the idle time, as
    /// if its last build had just ended; one that is not running is removed (the next build makes another).
    pub fn builder_adopt(self: &Arc<Self>) {
        let Some(record) = self.list().into_iter().find(|c| c.name == NAME) else {
            return;
        };
        if !super::is_managed(&record.request.labels) {
            return;
        }
        if !Self::is_up(&record) {
            let _ = self.remove(&record.id, true, false);
            return;
        }
        self.kit.lock().phase = Phase::Running { id: record.id };
        self.busy();
        self.builder_opened();
        self.builder_closed();
    }

    /// A relayed connection to the builder began.
    pub fn builder_opened(&self) {
        self.kit.lock().open += 1;
    }

    /// A relayed connection to the builder ended: once none is left, the builder is stopped after the idle time,
    /// unless a build comes first.
    pub fn builder_closed(self: &Arc<Self>) {
        let generation = {
            let mut state = self.kit.lock();
            state.open = state.open.saturating_sub(1);
            state.last_used = Some(std::time::Instant::now());
            if state.open > 0 {
                return;
            }
            state.generation += 1;
            state.generation
        };
        let engine = Arc::clone(self);
        self.timers.after(self.config.builder.idle, move || {
            engine.builder_stop_if(generation, true);
        });
    }

    /// Whether a build uses the builder now, or has it started for itself.
    pub(crate) fn builder_builds(&self) -> bool {
        let state = self.kit.lock();
        state.open > 0 || state.phase == Phase::Starting
    }

    /// Stops the builder now if no build uses it, without waiting for its idle time. Somebody waits for this: it is not
    /// asked what its cache holds first, and the figure of the time before stays. One that is being stopped already is
    /// waited for.
    pub(crate) fn builder_stop_idle(self: &Arc<Self>) {
        let generation = self.kit.once_not(&[Phase::Stopping]).generation;
        self.builder_stop_if(generation, false);
    }

    /// Stops the builder if nothing has happened to it since `generation` was read; `measure`: asked first what its cache
    /// holds.
    fn builder_stop_if(self: &Arc<Self>, generation: u64, measure: bool) {
        let id = {
            let mut state = self.kit.lock();
            let quiet = state.generation == generation && state.open == 0;
            let Phase::Running { id } = &state.phase else {
                return;
            };
            if !quiet {
                return;
            }
            let id = id.clone();
            state.phase = Phase::Stopping;
            id
        };
        // What the cache holds, kept for `docker system df` and `/build/prune` while the builder is stopped.
        if measure {
            self.builder_measure(&id);
        }
        let _ = self.remove(&id, true, false);
        {
            let mut state = self.kit.lock();
            state.phase = Phase::Stopped;
            state.generation += 1;
        }
        self.idle();
        self.kit.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A build's `FROM` an image the engine does not hold is fetched by BuildKit itself, which was told nothing
    /// of the person's mirrors or insecure registries: `docker pull nginx` went to the mirror and `FROM nginx` to
    /// Docker Hub, and `FROM registry.internal:5000/base` failed on a certificate a pull does not check.
    #[test]
    fn the_engines_own_registry_has_one_table_whatever_the_settings_name() {
        let reach = Reach {
            mirrors: vec!["http://127.0.0.1:15000".into()],
            insecure: vec!["127.0.0.1:15000".into()],
        };
        let text = config(1_000_000, &["docker.io".to_owned()], None, &reach);
        assert_eq!(
            text.matches("[registry.\"127.0.0.1:15000\"]").count(),
            1,
            "TOML takes a table once: {text}"
        );
        assert!(
            text.contains("[registry.\"docker.io\"]\n  mirrors = [\"127.0.0.1:15000\"]\n"),
            "and it is asked once: {text}"
        );
    }

    #[test]
    fn the_configuration_reaches_registries_as_a_pull_does() {
        let reach = Reach {
            mirrors: vec![
                "https://mirror.corp.test".into(),
                "http://10.0.0.5:5000".into(),
            ],
            insecure: vec!["registry.internal:5000".into(), "ghcr.io".into()],
        };
        let hosts = ["docker.io".to_owned(), "ghcr.io".to_owned()];
        let text = config(1_000_000, &hosts, None, &reach);
        let local = "127.0.0.1:15000";
        assert!(
            text.contains(&format!(
                "[registry.\"docker.io\"]\n  mirrors = [\"{local}\", \"mirror.corp.test\", \"10.0.0.5:5000\"]\n"
            )),
            "the engine's own images first, then the person's mirrors, in order: {text}"
        );
        assert!(
            text.contains("[registry.\"10.0.0.5:5000\"]\n  http = true\n"),
            "{text}"
        );
        assert!(
            text.contains("[registry.\"registry.internal:5000\"]\n  insecure = true\n"),
            "{text}"
        );
        assert!(
            text.contains(&format!(
                "[registry.\"ghcr.io\"]\n  mirrors = [\"{local}\"]\n  insecure = true\n"
            )),
            "one table for a host named twice: {text}"
        );
        assert_eq!(text.matches("[registry.\"ghcr.io\"]").count(), 1, "{text}");
    }

    #[test]
    fn the_configuration_keeps_the_cache_and_mirrors_each_host_to_the_engines_registry() {
        let text = config(
            10_000_000_000,
            &["docker.io".to_owned(), "ghcr.io".to_owned()],
            None,
            &Reach::default(),
        );
        assert!(!text.contains("[dns]"), "{text}");
        let router = std::net::IpAddr::from([192, 168, 64, 1]);
        let with = config(1_000_000, &[], Some(router), &Reach::default());
        assert!(
            with.contains("[dns]\n  nameservers = [\"192.168.64.1\"]"),
            "{with}"
        );
        assert!(text.contains("maxUsedSpace = \"10000MB\""), "{text}");
        assert!(
            text.contains("[registry.\"127.0.0.1:15000\"]\n  http = true"),
            "{text}"
        );
        assert!(
            text.contains("[registry.\"docker.io\"]\n  mirrors = [\"127.0.0.1:15000\"]"),
            "{text}"
        );
        assert!(
            text.contains("[registry.\"ghcr.io\"]\n  mirrors = [\"127.0.0.1:15000\"]"),
            "{text}"
        );
    }

    #[test]
    fn buildkitd_listens_on_a_socket_on_a_host_and_on_its_port_in_the_vm() {
        assert!(command(true, false)[2].contains("--addr unix:///var/lib/buildkit/buildkitd.sock"));
        assert!(command(false, false)[2].contains("exec buildkitd --addr tcp://0.0.0.0:1234"));
        assert!(command(false, false)[2].contains("rm -f /usr/bin/buildkit-qemu-x86_64"));
        assert!(!command(true, true)[2].contains("buildkit-qemu"));
        let rootless = &command(true, true)[2];
        assert!(
            rootless.contains("exec rootlesskit buildkitd --oci-worker-no-process-sandbox"),
            "{rootless}"
        );
        assert!(
            rootless.contains("--addr unix:///home/user/.local/share/buildkit/buildkitd.sock"),
            "{rootless}"
        );
    }
}
