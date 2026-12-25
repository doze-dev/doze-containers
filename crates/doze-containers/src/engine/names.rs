//! `.doze` names for containers (docs/port/containers/INTEGRATION-PLAN.md W10, decision 0023): every container is
//! `<name>.containers.doze` (a Compose service `svc.project.containers.doze`), published ports or not, and
//! `http://web.containers.doze` (and https, with the Doze certificate) reaches it through doze's front door.
//!
//! The engine claims the names itself, in the registry every doze program shares (`<home>/names.json`). The daemon
//! stays while any container runs (each holds its listeners), so the daemon's life is the names'. The registry
//! judges liveness by pid, so a `kill -9` of the daemon leaves nothing that is served: the next read prunes it.
//! Nothing here needs an async runtime (doze-names' `claim` feature; decision 0002).
//!
//! Where the doze network runs (macOS, set up by doze), a name has an address of its own (198.19.x.y). Each of the
//! container's own TCP ports (exposed by its image or `--expose`, or published; not 80 or 443, the front door's) is
//! a listener of the engine on the network's gateway address, which the network daemon translates
//! `db.containers.doze:5432` to; each published port is also translated to the engine's listener for it, as before.
//! The front door's route is one more listener, registered as one of the name's ports, whose first connection finds
//! the web port (`names/web.rs`). A connection to any of them wakes a sleeping container as one to a published port
//! does. Where the network does not run, the name resolves to 127.0.0.1 and only its published ports and the front
//! door's route reach it.
//!
//! Each of its own UDP ports (exposed or published as `/udp`) is a UDP socket of the engine on the gateway in the same
//! way (`names/udp.rs`, decision 0026); doze's network daemon reaches it once it carries UDP.
//!
//! A TCP port the container was found listening on is one more listener of the name (`names/learned.rs`). Not done:
//! names on Linux (the registry is one person's; the Linux engine is a system service).

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;

use doze_containers_proto::control::NameView;
use doze_names::{Lease, Name, Registry, Tier};
use doze_runspec::Protocol;
use doze_runspec::net::Published;
use own::{FRONT_DOOR_PORTS, own_ports};

mod learned;
mod own;
mod renew;
mod rule;
mod udp;
pub(crate) mod web;

pub(crate) use rule::{TRUST_LABEL, http_port, names_off};

/// The hello's client name that asks for an early wake (a lookup of one of the engine's names).
pub(crate) const PREWAKE_CLIENT: &str = doze_names::prewake::CLIENT;

/// Who the registry says holds the engine's names.
pub(crate) const OWNER: &str = "doze-containers";

/// The label a doze stack puts on the containers it makes (doze-daemon's `container::STACK_LABEL`): their names are
/// the stack's, never `<name>.containers.doze`.
pub(crate) const STACK_LABEL: &str = doze_containers_proto::labels::STACK;

/// One named container's names.
#[derive(Debug)]
struct Held {
    lease: Lease,
    /// Its label's names, held, each with the port its `http://` goes to when the label says.
    extra: Vec<(Lease, Option<u16>)>,
    /// Every name it has or asked for, as the views say them.
    views: Vec<NameView>,
    /// The web port and whether it speaks https: fixed by a label, or found at the first connection.
    web: Option<(u16, bool)>,
    /// Its own TCP ports, reached at the name: the first probed for the web port.
    ports: Vec<u16>,
    /// The translated ports' registrations: dropped (unregistered) with the names.
    forwarding: Vec<doze_names::listen::Forwarding>,
}

/// What a claim leaves the engine to listen on (`names/web.rs`).
#[derive(Debug)]
pub(crate) struct Plan {
    /// The container's own name.
    pub(crate) own: Lease,
    /// Its own TCP ports, each to be reached at the name (`db.containers.doze:5432`); not the front door's 80 and 443.
    pub(crate) ports: Vec<u16>,
    /// Each name and the container port its `http://` goes to; `None`: the web port.
    pub(crate) routes: Vec<(Lease, Option<u16>)>,
}

