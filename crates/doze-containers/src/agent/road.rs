//! Where the agent is reached: through the VMM helper's handed-over vsock connections (the VM), or over its own
//! Unix sockets (a Linux host).

use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use doze_containers_proto::{ErrorCode, Fault};

/// The agent's control port (vsock).
const CONTROL_PORT: u32 = 10_240;

/// Where the agent is reached.
#[derive(Debug, Clone, Copy)]
pub enum Road<'a> {
    /// In the VM: connections to the guest's vsock ports, made by the VMM helper and handed over whole (its
    /// `vsock.sock`, at this path). The control connection is one of them; every process's stream and every
    /// published port's connection is a session on the agent's dial port.
    Vsock(&'a Path),
    /// On a Linux host: the agent's own Unix sockets, whose half-close Linux keeps.
    Unix {
        /// The control socket.
        control: &'a Path,
        /// The stream socket: one connection per process's streams.
        streams: &'a Path,
    },
}

/// How a process's stream reaches the agent.
pub(super) enum Streams {
    /// Sessions on the agent's dial port, on connections the helper made ahead of need.
    Sessions(crate::handover::Handover),
    /// A connection to the agent's stream socket.
    Unix(PathBuf),
}

/// How long opening a stream may wait for a connection to the dial port. The helper makes thousands a second
/// (`handover`), so this is reached only by a VM that does not answer.
pub(super) const SESSION_PATIENCE: Duration = Duration::from_secs(10);

/// The control connection. In the VM it is handed over by the helper, so that no copy of the helper's is on it.
/// Its messages are lines and it never half-closes, so the framework's lost half-close does not touch it; the
/// helper keeps its own descriptor of it for as long as the [`Kept`](crate::handover::Kept) lives.
pub(super) fn control(
    road: Road<'_>,
    patience: Duration,
) -> Result<(UnixStream, Option<crate::handover::Kept>), Fault> {
    match road {
        Road::Vsock(helper) => {
            let (stream, kept) = crate::handover::Kept::connect(helper, CONTROL_PORT, patience)
                .ok_or_else(|| {
                    Fault::new(
                        ErrorCode::WakeFailed,
                        format!(
                            "cannot reach the agent: the VM helper made no connection to its control port \
                             within {patience:?}"
                        ),
                    )
                })?;
            Ok((stream, Some(kept)))
        }
        Road::Unix { control, .. } => UnixStream::connect(control)
            .map(|stream| (stream, None))
            .map_err(|e| {
                Fault::new(
                    ErrorCode::WakeFailed,
                    format!("cannot reach the agent: {e}"),
                )
            }),
    }
}
