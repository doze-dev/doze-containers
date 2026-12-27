//! Removing a container whose record is damaged or gone (`state/aside.rs`), by its id: the one way to have its files freed.

use std::sync::Arc;

use doze_containers_proto::guest::{Answer, ContainerState, Op};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;

use super::needs::RECORD_DAMAGED;
use super::{Engine, fault, host};
use crate::agent::Agent;
use crate::state::{Aside, Garbage};

/// The shortest beginning of an id that names one: what Docker shows of it.
const SHORT: usize = 12;

fn runs(agent: &Arc<dyn Agent>, id: &str) -> Result<bool, Fault> {
    let Answer::Listed(listed) = agent.call(Op::List)? else {
        return Err(fault(ErrorCode::Protocol, "`list` answered something else"));
    };
    Ok(listed.iter().any(|l| {
        l.container == id && matches!(l.state, ContainerState::Running | ContainerState::Paused)
    }))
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
            && runs(&hold.agent(), id)?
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
