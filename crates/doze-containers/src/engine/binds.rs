//! Bind mounts from the Mac (`-v /Users/me/app:/app`): the directory is shared with the VM when a container needs
//! it, through the helper's one bind device, and the agent binds from it.
//!
//! What a container can reach of the Mac is what it was given; what the VM can reach is the union of what its
//! containers were given. A share is the directory bound (a file's directory for a file), or one already shared
//! that holds it; it is taken away when no container that may run again binds from it. A directory that was taken
//! away on the Mac and made again is another one, and is shared as such at the next start ([`folder`]). One that is
//! gone leaves the set, unless a container runs from it, before anything new is added ([`look`]): macOS refuses a set
//! with such a folder in it, and says nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};

use doze_containers_proto::guest::{Answer, Op, ShareSpec};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, Mount};

use super::{Engine, fault};
use crate::agent::Agent;
use crate::config::Config;
use crate::state::Phase;
use look::Found;

mod folder;
mod look;
mod replaced;
mod rule;
mod slow;
mod volume;

pub(crate) use look::Looks;
pub(crate) use replaced::Bound;
pub(crate) use rule::asked_for;
pub(crate) use volume::{check_options, said_elsewhere};

/// The device the helper shows bound directories through.
pub(crate) const TAG: &str = "doze-binds";

/// How long the agent has to answer a share request. One change of the set is made at a time
/// ([`Engine::binds_sync`]), so an agent that has stopped answering would hold every later start with a bind
/// and every removal behind the first: the change gives up, takes back what it did, and lets the next one in.
const AGENT_PATIENCE: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(300)
} else {
    std::time::Duration::from_secs(20)
};

/// How many times a start looks at its folders before it gives up on one that is replaced each time.
const LOOKS: usize = 5;

/// The directories shared through the bind device: the host directory, its name in the device.
pub(crate) type Shares = BTreeMap<String, String>;

/// Resolves each bind source as the Mac sees it (`/tmp` is `/private/tmp`, links followed), and makes a missing one
/// as Docker does: a `-v` source becomes a directory; a `--mount` source (named in `must_exist`) is refused.
///
/// A source is then held to the rule of what may be bound ([`rule`]), as the host resolves it. The rule comes
/// before anything is made: a refused `-v` leaves no folder behind.
///
/// # Errors
/// Docker's words for a `--mount` source that is not there, or a source that cannot be made; the rule's words
/// for a path that may not be bound.
pub(crate) fn resolve(
    config: &Config,
    request: &mut ContainerRequest,
    must_exist: &BTreeSet<String>,
) -> Result<(), Fault> {
    for mount in &mut request.mounts {
        let Mount::Bind { source, .. } = mount else {
            continue;
        };
        if is_engine_socket(source) {
            continue;
        }
        let path = Path::new(source.as_str());
        if !path.exists() {
            if must_exist.contains(source.as_str()) {
                return Err(gone(source));
            }
            rule::check(config, source, &resolved_ahead(path))?;
            std::fs::create_dir_all(path).map_err(|e| {
                fault(
                    ErrorCode::Invalid,
                    format!("error while creating mount source path '{source}': {e}"),
                )
            })?;
        }
        let real = std::fs::canonicalize(path)
            .map_err(|e| fault(ErrorCode::Invalid, format!("{source}: {e}")))?;
        rule::check(config, source, &real)?;
        *source = real.display().to_string();
    }
    Ok(())
}

/// Where a path that is not there yet will be, as the host resolves it: its nearest folder that exists,
/// resolved, and the rest of the path after it.
fn resolved_ahead(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut at = path;
    loop {
        if let Ok(real) = std::fs::canonicalize(at) {
            return rest.iter().rev().fold(real, |p, part| p.join(part));
        }
        match (at.parent(), at.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_owned());
                at = parent;
            }
            _ => return path.to_owned(),
        }
    }
}

