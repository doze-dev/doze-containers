//! How a container is to be judged ready: what a client asked for (`container.ready`), over what its labels say, over
//! the engine's own default. What is asked may change while the container lives, and a run under way is then judged
//! again; it is no part of what the container was made from.

use std::sync::Arc;

use doze_containers_policy::{Millis, READY_WITHIN, ReadyAction};
use doze_containers_proto::control::{
    READY_WITHIN_MOST_MS, ReadyAsk, ReadyProbe, parse_ready_within,
};
use doze_containers_proto::guest::{LISTENERS_FEATURE, LISTENING_FEATURE};
use doze_containers_proto::{ErrorCode, Fault, labels};
use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, HealthConfig, Protocol};

use super::run::By;
use crate::agent::Agent;
use crate::engine::{Engine, Inner, fault};
use crate::logs::Position;
use crate::state::{ContainerRecord, What};

/// The probe and the bound a container names, checked: what was asked for, else its labels read, and what they lean on
/// there. `health`: whether it has a health check.
///
/// # Errors
/// `invalid`, with what is wrong.
pub(in crate::engine) fn named(
    request: &ContainerRequest,
    asked: Option<&ReadyAsk>,
    health: bool,
) -> Result<(Option<ReadyProbe>, Option<Millis>), Fault> {
    let invalid = |why: String| fault(ErrorCode::Invalid, why);
    let label = |name: &str| request.labels.get(name);
    let probe = asked
        .and_then(|a| a.probe.as_ref())
        .or_else(|| label(labels::READY))
        .map(|said| ReadyProbe::parse(said))
        .transpose()
        .map_err(invalid)?;
    let within = match asked.and_then(|a| a.within_ms) {
        Some(ms) if (1..=READY_WITHIN_MOST_MS).contains(&ms) => Some(ms),
        Some(ms) => {
            return Err(invalid(format!(
                "ready within {ms} ms: want from 1 to {READY_WITHIN_MOST_MS}"
            )));
        }
        None => label(labels::READY_WITHIN)
            .map(|said| parse_ready_within(said))
            .transpose()
            .map_err(invalid)?,
    };
    match &probe {
        Some(ReadyProbe::Health) if !health => Err(invalid(format!(
            "{}=health needs a health check, and neither the image nor the request has one",
            labels::READY
        ))),
        Some(ReadyProbe::Http { port: None, path })
            if !request.ports.iter().any(|p| p.protocol == Protocol::Tcp) =>
        {
            Err(invalid(format!(
                "{}=http:{path} names no port and the container publishes none: http:PORT{path}",
                labels::READY
            )))
        }
        _ => Ok((probe, within)),
    }
}

/// The TCP ports of the container that are published, lowest first.
fn published_tcp<F: Fs>(inner: &Inner<F>, id: &str) -> Vec<u16> {
    let published = &inner.store.net.state.published;
    let mut ports: Vec<u16> = published
        .iter()
        .filter(|p| p.container == id && p.protocol == Protocol::Tcp)
        .map(|p| p.container_port)
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

/// Whether the agent says what a container listens on.
fn says_ports(agent: &dyn Agent) -> bool {
    let features = agent.capabilities().features;
    features
        .iter()
        .any(|f| f == LISTENERS_FEATURE || f == LISTENING_FEATURE)
}

/// A container to be judged again, the agent that is asked, and where its run's output begins in the log.
type Judged = (ContainerRecord, Arc<dyn Agent>, (Position, u64));

impl<F: Fs> Engine<F> {
    /// What a run of `record` is probed by, and how long it is given.
    pub(super) fn ready_by(
        &self,
        agent: &dyn Agent,
        record: &ContainerRecord,
        health: Option<&HealthConfig>,
        (from, since): (Position, u64),
    ) -> (By, Millis) {
        // Checked when it was created, and when it was asked.
        let named = named(&record.request, record.ready.as_ref(), health.is_some());
        let (probe, within) = named.unwrap_or_default();
        let ports = published_tcp(&self.lock(), &record.id);
        let by = match (probe, health) {
            (Some(ReadyProbe::Exec(argv)), _) => By::Exec(argv),
            (Some(ReadyProbe::Log(text)), _) => By::Log { text, from, since },
            (Some(ReadyProbe::Http { port, path }), _) => {
                match port.or_else(|| ports.first().copied()) {
                    Some(port) => By::Http { port, path },
                    None => By::Running,
                }
            }
            (Some(ReadyProbe::Health), Some(check)) => By::Health(check.clone()),
            _ if ports.is_empty() || !says_ports(agent) => By::Running,
            (Some(ReadyProbe::Port), _) => By::Ports(ports),
            _ => By::AnyPort(ports),
        };
        (by, within.unwrap_or(READY_WITHIN))
    }

    /// `container.ready` that says how: kept with the container for this run and every later one.
    ///
    /// # Errors
    /// `not-found`; `invalid` when it cannot be probed so.
    pub(crate) fn ask_ready(self: &Arc<Self>, name: &str, asked: &ReadyAsk) -> Result<(), Fault> {
        let record = self.inspect(name)?;
        if record.ready.as_ref() == Some(asked) {
            return Ok(());
        }
        let health = self.health_config(&record);
        named(&record.request, Some(asked), health.is_some())?;
        self.change(&record.id, true, |record, _| {
            record.ready = Some(asked.clone());
            true
        })?;
        self.judge_again(&record.id);
        Ok(())
    }

    /// Judges the run under way as its container is to be judged now, when that is not how it is judged already.
    pub(super) fn judge_again(self: &Arc<Self>, id: &str) {
        while let Some((record, agent, from)) = self.judged_otherwise(id) {
            let health = self.health_config(&record);
            let judged = self.ready_by(&*agent, &record, health.as_ref(), from);
            let probed = {
                let mut inner = self.lock();
                let said = inner.store.containers.get(id).map(|c| c.ready.clone());
                let Some(runtime) = inner.runtime.get_mut(id) else {
                    return;
                };
                if said.as_ref() != Some(&record.ready) {
                    // Said otherwise again meanwhile.
                    continue;
                }
                runtime.ready.asked.clone_from(&record.ready);
                let action = runtime.ready.judged_anew(judged);
                let run = (runtime.generation, runtime.ready.chain);
                self.emit(&mut inner, What::Container { id: id.to_owned() }, None);
                self.changed.notify_all();
                matches!(action, ReadyAction::Probe { .. }).then_some(run)
            };
            if let Some(run) = probed {
                self.probe_ready_in(id, run, 0);
            }
            self.publish_in_kernel();
        }
    }

    /// The container of a run that is judged otherwise than was asked last, the agent, and where its log begins.
    fn judged_otherwise(&self, id: &str) -> Option<Judged> {
        let inner = self.lock();
        let run = inner.runtime.get(id).filter(|r| !r.ready.is_off())?;
        let record = inner.store.containers.get(id)?;
        if record.ready == run.ready.asked {
            return None;
        }
        Some((record.clone(), inner.agent.clone()?, run.ready.log_from))
    }
}
