//! A doze stack's container is its stack's to stop, sleep and restart. Its run state has one owner, the engine's
//! phase, and the stack's daemon follows it through events; a stop the daemon did not ask for reads to it as a stop
//! by someone at best, and as a crash from an engine or daemon before that. So the engine refuses, from anyone but a
//! stack's daemon, the verbs that would take a stack's container down behind its stack, and names the doze command
//! that does it the stack's way. doze's CLI and app already route these to the stack (doze-containers-cli's
//! `cmd/stacked.rs`, the hub's `stack_route`); this is the same rule for everyone else: the Docker API and any
//! other control client.
//!
//! | Asked                         | Of a stack's container, by anyone but its daemon                          |
//! |-------------------------------|---------------------------------------------------------------------------|
//! | stop, a kill that stops it    | refused: `doze off <block>` (or `doze sleep <block>`)                     |
//! | restart                       | refused: `doze restart <block>`                                           |
//! | pause                         | refused: no stack meaning; `doze sleep <block>` frees what it holds       |
//! | sleep (`container.sleep`)     | refused: `doze sleep <block>`                                             |
//! | a kill that does not stop it  | allowed (`docker kill -s HUP`: a reload, not a stop)                      |
//! | exec                          | allowed: one asleep wakes as on a connection, and its stack adopts it     |
//! | remove                        | allowed: removal by name is the person's, as for its volumes              |
//!
//! Whoever is not a stack's daemon: every Docker API call, and every control client whose hello names another
//! client (`cli`, `app`, `dzc`, none). Each stack's daemon says [`STACK_CLIENT`]; one stack's daemon is not told
//! from another's (the hello says no stack).

use std::collections::BTreeMap;
use std::sync::Arc;

use doze_containers_proto::labels::{BLOCK, STACK};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;

use super::Engine;

/// The name doze's stack daemon gives itself in its hello (doze's `doze-daemon` `container::engine::CLIENT`).
pub(crate) const STACK_CLIENT: &str = "doze stack";

/// A verb that would take a container down, as the guard is asked about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Down {
    /// `docker stop`, `container.stop`.
    Stop,
    /// `docker kill`, `container.signal`, with a signal that stops the container.
    Kill,
    /// `docker restart`.
    Restart,
    /// `docker pause`.
    Pause,
    /// `container.sleep`.
    Sleep,
}

impl Down {
    /// The words for it in a refusal: `stopping it`.
    const fn doing(self) -> &'static str {
        match self {
            Down::Stop => "stopping it",
            Down::Kill => "killing it",
            Down::Restart => "restarting it",
            Down::Pause => "pausing it",
            Down::Sleep => "putting it to sleep",
        }
    }

    /// What to type instead, in the stack's folder.
    fn instead(self, block: &str) -> String {
        match self {
            Down::Stop | Down::Kill => format!(
                "turn it off with doze off {block} in the stack's folder (doze sleep {block} lets the next connection wake it)"
            ),
            Down::Restart => format!("restart it with doze restart {block} in the stack's folder"),
            Down::Pause => format!(
                "a stack has no pause: doze sleep {block} in the stack's folder frees what it holds and keeps its address"
            ),
            Down::Sleep => format!("put it to sleep with doze sleep {block} in the stack's folder"),
        }
    }
}

/// The refusal of `down` on the container `name` with `labels`, asked by `caller` (the control client's name;
/// `None` for the Docker API). `None`: no stack owns it, or its stack's daemon asks.
pub(crate) fn refusal(
    name: &str,
    labels: &BTreeMap<String, String>,
    caller: Option<&str>,
    down: Down,
) -> Option<Fault> {
    let stack = labels.get(STACK)?;
    if caller == Some(STACK_CLIENT) {
        return None;
    }
    let block = labels.get(BLOCK).map_or(name, String::as_str);
    let mut fault = Fault::new(
        ErrorCode::Conflict,
        format!(
            "{name} is the doze stack {stack}'s container: {} here, behind its stack, would leave the stack wrong about it",
            down.doing()
        ),
    );
    fault.hint = Some(down.instead(block));
    Some(fault)
}

impl<F: Fs> Engine<F> {
    /// Refuses `down` on `container` when a doze stack owns it and the caller is not a stack's daemon
    /// ([`refusal`]). The caller is this thread's control client (`crate::asker`); a Docker call has none.
    ///
    /// # Errors
    /// `conflict`, naming the doze command; `not-found` for no such container.
    pub(crate) fn stack_guard(self: &Arc<Self>, container: &str, down: Down) -> Result<(), Fault> {
        let record = self.inspect(container)?;
        let caller = crate::asker::client();
        match refusal(
            &record.name,
            &record.request.labels,
            caller.as_deref(),
            down,
        ) {
            Some(fault) => Err(fault),
            None => Ok(()),
        }
    }

    /// [`Engine::stack_guard`] for a signal: only one that stops the container is a [`Down::Kill`].
    ///
    /// # Errors
    /// As [`Engine::stack_guard`]; `invalid` for a signal that is not one.
    pub(crate) fn stack_guard_signal(
        self: &Arc<Self>,
        container: &str,
        signal: &str,
    ) -> Result<(), Fault> {
        let record = self.inspect(container)?;
        if self.signal_stops(&record, signal)? {
            self.stack_guard(&record.id, Down::Kill)
        } else {
            Ok(())
        }
    }
}

/// Who stopped a container, for its record (`stopped_by`): the one named, else this thread's control client, else
/// the engine itself (`the engine`, as `asked by the engine` for the VM). Never none: a stop with no name reads to a
/// stack's daemon as a crash.
pub(crate) fn who(by: Option<String>) -> String {
    by.or_else(crate::asker::client)
        .unwrap_or_else(|| "the engine".to_owned())
}