/// Docker's words for a bind source that is not there.
fn gone(source: &str) -> Fault {
    fault(
        ErrorCode::Invalid,
        format!(
            "invalid mount config for type \"bind\": bind source path does not exist: {source}"
        ),
    )
}

/// A source that now leads somewhere else than when the container was made.
fn moved(source: &str, real: &Path) -> Fault {
    fault(
        ErrorCode::Invalid,
        format!(
            "invalid mount config for type \"bind\": {source} is now a link to {}; make the container again to bind what it leads to",
            real.display()
        ),
    )
}

/// What the helper's device is told to show: each share's name in the device, and its directory.
fn device_set(shares: &Shares) -> BTreeMap<String, String> {
    shares.iter().map(|(d, n)| (n.clone(), d.clone())).collect()
}

/// Docker's socket and the engine's own: bound as a socket of the agent's, not through a share.
fn is_engine_socket(source: &str) -> bool {
    source == "/var/run/docker.sock"
        || source.ends_with("/docker.sock")
        || source.ends_with("/engine.sock")
}

/// The directory to share for a source: its own if it is one, its parent's if it is a file.
fn share_dir(source: &str) -> PathBuf {
    let path = Path::new(source);
    if path.is_dir() {
        path.to_owned()
    } else {
        path.parent().unwrap_or(path).to_owned()
    }
}

/// How the set changes for a start.
#[derive(Default)]
struct Change {
    /// The directories to show, and their names.
    add: Vec<(String, String)>,
    /// Those shared before and no directory any more.
    gone: Vec<String>,
}

impl Change {
    fn is_none(&self) -> bool {
        self.add.is_empty() && self.gone.is_empty()
    }

    /// What `shares` lacks to hold `source`. The share that counts is the deepest that holds it, as for the agent;
    /// one that shows a directory since taken away is shown anew if there is one in its place, and is no share if
    /// there is not.
    fn hold(&mut self, shares: &mut Shares, source: &str) -> Result<(), Fault> {
        loop {
            let deepest = shares
                .iter()
                .filter(|(dir, _)| Path::new(source).starts_with(dir))
                .max_by_key(|(dir, _)| dir.len());
            let (dir, held) = match deepest {
                Some((dir, name)) if folder::shows(name, Path::new(dir)) => return Ok(()),
                Some((dir, _)) => (PathBuf::from(dir), true),
                None => (share_dir(source), false),
            };
            let path = dir.display().to_string();
            match folder::name_of(&dir) {
                Some(name) => {
                    shares.insert(path.clone(), name.clone());
                    self.add.push((path, name));
                    return Ok(());
                }
                None if held => {
                    shares.remove(&path);
                    self.gone.push(path);
                }
                None => return Err(gone(source)),
            }
        }
    }
}

impl<F: Fs> Engine<F> {
    /// What a Docker client is told at create of the request's binds: on a Mac, each bound folder with a great
    /// many files, with the measured cost and the volume that avoids it. Nothing on a Linux host, where a bind
    /// is the host's own file system.
    #[must_use]
    pub fn bind_warnings(&self, request: &ContainerRequest) -> Vec<String> {
        if self.config.hosted {
            return Vec::new();
        }
        slow::warnings(request)
    }

