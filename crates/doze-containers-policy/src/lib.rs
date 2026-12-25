//! When Doze Containers sleeps and when it wakes (`docs/port/containers/PLAN.md`, section 4.2).
//!
//! Nothing here starts a VM, freezes a cgroup or reads a clock. Each machine is fed what happened and the time it
//! happened at, and answers with what to do and when it next wants to be asked. The engine does what it is told;
//! the tests drive years of use in milliseconds.
//!
//! - [`Vm`]: one VM for all containers. It is up while anything needs it and for a warm window after, shorter under
//!   memory pressure, and it never retries a failed start on its own.
//! - [`Service`]: one sleepable container. Awake while it has connections, frozen for a short hot window once idle
//!   (so a quick return costs milliseconds), then stopped; a connection wakes it.
//! - [`Gaps`]: the gaps between a person's uses, and the warm window that would have kept most returns warm.
//! - [`Readiness`]: one run on its way to ready: when its probe is due, and when its bound is over.
//!   One that is late is left alone while it may be setting itself up ([`Going`]), which its [`Work`] says.
//! - [`Exits`]: when a container "keeps exiting": three failed exits within a minute, until it stops failing.
//! - [`budget`]: what counts as instant, noticeable or needing feedback, and the gates a build must pass.
//!
//! Times are milliseconds on any clock that does not go backwards.

pub mod budget;
mod exits;
mod learn;
mod ready;
mod service;
mod vm;
mod work;

pub use exits::{Exits, ExitsVerdict, KEEPS_EXITING_AFTER, KEEPS_EXITING_WITHIN};
pub use learn::Gaps;
pub use ready::{Going, Pace, READY_WITHIN, Readiness, ReadyAction, ReadyPhase, SETTING_UP};
pub use service::{Service, ServiceAction, ServiceConfig, ServiceState, SleepRule};
pub use vm::{Pressure, Vm, VmAction, VmState, WarmWindow};
pub use work::{Used, Work};

/// Milliseconds on a clock that does not go backwards.
pub type Millis = u64;

/// One second.
pub const SECOND: Millis = 1000;
/// One minute.
pub const MINUTE: Millis = 60 * SECOND;
