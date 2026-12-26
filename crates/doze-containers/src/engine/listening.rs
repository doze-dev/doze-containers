//! The TCP ports each running container listens on, as the agent says them (`listening`), kept for the views
//! (`ContainerView::listening`): the page says each, ports never exposed or published included, and how it is reached.
//!
//! Nothing is woken to learn them and nothing polls on its own: a look rides on what already asks the agent. One a
//! second after a start (with the first memory sample), two more while a slow server is still coming up
//! ([`LATER`]), and then with each `stats` the engine asks anyway (the load check every 30 s while containers run,
//! a meter while a window shows them), at most once each [`LOOK_EVERY`]. A sleeping container keeps the list from
//! before it slept. An agent without the `listening` feature is not asked, and the views then say nothing.
//!
//! An agent with the `listeners` feature is asked for its loopback-only ports as well (`ContainerView::loopback_only`:
//! a dev server on 127.0.0.1, which nothing outside the container reaches); one with `listening` alone is asked for
//! the others, and the loopback list is then not known.

use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, LISTENERS_FEATURE, LISTENING_FEATURE, Listeners, Op};
use doze_fs::fs::Fs;

use super::Engine;

/// What the agent last said a container listens on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Heard {
    /// On every address or one of its interfaces': what its name and its published ports can reach.
    pub open: Vec<u16>,
    /// On its loopback alone; `None` from an agent that cannot say.
    pub loopback: Option<Vec<u16>>,
}

impl Heard {
    /// What an agent without the `listeners` feature says: the open ports alone.
    pub(crate) fn open(open: Vec<u16>) -> Self {
        Self {
            open,
            loopback: None,
        }
    }
}

/// The ports a run was heard to listen on by its loopback alone, and since when: nothing outside the container reaches
/// them.
#[derive(Debug, Clone, Default)]
pub(crate) struct Alone(Vec<(u16, Instant)>);

/// How long a port may listen on the loopback alone before connections to it are no longer held. A moment is given: some
/// images set themselves up with a server there first (`mongo`), and open the port when they are done.
const ALONE_MOST: Duration = Duration::from_secs(5);

impl Alone {
    fn heard(&mut self, heard: &Heard) {
        let now = Instant::now();
        let ports = heard.loopback.iter().flatten();
        let alone = ports.filter(|p| !heard.open.contains(p)).map(|p| {
            let known = self.0.iter().find(|(port, _)| port == p);
            (*p, known.map_or(now, |(_, since)| *since))
        });
        self.0 = alone.collect();
    }

    /// Whether `port` has been on the loopback alone for longer than a server's setting up takes.
    pub(super) fn for_good(&self, port: u16) -> bool {
        self.0
            .iter()
            .any(|(p, since)| *p == port && since.elapsed() >= ALONE_MOST)
    }
}

/// Asks `agent` what `id` listens on, in the richer form it can answer; `None` when it cannot say.
pub(super) fn ask(agent: &dyn crate::agent::Agent, id: &str) -> Option<Heard> {
    let features = agent.capabilities().features;
    let has = |f: &str| features.iter().any(|x| x == f);
    let container = id.to_owned();
    if has(LISTENERS_FEATURE) {
        let Ok(Answer::Listeners(Listeners { open, loopback })) =
            agent.call(Op::Listeners { container })
        else {
            return None;
        };
        return Some(Heard {
            open,
            loopback: Some(loopback),
        });
    }
    if has(LISTENING_FEATURE) {
        let Ok(Answer::Listening(open)) = agent.call(Op::Listening { container }) else {
            return None;
        };
        return Some(Heard::open(open));
    }
    None
}

/// The least time between two looks at one container riding on `stats`.
pub(crate) const LOOK_EVERY: Duration = Duration::from_secs(10);

/// The looks after a start beyond the first sample's: a server that takes a while to bind (a JVM, a dev server
/// compiling first) is seen without a meter open.
const LATER: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(15)];

impl<F: Fs> Engine<F> {
    /// Asks the agent which ports each of `ids` listens on (each not looked at within [`LOOK_EVERY`], or every one
    /// when `now`), keeps the answers, and tells everyone listening of a container whose list changed. Nothing is
    /// asked of an agent without the feature, or of a container that has no runtime here. A port newly found is
    /// listened for at the container's name too ([`Engine::listen_learned`]) before anyone is told.
    pub(crate) fn look_listening(
        self: &Arc<Self>,
        agent: &dyn crate::agent::Agent,
        ids: &[String],
        now: bool,
    ) {
        let features = agent.capabilities().features;
        if !features
            .iter()
            .any(|f| f == LISTENING_FEATURE || f == LISTENERS_FEATURE)
        {
            return;
        }
        let due: Vec<(String, u64)> = {
            let inner = self.lock();
            ids.iter()
                .filter_map(|id| {
                    let runtime = inner.runtime.get(id)?;
                    let old = |(_, at): &(Heard, Instant)| at.elapsed() >= LOOK_EVERY;
                    let due = now || runtime.listening.as_ref().is_none_or(old);
                    due.then(|| (id.clone(), runtime.generation))
                })
                .collect()
        };
        for (id, generation) in due {
            if let Some(heard) = ask(agent, &id) {
                self.hear(&id, generation, heard);
            }
        }
    }

    /// The agent said what run `generation` of `id` listens on. An answer about a run that is over since it was asked
    /// is dropped: the next run's program has not listened because the last one's did. So is one about a run that is being
    /// put to sleep: a server told to end closes its ports first, and the list from before is what its wake waits for.
    pub(crate) fn hear(self: &Arc<Self>, id: &str, generation: u64, heard: Heard) {
        let mut inner = self.lock();
        let going = inner.store.containers.get(id).is_some_and(|c| c.asleep);
        let runtime = inner.runtime.get_mut(id);
        let Some(runtime) = runtime.filter(|r| r.generation == generation && !going) else {
            return;
        };
        let changed = runtime.listening.as_ref().is_none_or(|(h, _)| *h != heard);
        let open = heard.open.clone();
        let ready = runtime.ready.heard(&heard);
        runtime.alone.heard(&heard);
        runtime.listening = Some((heard, Instant::now()));
        drop(inner);
        if changed {
            self.listen_learned(id, &open);
            self.publish_in_kernel();
        }
        // What it publishes listens: that is what most containers are ready by, and it is told as such.
        if ready {
            self.ready_settled(id);
        } else if changed {
            let mut inner = self.lock();
            self.emit(
                &mut inner,
                crate::state::What::Container { id: id.to_owned() },
                None,
            );
        }
    }

    /// The looks after a start beyond the first ([`LATER`]): each only while that run goes on and the VM is up.
    pub(crate) fn later_looks(self: &Arc<Self>, id: &str, generation: u64) {
        for after in LATER {
            let (engine, id) = (Arc::clone(self), id.to_owned());
            self.timers.after(after, move || {
                let agent = {
                    let inner = engine.lock();
                    let same = inner
                        .runtime
                        .get(&id)
                        .is_some_and(|r| r.generation == generation && r.ticket.is_some());
                    inner.agent.clone().filter(|_| same)
                };
                if let Some(agent) = agent {
                    engine.look_listening(&*agent, &[id], true);
                }
            });
        }
    }
}