    /// Before a start: every directory the container binds from is shared, the helper's device shows it and the
    /// agent knows it. The device is changed once for all of them: the helper's `binds` op replaces its whole
    /// set, so the set sent is always every share there is.
    pub(crate) fn share_binds(
        self: &Arc<Self>,
        agent: &Arc<dyn Agent>,
        request: &ContainerRequest,
    ) -> Result<(), Fault> {
        // On a Linux host a bind's source is the agent's own path: nothing to share, nothing to watch. A source
        // that is gone is still said here, in the same words as on a Mac, and not made again.
        if self.config.hosted {
            let missing = request.mounts.iter().find_map(|mount| match mount {
                Mount::Bind { source, .. }
                    if !is_engine_socket(source) && !Path::new(source).exists() =>
                {
                    Some(gone(source))
                }
                _ => None,
            });
            return missing.map_or(Ok(()), Err);
        }
        let found = self.look_at_folders(request);
        // One change of the set at a time, from reading it to the device showing it (`Engine::binds_sync`).
        let _one = self
            .binds_sync
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut last = Change::default();
        for _ in 0..LOOKS {
            // The helper opens a folder by its path, a moment after it was looked at here. So it is looked at again,
            // until there was nothing to change: what was shown is then what is there.
            match self.change_for(request) {
                Ok(change) if change.is_none() => {
                    // Also when every source was shared already (by a daemon before this one, which the agent
                    // remembers).
                    self.rewatch();
                    return Ok(());
                }
                Ok(change) => {
                    if let Err(why) = self.make(agent, &change, &found) {
                        // One of its own folders that went away meanwhile is said in the words for that.
                        return Err(self.change_for(request).err().unwrap_or(why));
                    }
                    last = change;
                }
                Err(why) => {
                    self.take_back(agent, &last, &found);
                    return Err(why);
                }
            }
        }
        self.take_back(agent, &last, &found);
        Err(fault(
            ErrorCode::Conflict,
            "a folder this container binds is being replaced on the Mac again and again; start it when that has ended",
        ))
    }

    /// Before a change of the set, and before its lock is taken, since a disk that has died may never answer: which of
    /// the shared folders are gone. The container's own are asked for first; one that does not answer holds this start
    /// and no other.
    fn look_at_folders(&self, request: &ContainerRequest) -> Found {
        let mut any = false;
        for mount in &request.mounts {
            if let Mount::Bind { source, .. } = mount
                && !is_engine_socket(source)
            {
                any = true;
                let _ = std::fs::metadata(source);
            }
        }
        if !any {
            return Found::default();
        }
        let shared = self.lock().shares.keys().cloned().collect();
        self.looks.at(shared)
    }

    /// Takes the folders that are gone out of the set. One that a container runs from stays: files it has open there are
    /// still written to, and are lost to it once the device shows the folder no more.
    fn leave_out(&self, agent: &Arc<dyn Agent>, gone: &BTreeSet<String>) -> Result<(), Fault> {
        for dir in gone {
            // It may have come back since it was looked at.
            if !self.lock().shares.contains_key(dir) || look::is_gone(dir) != Some(true) {
                continue;
            }
            let host_path = dir.clone();
            match agent.call_within(Op::ShareRemove { host_path }, AGENT_PATIENCE) {
                Err(why) if why.code == ErrorCode::Conflict => continue,
                Err(why) if why.code != ErrorCode::NotFound => return Err(why),
                _ => {}
            }
            self.lock().shares.remove(dir);
        }
        Ok(())
    }

    /// What the set lacks for a start of `request`.
    fn change_for(&self, request: &ContainerRequest) -> Result<Change, Fault> {
        let mut wanted = self.lock().shares.clone();
        let mut change = Change::default();
        for mount in &request.mounts {
            let Mount::Bind { source, .. } = mount else {
                continue;
            };
            if is_engine_socket(source) {
                continue;
            }
            // Gone since the container was made (deleted while it, or the VM, was down): said here, by name.
            // Nothing is made in its place and its parent is not shared for it.
            if !Path::new(source).exists() {
                return Err(gone(source));
            }
            // What the name leads to may have changed since create (a folder replaced by a link): the rule is
            // for what is shared now.
            let real = std::fs::canonicalize(source).map_err(|_| gone(source))?;
            if real != Path::new(source) {
                rule::check(&self.config, source, &real)?;
                return Err(moved(source, &real));
            }
            change.hold(&mut wanted, source)?;
        }
        Ok(change)
    }

