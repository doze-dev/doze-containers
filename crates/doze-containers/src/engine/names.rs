//! `.doze` names for containers with published ports (docs/port/containers/INTEGRATION-PLAN.md W10, decision D1):
//! `docker run -p 8080:80 --name web nginx` is `web.containers.doze`, and `http://web.containers.doze` (and https, with
//! the Doze certificate) reaches it through doze's front door.
//!
//! The engine claims the names itself, in the registry every doze program shares (`<home>/names.json`): its daemon
//! stays while any port is published, and a name stands only for a published port, so the daemon's life is the
//! name's. The registry judges liveness by pid, so a `kill -9` of the daemon leaves nothing that is served: the next
//! read prunes it. Nothing here needs an async runtime (doze-names' `claim` feature; decision 0002).
//!
//! Where the doze network runs (macOS, set up by doze), a name has an address of its own (198.19.x.y) and the
//! network daemon translates each published TCP port on it to the engine's own listener, which is already bound on
//! the wildcard: `web.containers.doze:8080` is the same socket as `localhost:8080`, so a connection to a sleeping
//! container wakes it as one to localhost does. Where it does not run, the name resolves to 127.0.0.1, and its
//! ports are the same. Not done: UDP through the translated address (the network daemon carries TCP), ports bound to
//! one address only (`-p 127.0.0.1:8080:80`: the name's own address is not that one; the front door still reaches
//! it), and names on Linux (the registry is one person's; the Linux engine is a system service).

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;

use doze_names::{Lease, Name, Registry, Tier};
use doze_runspec::Protocol;
use doze_runspec::net::Published;

mod rule;

/// The hello's client name that asks for an early wake (a lookup of one of the engine's names).
pub(crate) const PREWAKE_CLIENT: &str = doze_names::prewake::CLIENT;

/// Who the registry says holds the engine's names.
pub(crate) const OWNER: &str = "doze-containers";

/// The names the engine holds, one per container at most.
#[derive(Debug, Default)]
pub(crate) struct Names {
    /// The registry names go into; `None`: names are off.
    registry: Option<Registry>,
    /// Each named container's lease, by id.
    held: HashMap<String, Lease>,
    /// The engine's control socket, which a lookup of a name pokes to start the VM early (doze-names `prewake`).
    wake: String,
}

impl Names {
    /// Names in the zone whose home is `home`, or none; a lookup of one pokes `wake`.
    pub(crate) fn new(home: Option<&Path>, wake: &Path) -> Self {
        Self {
            wake: wake.to_string_lossy().into_owned(),
            ..Self::with(home.map(|h| Registry::open(h, OWNER)))
        }
    }

    /// Names in `registry` (a test's, on a network of its choosing), or none.
    pub(crate) fn with(registry: Option<Registry>) -> Self {
        Self {
            registry,
            held: HashMap::new(),
            wake: String::new(),
        }
    }

    /// The host a container holds, if it holds one.
    pub(crate) fn host_of(&self, id: &str) -> Option<String> {
        self.held.get(id).map(|l| l.name.host.clone())
    }

    /// Claims a container's name for its published ports, in place of any it held, and routes the front door to its
    /// web port. A name it cannot have (no label, another container's, another program's) is said in the daemon's
    /// log and the container goes without: it is still reached on its ports. A container a doze stack made
    /// ([`STACK_LABEL`]) gets none here: its stack names it (`search.market.doze`) through doze's own front door.
    #[allow(clippy::print_stderr)] // WHY: a name not had is not the container's failure; the daemon's log says why
    pub(crate) fn claim(
        &mut self,
        id: &str,
        name: &str,
        labels: &BTreeMap<String, String>,
        published: &[Published],
    ) -> Option<String> {
        self.release(id);
        let registry = self.registry.as_ref()?;
        if published.is_empty() || labels.contains_key(STACK_LABEL) {
            return None;
        }
        let Some(host) = rule::host_for(name, labels) else {
            eprintln!("container {name}: no .doze name (its name is not a DNS label)");
            return None;
        };
        if let Some((other, _)) = self.held.iter().find(|(_, l)| l.name.host == host) {
            let other = other.get(..12).unwrap_or(other);
            eprintln!("container {name}: no .doze name ({host} is container {other}'s)");
            return None;
        }
        let lease = match claim(registry, &host) {
            Ok(lease) => lease,
            Err(e) => {
                eprintln!("container {name}: no .doze name: {e}");
                return None;
            }
        };
        if let Err(e) = publish(&lease, published).and_then(|()| lease.wake_by(&self.wake)) {
            eprintln!("{host}: {e}");
        }
        self.held.insert(id.to_owned(), lease);
        Some(host)
    }

