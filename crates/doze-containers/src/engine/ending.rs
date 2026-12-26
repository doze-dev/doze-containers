//! How a container's process is ended: one rule for every end that is not a kill from the start (a stop, a restart, the
//! engine's stop, a sleep). Its own stop signal, its own time, then SIGKILL. The guest's agent is told the rule with
//! the start, for the end that is its own to make: the VM's, with the container running.

use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, Op, StopRule};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::parse_signal;

use super::{Engine, Inner, fault};
use crate::agent::Agent;
use crate::state::ContainerRecord;

const SIGKILL: i32 = 9;
/// How long the end of a process that a signal did not find is waited for.
const ENDED: Duration = Duration::from_secs(2);
/// How long the end of a process that was killed is waited for.
const DIES: Duration = Duration::from_secs(10);

/// How many looks in a row must find that a signal would be thrown away.
const LOOKS: u32 = 3;
/// Between two of them. A program that was just thawed starts threads, and has every signal blocked for a moment.
const LOOK_EVERY: Duration = Duration::from_millis(2);
/// How long it is looked at. One that cannot be told by then hears it.
const LOOK_FOR: Duration = Duration::from_millis(150);

/// One look at whether `signal` would reach the container's first process: a request of its own, a few files read, so that
/// nobody waits long for the agent meanwhile. `None`: the agent is not sure this time. One that cannot say refuses it, and
/// that is a yes.
fn look(agent: &Arc<dyn Agent>, id: &str, signal: i32) -> Option<bool> {
    let look = agent.call(Op::Signal {
        container: id.to_owned(),
        signal: -signal,
        all: false,
    });
    match look {
        Ok(Answer::Processes(it)) if it.is_empty() => None,
        Ok(Answer::Processes(_)) => Some(false),
        _ => Some(true),
    }
}

/// Whether `signal` would reach the container's first process, for all that can be told: only what the agent is sure of,
/// [`LOOKS`] times running, is no.
fn hears(agent: &Arc<dyn Agent>, id: &str, signal: i32) -> bool {
    let until = Instant::now() + LOOK_FOR;
    let mut unheard = 0;
    while Instant::now() < until {
        match look(agent, id, signal) {
            None => unheard = 0,
            Some(false) => unheard += 1,
            Some(true) => return true,
        }
        if unheard >= LOOKS {
            return false;
        }
        std::thread::sleep(LOOK_EVERY);
    }
    true
}

/// What an end is to those who watch the container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ending {
    /// A stop: its signals are told as Docker's `kill` events, and a kill is noted on its record.
    Stop,
    /// A sleep: the container is running to Docker's clients, and nothing is told but that it sleeps.
    Sleep,
}

/// Why a process that was to end runs still.
#[derive(Debug)]
pub(super) enum NotEnded {
    /// The agent could not kill it.
    Refused(Fault),
    /// It was killed, and its exit has not come in [`DIES`]: it may wait for a disk. It will come.
    Dying(Fault),
}

impl From<NotEnded> for Fault {
    fn from(why: NotEnded) -> Self {
        let (NotEnded::Refused(why) | NotEnded::Dying(why)) = why;
        why
    }
}

impl<F: Fs> Engine<F> {
    /// The signal that asks this container to stop and the seconds it then gets: the request's, the image's,
    /// or SIGTERM and ten.
    pub(super) fn stop_rule(&self, record: &ContainerRecord) -> StopRule {
        let image = self
            .lock()
            .store
            .images
            .iter()
            .find(|i| i.digest == record.image_digest)
            .cloned();
        let image = image.and_then(|i| self.image_config(&i).ok());
        let of_image = image.as_ref().map(|c| &c.config);
        let default = StopRule::default();
        let named = record.request.stop_signal.as_deref();
        let signal = named
            .or_else(|| of_image.map(|c| c.stop_signal.as_str()))
            .filter(|name| !name.is_empty())
            .and_then(|name| parse_signal(name).ok())
            .map_or(default.signal, |s| i32::from(s.number()));
        let secs = record.request.stop_timeout;
        let grace_secs = secs
            .or_else(|| of_image.and_then(|c| c.stop_timeout))
            .and_then(|secs| u32::try_from(secs).ok())
            .unwrap_or(default.grace_secs);
        StopRule { signal, grace_secs }
    }

    /// Asks a container's process to end by its [`Engine::stop_rule`] (`grace_secs` in place of its own time, where the
    /// one who asks names one) and kills everything in it if it has not by then. Back once it is `down`.
    ///
    /// It is thawed first: paused by the user, or dozing before it sleeps, its process would take no signal but the
    /// last.
    ///
    /// A sleep does not wait for a process the signal never reached: the first process of a container that has no handler
    /// for it (`sh -c`, a program run by `node`, `bun` or `python`) has it thrown away by the kernel, and would run on
    /// untold until it is killed. The agent is asked before it is sent ([`hears`]) and once after. Killed at once it ends no differently,
    /// and whoever uses it meanwhile does not wait out its ten seconds. With any doubt it is given its time: a program
    /// that did hear it is writing down what it holds. A stop keeps Docker's rule, and always gives the time.
    ///
    /// A process that ended by itself is ended here too: its container runs until its last output is delivered, and a
    /// client may not read it. The signal finds nothing then; the kill lets the output go.
    ///
    /// # Errors
    /// The agent could not kill it, or it did not die of SIGKILL.
    pub(super) fn end(
        &self,
        agent: &Arc<dyn Agent>,
        record: &ContainerRecord,
        grace_secs: Option<u32>,
        ending: Ending,
        down: impl Fn(&Inner<F>, &ContainerRecord) -> bool,
    ) -> Result<(), NotEnded> {
        let id = &record.id;
        let rule = self.stop_rule(record);
        let grace_secs = grace_secs.unwrap_or(rule.grace_secs);
        let is_down = |within| !matches!(self.wait_until(id, within, &down), Some((_, false)));
        let signal = |signal: i32| {
            agent.call(Op::Signal {
                container: id.clone(),
                signal,
                all: signal == SIGKILL,
            })?;
            if ending == Ending::Stop {
                self.emit_kill(record, signal);
            }
            Ok::<(), Fault>(())
        };
        // One that is not frozen is refused, and is as it should be.
        let _ = agent.call(Op::Thaw {
            container: id.clone(),
        });
        let told = ending == Ending::Stop || hears(agent, id, rule.signal);
        if signal(rule.signal).is_err() {
            // Its process ended just before: its end is on its way, unless nobody reads its output.
            if is_down(ENDED) {
                return Ok(());
            }
        } else {
            // Its handler may have come between the last look and the signal. Then it is there now.
            let told = told || hears(agent, id, rule.signal);
            let grace = if told {
                Duration::from_secs(u64::from(grace_secs))
            } else {
                Duration::ZERO
            };
            if is_down(grace) {
                return Ok(());
            }
            if ending == Ending::Stop {
                self.forced(id, grace_secs).map_err(NotEnded::Refused)?;
            }
        }
        let killed = signal(SIGKILL);
        if is_down(if killed.is_ok() { DIES } else { ENDED }) {
            return Ok(());
        }
        killed.map_err(NotEnded::Refused)?;
        Err(NotEnded::Dying(fault(
            ErrorCode::Internal,
            format!("the container {} did not die of SIGKILL", record.name),
        )))
    }
}