    /// The folders this start had shown are shown no more: one of them may not be what was looked at.
    fn take_back(&self, agent: &Arc<dyn Agent>, change: &Change, found: &Found) {
        if change.add.is_empty() {
            return;
        }
        for (dir, _) in &change.add {
            let _ = self.let_go(agent, dir);
        }
        let dirs = self.without(change);
        let _ = self.vmm.set_binds(&dirs, &found.names(&dirs));
    }

    /// The set without what a change added: what the device is to show then.
    fn without(&self, change: &Change) -> BTreeMap<String, String> {
        let mut inner = self.lock();
        for (dir, _) in &change.add {
            inner.shares.remove(dir);
        }
        device_set(&inner.shares)
    }

    /// Makes a change of the set: the agent lets go of what is gone, and the device and then the agent are told of
    /// what is new.
    fn make(&self, agent: &Arc<dyn Agent>, change: &Change, found: &Found) -> Result<(), Fault> {
        for dir in &change.gone {
            self.let_go(agent, dir)?;
            self.lock().shares.remove(dir);
        }
        if !change.add.is_empty() {
            self.leave_out(agent, &found.gone)?;
            let dirs = {
                let mut inner = self.lock();
                inner.shares.extend(change.add.iter().cloned());
                device_set(&inner.shares)
            };
            if let Err(why) = self.add_shares(agent, &dirs, &change.add, found) {
                // The device may show what was just taken back: it is made the engine's set again.
                let dirs = self.without(change);
                let _ = self.vmm.set_binds(&dirs, &found.names(&dirs));
                return Err(why);
            }
        }
        Ok(())
    }

    fn add_shares(
        &self,
        agent: &Arc<dyn Agent>,
        dirs: &BTreeMap<String, String>,
        new: &[(String, String)],
        found: &Found,
    ) -> Result<(), Fault> {
        let gone = dirs.values().find(|dir| found.gone.contains(*dir));
        if let (false, Some(dir)) = (self.vmm.set_binds(dirs, &found.names(dirs))?, gone) {
            return Err(self.in_its_place(agent, dir));
        }
        for (dir, name) in new {
            let spec = ShareSpec {
                host_path: dir.clone(),
                tag: TAG.to_owned(),
                name: Some(name.clone()),
                read_only: false,
            };
            let mut added = agent.call_within(Op::ShareAdd(spec.clone()), AGENT_PATIENCE);
            if added.as_ref().is_err_and(|f| f.code == ErrorCode::Conflict) {
                // An agent from before 0.1.11, in a VM taken over: it holds the directory under the name of the
                // one that was there, and takes another only once it has let go of that.
                self.let_go(agent, dir)?;
                added = agent.call_within(Op::ShareAdd(spec), AGENT_PATIENCE);
            }
            match added {
                Ok(_) => {}
                Err(f) if f.code == ErrorCode::Unchanged => {}
                Err(f) => return Err(f),
            }
        }
        Ok(())
    }

    /// The agent forgets a directory that is not there any more, or is another now. It does not while a container
    /// runs from the old one: the start says which.
    fn let_go(&self, agent: &Arc<dyn Agent>, dir: &str) -> Result<(), Fault> {
        let host_path = dir.to_owned();
        match agent.call_within(Op::ShareRemove { host_path }, AGENT_PATIENCE) {
            Ok(_) => Ok(()),
            Err(f) if f.code == ErrorCode::NotFound => Ok(()),
            Err(f) if f.code == ErrorCode::Conflict => Err(self.in_its_place(agent, dir)),
            Err(f) => Err(f),
        }
    }

