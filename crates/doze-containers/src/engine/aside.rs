//! Removing a container whose record is damaged or gone (`state/aside.rs`), by its id: the one way to have its files freed.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, ContainerState, Op};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, Mount};

use super::needs::RECORD_DAMAGED;
use super::removing::named;
use super::{Engine, fault, host};
use crate::agent::Agent;
use crate::state::{Aside, Garbage};

/// The shortest beginning of an id that names one: what Docker shows of it.
const SHORT: usize = 12;

/// How long a start waits for a container set aside to end: the usual time to stop, and a little. The agent kills it once
/// it has had its own.
const PATIENCE: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 12_000 });

/// The containers of `ids` that the guest runs.
fn running<'a>(
    agent: &Arc<dyn Agent>,
    ids: impl Iterator<Item = &'a str>,
) -> Result<Vec<&'a str>, Fault> {
    let Answer::Listed(listed) = agent.call(Op::List)? else {
        return Err(fault(ErrorCode::Protocol, "`list` answered something else"));
    };
    let runs = |id: &&str| {
        listed.iter().any(|l| {
            l.container == *id
                && matches!(l.state, ContainerState::Running | ContainerState::Paused)
        })
    };
    Ok(ids.filter(runs).collect())
}

/// Which of the containers `ids` has a volume or a folder of `request` mounted, as the guest has it from its start.
fn shares_data<'a>(
    agent: &Arc<dyn Agent>,
    hosted: bool,
    ids: &[&'a str],
    request: &ContainerRequest,
) -> Result<Option<&'a str>, Fault> {
    let sources: Vec<&Path> = request
        .mounts
        .iter()
        .filter_map(|m| match m {
            Mount::Bind { source, .. } => Some(Path::new(source)),
            _ => None,
        })
        .collect();
    let mut holds: Vec<String> = Vec::new();
    if named(request).next().is_some() {
        let asked = agent.call(Op::VolumeList { sizes: false })?;
        let Answer::Volumes { volumes, .. } = asked else {
            return Err(fault(
                ErrorCode::Protocol,
                "`volume-list` answered something else",
            ));
        };
        let ours = |name: &String| named(request).any(|n| n == name);
        let ours = volumes.into_iter().filter(|v| ours(&v.name));
        holds.extend(ours.flat_map(|v| v.used_by));
    }
    if hosted && !sources.is_empty() {
        // No agent of a host knows which folders a container has: it may be any.
        return Ok(ids.first().copied());
    }
    if !sources.is_empty() {
        let Answer::Shares(shares) = agent.call(Op::ShareList)? else {
            return Err(fault(
                ErrorCode::Protocol,
                "`share-list` answered something else",
            ));
        };
        // One above the other's folder has its files too. Which folder under a share the other one has, the guest does not say:
        // for one that has a folder beside this one, both under a shared one, this start waits without need.
        let ours = |shared: &str| {
            let shared = Path::new(shared);
            sources
                .iter()
                .any(|s| s.starts_with(shared) || shared.starts_with(s))
        };
        let ours = shares.into_iter().filter(|s| ours(&s.spec.host_path));
        holds.extend(ours.flat_map(|s| s.used_by));
    }
    Ok(ids.iter().copied().find(|id| holds.iter().any(|h| h == id)))
}

impl<F: Fs> Engine<F> {
    /// The containers set aside, looked at now: the notice of one that a person dealt with is taken back.
    pub(super) fn aside_now(&self) -> Result<Vec<Aside>, Fault> {
        let mut inner = self.lock();
        let aside = inner.store.look_aside().map_err(host)?.to_vec();
        let said = inner.needs.iter().filter(|n| n.kind == RECORD_DAMAGED);
        let mut over: Vec<String> = said.map(|n| n.subject.clone()).collect();
        over.retain(|id| aside.iter().all(|a| a.id != *id));
        for id in over {
            self.need_over(&mut inner, RECORD_DAMAGED, &id);
        }
        Ok(aside)
    }

    /// Before a start: no container set aside may still run on its data. One was asked to end when it was found
    /// (`end_unknown`), which takes a while: two databases on one directory damage it.
    ///
    /// # Errors
    /// `conflict`: it has not ended in [`PATIENCE`].
    pub(super) fn none_set_aside_writes(
        &self,
        agent: &Arc<dyn Agent>,
        request: &ContainerRequest,
    ) -> Result<(), Fault> {
        let aside = self.lock().store.aside.clone();
        if aside.is_empty() || request.mounts.is_empty() {
            return Ok(());
        }
        let until = Instant::now() + PATIENCE;
        loop {
            let ids = running(agent, aside.iter().map(|a| a.id.as_str()))?;
            if ids.is_empty() {
                return Ok(());
            }
            let Some(id) = shares_data(agent, self.config.hosted, &ids, request)? else {
                return Ok(());
            };
            if Instant::now() >= until {
                let short = id.get(..SHORT).unwrap_or(id);
                let mut why = fault(
                    ErrorCode::Conflict,
                    format!(
                        "the container {short}, whose record is damaged or gone, still runs on the same data: nothing is \
                         started beside it"
                    ),
                );
                why.hint = Some(format!(
                    "it was asked to end: try again in a moment, or end it now with docker rm -f {short}, which leaves \
                     its volumes"
                ));
                return Err(why);
            }
            std::thread::sleep(PATIENCE / 60);
        }
    }

    /// The id of the container set aside that `name` names, if one is.
    fn aside_named(&self, name: &str) -> Option<String> {
        let inner = self.lock();
        let mut named = inner.store.aside.iter().filter(|a| a.id.starts_with(name));
        let found = named.next().filter(|_| name.len() >= SHORT)?.id.clone();
        named.next().is_none().then_some(found)
    }

    /// `container.remove` of a container set aside; `None` if `name` is none. Its files go now, or at the next wake; what
    /// is left of its record goes too. Its volumes stay: which they are is not known.
    pub(super) fn remove_aside(
        self: &Arc<Self>,
        name: &str,
        force: bool,
    ) -> Option<Result<(), Fault>> {
        let id = self.aside_named(name)?;
        Some(self.free_aside(&id, force))
    }

    fn free_aside(self: &Arc<Self>, id: &str, force: bool) -> Result<(), Fault> {
        let hold = self.hold_awake_vm();
        if let Some(hold) = &hold
            && !running(hold.agent(), std::iter::once(id))?.is_empty()
        {
            if !force {
                let message = format!(
                    "cannot remove container \"{id}\": container is running: stop the container before removing or force remove"
                );
                return Err(fault(ErrorCode::Conflict, message));
            }
            let container = id.to_owned();
            let _ = hold.agent().call(Op::Signal {
                container,
                signal: 9,
                all: true,
            });
        }
        {
            let mut inner = self.lock();
            // Written down first: a crash after this has the files released at the next wake.
            inner.store.garbage.push(Garbage {
                id: id.to_owned(),
                layers: Vec::new(),
                volumes: Vec::new(),
            });
            if let Err(why) = inner.store.save_garbage() {
                inner.store.garbage.retain(|g| g.id != id);
                return Err(host(why));
            }
            inner.store.aside_over(id).map_err(host)?;
            self.need_over(&mut inner, RECORD_DAMAGED, id);
        }
        if hold.is_some() {
            self.release_now(id.to_owned());
        }
        Ok(())
    }
}
