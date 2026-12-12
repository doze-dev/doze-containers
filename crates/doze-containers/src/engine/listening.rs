//! The TCP ports each running container listens on, as the agent says them (`listening`), kept for the views
//! (`ContainerView::listening`): the page says each, ports never exposed or published included, and how it is reached.
//!
//! Nothing is woken to learn them and nothing polls on its own: a look rides on what already asks the agent. One a
//! second after a start (with the first memory sample), two more while a slow server is still coming up
//! ([`LATER`]), and then with each `stats` the engine asks anyway (the load check every 30 s while containers run,
//! a meter while a window shows them), at most once each [`LOOK_EVERY`]. A sleeping container keeps the list from
//! before it slept. An agent without the `listening` feature is not asked, and the views then say nothing.

use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, LISTENING_FEATURE, Op};
use doze_fs::fs::Fs;

use super::Engine;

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
        if !agent
            .capabilities()
            .features
            .iter()
            .any(|f| f == LISTENING_FEATURE)
        {
            return;
        }
        let due: Vec<String> = {
            let inner = self.lock();
            ids.iter()
                .filter(|id| {
                    inner.runtime.get(*id).is_some_and(|r| {
                        now || r
                            .listening
                            .as_ref()
                            .is_none_or(|(_, at)| at.elapsed() >= LOOK_EVERY)
                    })
                })
                .cloned()
                .collect()
        };
        for id in due {
            let Ok(Answer::Listening(ports)) = agent.call(Op::Listening {
                container: id.clone(),
            }) else {
                continue;
            };
            let mut inner = self.lock();
            let Some(runtime) = inner.runtime.get_mut(&id) else {
                continue;
            };
            let changed = runtime.listening.as_ref().is_none_or(|(p, _)| *p != ports);
            runtime.listening = Some((ports.clone(), Instant::now()));
            if changed {
                drop(inner);
                self.listen_learned(&id, &ports);
                let mut inner = self.lock();
                self.emit(&mut inner, crate::state::What::Container { id }, None);
            }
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
