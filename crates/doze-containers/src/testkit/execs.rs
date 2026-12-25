//! Execs the test ends itself (`State::exec_ends` empty: each runs until then).

use doze_containers_proto::StreamTicket;
use doze_containers_proto::guest::Event;

use super::{State, World};
use crate::agent::AgentEvent;

impl World {
    /// How many execs run now.
    pub fn execs_running(&self) -> usize {
        self.state.lock().unwrap().execs.len()
    }

    /// Every exec that runs ends with `code`.
    pub fn end_execs(&self, code: i32) {
        let mut state = self.state.lock().unwrap();
        let all: Vec<String> = state.execs.keys().cloned().collect();
        for ticket in all {
            Self::end_one(&mut state, &ticket, code);
        }
    }

    /// The exec under `ticket` ends: its stream closes and the agent reports it.
    pub(super) fn end_one(state: &mut State, ticket: &str, code: i32) {
        let Some(container) = state.execs.remove(ticket) else {
            return;
        };
        state.streams.remove(ticket);
        state.ended.insert(ticket.to_owned());
        if let Some(events) = &state.events {
            let _ = events.send(AgentEvent::Guest(Event::Exited {
                container,
                stdio: StreamTicket(ticket.to_owned()),
                exit_code: code,
                oom: false,
                dropped_bytes: 0,
            }));
        }
    }
}