    /// Why a folder that is gone is in the way of a start: a container still runs from it.
    fn in_its_place(&self, agent: &Arc<dyn Agent>, dir: &str) -> Fault {
        let users = match agent.call_within(Op::ShareList, AGENT_PATIENCE) {
            Ok(Answer::Shares(all)) => all
                .into_iter()
                .find(|s| s.spec.host_path == dir)
                .map(|s| s.used_by)
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        let inner = self.lock();
        let mut names = Vec::new();
        for user in users.iter().filter_map(|id| inner.store.containers.get(id)) {
            if matches!(user.phase, Phase::Running | Phase::Paused) {
                names.push(user.name.as_str());
            }
        }
        // An agent from before 0.1.11 also keeps it for a container that has ended.
        let first = if names.is_empty() {
            "stop the engine".to_owned()
        } else {
            format!("stop {}", names.join(" and "))
        };
        fault(
            ErrorCode::Conflict,
            format!(
                "{dir} was taken away or replaced on the Mac while a container was using it: {first}, then start this one again"
            ),
        )
    }

    /// A daemon that takes over a VM another daemon left: the device still shows what that daemon shared, and
    /// the agent knows each share. They are this daemon's from now on; without them its first `binds` op would
    /// take every running container's directory away.
    pub(crate) fn adopt_shares(&self, agent: &Arc<dyn Agent>) {
        let Ok(Answer::Shares(listed)) = agent.call(Op::ShareList) else {
            return;
        };
        let mut inner = self.lock();
        for share in listed {
            if let (true, Some(name)) = (share.spec.tag == TAG, share.spec.name) {
                inner.shares.insert(share.spec.host_path, name);
            }
        }
    }

    /// Every folder and file that a container binds. One that runs has what it was started with, wherever a link in a
    /// folder volume's `device=` leads by now; any other gets what its next start would find.
    fn bound_sources(&self) -> Vec<String> {
        let (mut sources, others) = {
            let inner = self.lock();
            let (mut sources, mut others) = (Vec::new(), Vec::new());
            for (id, record) in &inner.store.containers {
                match inner.runtime.get(id).filter(|r| r.ticket.is_some()) {
                    Some(run) => sources.extend(run.binds.iter().map(|b| b.source.clone())),
                    None => others.push(record.request.clone()),
                }
            }
            (sources, others)
        };
        // The folders are looked at without the engine's lock.
        for request in &others {
            for mount in self.as_binds(request).mounts {
                if let Mount::Bind { source, .. } = mount {
                    sources.push(source);
                }
            }
        }
        sources
    }

    /// After a container is removed: shares that no remaining container binds from are taken away.
    pub(crate) fn unshare_unused(self: &Arc<Self>) {
        // One change of the set at a time, from reading it to the device showing it (`Engine::binds_sync`).
        let _one = self
            .binds_sync
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let sources = self.bound_sources();
        let (unused, agent) = {
            let inner = self.lock();
            let unused: Vec<String> = inner
                .shares
                .keys()
                .filter(|dir| {
                    !sources
                        .iter()
                        .any(|s| Path::new(s).starts_with(dir.as_str()))
                })
                .cloned()
                .collect();
            (unused, inner.agent.clone())
        };
        if unused.is_empty() {
            return;
        }
        let mut kept = Vec::new();
        if let Some(agent) = &agent {
            for dir in &unused {
                // An agent that does not answer is not asked for the rest: each would wait as long again.
                let removed = agent.call_within(
                    Op::ShareRemove {
                        host_path: dir.clone(),
                    },
                    AGENT_PATIENCE,
                );
                match removed {
                    // A container that runs has it, whatever is known here.
                    Err(why) if why.code == ErrorCode::Conflict => kept.push(dir),
                    Err(why) if why.message.contains("did not answer") => break,
                    _ => {}
                }
            }
        }
        let dirs = {
            let mut inner = self.lock();
            for dir in unused.iter().filter(|dir| !kept.contains(dir)) {
                inner.shares.remove(dir);
            }
            device_set(&inner.shares)
        };
        if agent.is_some() {
            let _ = self.vmm.set_binds(&dirs, &self.looks.known().names(&dirs));
        }
        self.rewatch();
    }
}
