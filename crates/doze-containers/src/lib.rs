//! The Doze Containers engine. See `NOTES.md` in this crate for the architecture as built.
// WHY: `serde_json::json!` expands one level per key, and Docker's `info` has more keys than the default allows.
#![recursion_limit = "256"]

pub mod agent;
pub mod build;
pub mod client;
pub mod config;
pub mod control;
pub mod docker;
pub mod engine;
pub mod framed;
pub mod handover;
pub mod host;
pub mod hostagent;
pub mod logs;
pub mod registry;
pub mod serve;
pub mod state;
pub mod streams;
pub mod transport;
pub mod util;
pub mod vmm;

#[cfg(test)]
mod testkit;
#[cfg(test)]
mod tests;
