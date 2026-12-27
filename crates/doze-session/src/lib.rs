//! One byte stream between the engine and the guest agent, in frames on a connection both sides use again
//! afterwards: a process's standard streams, an archive, a container's connection to the engine's socket.
//!
//! The frames are the SDK's (`doze_containers_proto::frames`): a length and that many bytes, and an empty frame for
//! the end of a direction. This crate adds the **window**: neither side sends more than the other has said it has
//! room for. `NOTES.md` has the wire and the reason in full; in short, Virtualization.framework writes what the guest
//! sends into the host's socket (which holds 8 KiB) with a blocking call on the one queue of the VM's only vsock device, so
//! a host that stopped reading one stream stopped every connection of the VM, and soon its processors.

mod incoming;
mod session;
pub mod unix;
mod wire;

use serde::{Deserialize, Serialize};

pub use session::Framed;
pub use wire::{Wire, write_two_with};

/// The agent's feature (`Capabilities::features`) that says it understands [`Windowed`].
pub const FEATURE: &str = "session-window";

/// How many bytes each side may have on their way, frame headers counted. The engine holds what comes in memory, so this
/// is also the most a stream costs it. To the agent it must stay within the guest's vsock buffer (256 KiB of payload), so
/// that a write of what the window allows never waits for the agent to read.
pub const WINDOW: u32 = 256 * 1024;

/// What the agent may send before the engine's first word: it stays under the 8 KiB that the framework's socket holds
/// unread (measured on macOS 27.0), so a short stream (a health check, `docker exec db pg_isready`) costs the engine no thread
/// that reads ahead. A longer one gets the [`WINDOW`] and the thread ([`Framed::widen`], [`Framed::read_ahead`]).
pub const FIRST: u32 = 4 * 1024;

/// The windows of a session, as its opening line asks for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Windows {
    /// Bytes the engine may send before the agent says it took some.
    #[serde(rename = "window")]
    pub engine: u32,
    /// The same for the agent.
    #[serde(rename = "first")]
    pub agent: u32,
}

impl Windows {
    /// What the engine asks for.
    pub const ASKED: Self = Self {
        engine: WINDOW,
        agent: FIRST,
    };

    /// The agent's side of them.
    #[must_use]
    pub fn at_the_agent(self) -> Room {
        Room {
            send: self.agent,
            take: self.engine,
        }
    }

    /// The engine's side of them.
    #[must_use]
    pub fn at_the_engine(self) -> Room {
        Room {
            send: self.engine,
            take: self.agent,
        }
    }
}

/// One side's windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    /// Bytes this side may send before the other says it took some.
    pub send: u32,
    /// Bytes the other side may have on their way here.
    pub take: u32,
}

/// A session's opening line that asks for windows: the line's own fields and theirs.
#[derive(Debug, Serialize)]
pub struct Windowed<'a, T: Serialize> {
    /// The line without them (a stream's hello).
    #[serde(flatten)]
    pub line: &'a T,
    /// The windows.
    #[serde(flatten)]
    pub windows: Windows,
}

/// The windows an opening line asks for; `None` for a session without (an engine from before them).
#[must_use]
pub fn windows_of(line: &[u8]) -> Option<Windows> {
    doze_containers_proto::wire::decode(line).ok()
}
