//! The Doze Containers engine. See `ARCHITECTURE.md` in this crate for the design as it is.
// WHY: `serde_json::json!` expands one level per key, and Docker's `info` has more keys than the default allows.
#![recursion_limit = "256"]

// The engine runs on macOS (a VM) and Linux (the host): everything that touches a socket, a process or a file's
// Unix metadata is Unix-only. On Windows the plan is the Linux engine inside WSL (docs/port/containers/
// INTEGRATION-MAP.md); there the crate builds its platform-neutral parts only, so the workspace checks pass.
#[cfg(unix)]
pub mod agent;
pub(crate) mod asker;
pub mod assets;
#[cfg(unix)]
pub mod build;
pub(crate) mod cancel;
pub mod config;
#[cfg(unix)]
pub mod control;
pub mod daemonlog;
pub mod dataformat;
#[cfg(unix)]
pub mod disksize;
#[cfg(unix)]
pub mod docker;
#[cfg(unix)]
pub mod engine;
#[cfg(unix)]
pub mod framed;
#[cfg(unix)]
pub mod handover;
#[cfg(unix)]
pub mod host;
#[cfg(unix)]
pub mod hostagent;
pub mod launchd;
pub mod logs;
pub mod proxy;
#[cfg(unix)]
pub mod readable;
pub mod remote;
#[cfg(unix)]
pub mod serve;
#[cfg(unix)]
pub mod settings;
pub mod state;
#[cfg(unix)]
pub mod streams;
pub mod transport;
pub mod util;
#[cfg(unix)]
pub mod vmm;
pub mod vmsize;

#[cfg(all(test, unix))]
mod testkit;
#[cfg(all(test, unix))]
mod tests;