/// The names the engine holds.
#[derive(Debug, Default)]
pub(crate) struct Names {
    /// The registry names go into; `None`: names are off.
    registry: Option<Registry>,
    /// Each named container's names, by id.
    held: HashMap<String, Held>,
    /// `containers.doze`, the index of what runs, held while any container is named: exact, so a name nobody holds
    /// under it stays unknown.
    index: Option<Lease>,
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
            ..Self::default()
        }
    }

    /// Whether names are on: the engine then names its containers, and lets the agent's dial port reach them.
    pub(crate) fn on(&self) -> bool {
        self.registry.is_some()
    }

    /// The host a container holds, if it holds one.
    pub(crate) fn host_of(&self, id: &str) -> Option<String> {
        self.held.get(id).map(|h| h.lease.name.host.clone())
    }

    /// Every name a container has or asked for, as the views say them.
    pub(crate) fn views_of(&self, id: &str) -> Vec<NameView> {
        self.held
            .get(id)
            .map(|h| h.views.clone())
            .unwrap_or_default()
    }

    /// The web port of a container, once fixed or found.
    pub(crate) fn web_of(&self, id: &str) -> Option<(u16, bool)> {
        self.held.get(id).and_then(|h| h.web)
    }

    /// Records the web port found for a container, and says it in the views of the names that go to it.
    pub(crate) fn found_web(&mut self, id: &str, port: u16, https: bool) {
        if let Some(h) = self.held.get_mut(id) {
            h.web = Some((port, https));
            let fixed: Vec<String> = h
                .extra
                .iter()
                .filter(|(_, p)| p.is_some())
                .map(|(l, _)| l.name.host.clone())
                .collect();
            for v in h
                .views
                .iter_mut()
                .filter(|v| v.refused.is_none() && !fixed.contains(&v.host))
            {
                v.port = Some(port);
                v.https = https;
            }
        }
    }

    /// Its own TCP ports, reached at the name.
    pub(crate) fn ports_of(&self, id: &str) -> Vec<u16> {
        self.held
            .get(id)
            .map(|h| h.ports.clone())
            .unwrap_or_default()
    }

    /// Moves the routes of a container's names that go to its web port to TLS: the port found speaks it.
    #[allow(clippy::print_stderr)] // WHY: a route not moved is said in the daemon's log
    pub(crate) fn move_routes_to_tls(&self, id: &str) {
        let Some(h) = self.held.get(id) else { return };
        let Some(registry) = &self.registry else {
            return;
        };
        let snapshot = registry.snapshot();
        let fixed = |l: &Lease| {
            h.extra
                .iter()
                .any(|(e, p)| e.name.host == l.name.host && p.is_some())
        };
        for l in std::iter::once(&h.lease).chain(h.extra.iter().map(|(l, _)| l)) {
            let Some(target) = snapshot.get(&l.name.host).map(|e| e.target.clone()) else {
                continue;
            };
            if fixed(l) || target.is_empty() || target.starts_with(doze_names::front::TLS_UNCHECKED)
            {
                continue;
            }
            if let Err(e) = l.route(&format!("{}{target}", doze_names::front::TLS_UNCHECKED)) {
                eprintln!("{}: {e}", l.name.host);
            }
        }
    }

    /// Keeps a translated port's registration with the container's names.
    pub(crate) fn keep(&mut self, id: &str, forwarding: doze_names::listen::Forwarding) {
        if let Some(h) = self.held.get_mut(id) {
            h.forwarding.push(forwarding);
        }
    }

    /// Claims a container's names, in place of any it held: its own, and those its `dev.doze.domains` label asks for
    /// that the rule allows. A name it cannot have (no label, another container's, another program's) is said in
    /// the daemon's log and the views, and the container goes without it: it is still reached on its ports. A
    /// container a doze stack made ([`STACK_LABEL`]) gets none here: its stack names it (`search.market.doze`)
    /// through doze's own front door; nor does one with `dev.doze.names=off`.
    #[allow(clippy::print_stderr)] // WHY: a name not had is not the container's failure; the daemon's log says why
    pub(crate) fn claim(
        &mut self,
        id: &str,
        name: &str,
        labels: &BTreeMap<String, String>,
        (published, exposed): (&[Published], &[u16]),
    ) -> Option<Plan> {
        self.release(id);
        let registry = self.registry.clone()?;
        if labels.contains_key(STACK_LABEL) || names_off(labels) {
            return None;
        }
        let Some(host) = rule::host_for(name, labels) else {
            eprintln!("container {name}: no .doze name (its name is not a DNS label)");
            return None;
        };
        if let Some(other) = self.under_another(&host, id) {
            eprintln!("container {name}: no .doze name ({host} is under container {other}'s)");
            return None;
        }
        let lease = match claim(&registry, &host) {
            Ok(lease) => lease,
            Err(e) => {
                eprintln!("container {name}: no .doze name: {e}");
                return None;
            }
        };
        if let Err(e) =
            translate_published(&lease, published).and_then(|()| lease.wake_by(&self.wake))
        {
            eprintln!("{host}: {e}");
        }
        let web = http_port(labels);
        let mut views = vec![NameView {
            host: host.clone(),
            ports: own::answered(published, exposed),
            port: web.map(|(p, _)| p),
            https: web.is_some_and(|(_, s)| s),
            refused: None,
        }];
        let extra = self.claim_label_names(id, &lease, labels, &mut views);
        let routes = std::iter::once((lease.clone(), web.map(|(p, _)| p)))
            .chain(extra.iter().cloned())
            .collect();
        let ports = own_ports(published, exposed);
        self.held.insert(
            id.to_owned(),
            Held {
                lease: lease.clone(),
                extra,
                views,
                web,
                ports: ports.clone(),
                forwarding: Vec::new(),
            },
        );
        self.hold_index(&registry);
        Some(Plan {
            own: lease,
            ports: ports
                .into_iter()
                .filter(|p| !FRONT_DOOR_PORTS.contains(p))
                .collect(),
            routes,
        })
    }

    /// The label's names a container may have, claimed at its own name's address; each one refused is said.
    #[allow(clippy::print_stderr)] // WHY: a name not had is said in the daemon's log, and in the views
    fn claim_label_names(
        &self,
        id: &str,
        own: &Lease,
        labels: &BTreeMap<String, String>,
        views: &mut Vec<NameView>,
    ) -> Vec<(Lease, Option<u16>)> {
        let Some(value) = labels.get(doze_names::labels::DOMAINS_LABEL) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for asked in doze_names::labels::label_names(value, Some(&own.name.host)) {
            let refused = asked.refused.clone().or_else(|| {
                if asked.host == own.name.host {
                    return None;
                }
                if let Some(other) = self.under_another(&asked.host, id) {
                    return Some(format!(
                        "{}: it is under container {other}'s name",
                        asked.host
                    ));
                }
                let name = Name {
                    host: asked.host.clone(),
                    tier: Tier::Qualified,
                };
                match own.twin(&name) {
                    Ok(twin) => {
                        out.push((twin, asked.port));
                        None
                    }
                    Err(e) => Some(e.to_string()),
                }
            });
            if asked.host == own.name.host && refused.is_none() {
                // The own name with a port: its web port, as `dev.doze.http-port` would say.
                if let Some(v) = views.first_mut() {
                    v.port = asked.port.or(v.port);
                }
                continue;
            }
            if let Some(why) = &refused {
                eprintln!("{why}");
            }
            views.push(NameView {
                host: asked.host,
                ports: Vec::new(),
                port: asked.port,
                https: false,
                refused,
            });
        }
        out
    }

    /// The container (its short id) whose own name `host` is, or is under; never `id`'s own.
    fn under_another(&self, host: &str, id: &str) -> Option<String> {
        self.held
            .iter()
            .filter(|(other, _)| other.as_str() != id)
            .find(|(_, h)| {
                let own = &h.lease.name.host;
                host == own || host.ends_with(&format!(".{own}"))
            })
            .map(|(other, _)| other.get(..12).unwrap_or(other).to_owned())
    }

    /// Holds `containers.doze` while any container is named.
    #[allow(clippy::print_stderr)] // WHY: an index not had is said; the names work without it
    fn hold_index(&mut self, registry: &Registry) {
        if self.index.is_some() || self.held.is_empty() {
            return;
        }
        let index = claim(registry, rule::ZONE).and_then(|l| l.exact().map(|()| l));
        match index {
            Ok(lease) => self.index = Some(lease),
            Err(e) => eprintln!("{}: not held: {e}", rule::ZONE),
        }
    }

    /// Gives up a container's names: it was removed, or stopped.
    #[allow(clippy::print_stderr)] // WHY: the registry prunes a name whose process is gone; the log says why it stayed
    pub(crate) fn release(&mut self, id: &str) {
        if let Some(held) = self.held.remove(id) {
            let Held {
                lease,
                extra,
                forwarding,
                ..
            } = held;
            drop(forwarding);
            for l in extra.iter().map(|(l, _)| l).chain(std::iter::once(&lease)) {
                if let Err(e) = l.release() {
                    eprintln!("{}: not let go: {e}", l.name.host);
                }
            }
        }
        if self.held.is_empty()
            && let Some(index) = self.index.take()
        {
            let _ = index.release();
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

/// Each published port on the wildcard translated to the engine's socket for it (the same port: the socket is bound on
/// every address); a UDP one as `<port>/udp` (decision 0026), which a network daemon from before UDP skips.
fn translate_published(lease: &Lease, published: &[Published]) -> Result<(), doze_names::Error> {
    for p in published {
        if p.host_ip != IpAddr::V4(Ipv4Addr::UNSPECIFIED) {
            continue;
        }
        match p.protocol {
            Protocol::Tcp => lease.forward(p.host_port, p.host_port)?,
            Protocol::Udp => lease.forward_udp(p.host_port, p.host_port)?,
            Protocol::Sctp => {}
        }
    }
    Ok(())
}

impl<F: doze_fs::fs::Fs> super::Engine<F> {
    /// The doze root (PEM) a container with these labels is to trust: when it asks ([`TRUST_LABEL`]) and Doze's home
    /// has made one. Read at each plan, so a rotated root reaches the container at its next start.
    #[allow(clippy::print_stderr)] // WHY: a container that asked and got nothing is told in the daemon's log
    pub(crate) fn root_to_trust(&self, labels: &BTreeMap<String, String>) -> Option<String> {
        if !rule::truthy(labels.get(TRUST_LABEL)) {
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