    /// Gives up a container's name: it was removed, or no longer publishes its ports.
    #[allow(clippy::print_stderr)] // WHY: the registry prunes a name whose process is gone; the log says why it stayed
    pub(crate) fn release(&mut self, id: &str) {
        if let Some(lease) = self.held.remove(id)
            && let Err(e) = lease.release()
        {
            eprintln!("{}: not let go: {e}", lease.name.host);
        }
    }
}

/// The name at an address of its own where the zone's network runs, else at 127.0.0.1 (shared by design, reached by
/// its ports, as a stack's names are on a machine with no setup).
fn claim(registry: &Registry, host: &str) -> Result<Lease, doze_names::Error> {
    let name = Name {
        host: host.to_owned(),
        tier: Tier::Qualified,
    };
    let home = registry.path().parent().unwrap_or(Path::new("."));
    if doze_names::zone_usable(home, registry.net()) {
        registry.claim(&name)
    } else {
        registry.claim_at(&name, Ipv4Addr::LOCALHOST)
    }
}

/// Each published TCP port on the wildcard translated to the engine's listener (the same port: the listener is bound
/// on every address), and the front door's route to the web port.
fn publish(lease: &Lease, published: &[Published]) -> Result<(), doze_names::Error> {
    for p in published {
        if p.protocol == Protocol::Tcp && p.host_ip == IpAddr::V4(Ipv4Addr::UNSPECIFIED) {
            lease.forward(p.host_port, p.host_port)?;
        }
    }
    if let Some(p) = rule::front_port(published) {
        let target = match p.host_ip {
            IpAddr::V4(ip) if !ip.is_unspecified() => format!("{ip}:{}", p.host_port),
            IpAddr::V6(ip) if !ip.is_unspecified() => format!("[{ip}]:{}", p.host_port),
            IpAddr::V6(_) => format!("[::1]:{}", p.host_port),
            IpAddr::V4(_) => format!("127.0.0.1:{}", p.host_port),
        };
        lease.route(&target)?;
    }
    Ok(())
}

/// The label a doze stack puts on the containers it makes (doze-daemon's `container::STACK_LABEL`): their names are
/// the stack's, never `<name>.containers.doze`.
pub(crate) const STACK_LABEL: &str = "dev.doze.stack";

/// The label that has a container trust the doze root (`--label dev.doze.ca=true`): off for a plain `docker run`.
pub(crate) const TRUST_LABEL: &str = "dev.doze.ca";

impl<F: doze_fs::fs::Fs> super::Engine<F> {
    /// The doze root (PEM) a container with these labels is to trust: when it asks ([`TRUST_LABEL`]) and Doze's home
    /// has made one. Read at each plan, so a rotated root reaches the container at its next start.
    #[allow(clippy::print_stderr)] // WHY: a container that asked and got nothing is told in the daemon's log
    pub(crate) fn root_to_trust(&self, labels: &BTreeMap<String, String>) -> Option<String> {
        let asked = labels.get(TRUST_LABEL).is_some_and(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "true" | "1" | "on" | "yes"
            )
        });
        if !asked {
            return None;
        }
        let home = self.config.names_home.as_deref()?;
        let file = doze_names::ca_root_file(home);
        match std::fs::read_to_string(&file) {
            Ok(pem) if pem.contains("BEGIN CERTIFICATE") => Some(pem),
            _ => {
                eprintln!(
                    "{TRUST_LABEL}: no doze root at {} (doze makes it when it first serves a name)",
                    file.display()
                );
                None
            }
        }
    }

    /// The names, under their own lock: taken after the engine's, never before it.
    pub(crate) fn names_lock(&self) -> std::sync::MutexGuard<'_, Names> {
        self.names
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
#[path = "names_tests.rs"]
mod tests;
