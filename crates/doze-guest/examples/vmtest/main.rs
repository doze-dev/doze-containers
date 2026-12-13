//! Ring (c): the agent as process 1 of a real VM, on our kernel, driven through the guest protocol.
//!
//! ```text
//! spikes/e0-containers/guest-boot/build.sh
//! cargo run -p doze-guest --example vmtest -- all      # every scenario
//! cargo run -p doze-guest --example vmtest -- bench    # the timings, 10 runs each
//! DOZE_SH='id; mount' cargo run -p doze-guest --example vmtest -- sh   # a script in an alpine container
//! ```
//!
//! It starts `guest-boot/out/boot` (Virtualization.framework), whose standard input and output are the guest's
//! control console, and speaks to the agent with [`doze_guest::client::Client`]. The layer images are the EROFS
//! files `doze-oci` made (`DOZE_LAYERS`, one directory per image); the specs come from each image's real config
//! through `doze_runspec::resolve`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    missing_docs
)]
// WHY: each scenario is one scripted session with a VM, read top to bottom.
#![allow(clippy::too_many_lines, clippy::cognitive_complexity)]

#[cfg(unix)]
mod agentasks;
#[cfg(unix)]
mod bench;
#[cfg(unix)]
mod binds;
#[cfg(unix)]
mod boundary;
#[cfg(unix)]
mod cuts;
#[cfg(unix)]
mod dialport;
#[cfg(unix)]
mod dialsoak;
#[cfg(unix)]
mod diskfull;
#[cfg(unix)]
mod engineops;
#[cfg(unix)]
mod harness;
#[cfg(unix)]
mod lifecycle;
#[cfg(unix)]
mod net;
#[cfg(unix)]
mod netbench;
#[cfg(unix)]
mod netfirewall;
#[cfg(unix)]
mod netnames;
#[cfg(unix)]
mod netsec;
#[cfg(unix)]
mod netudp;
#[cfg(unix)]
mod pgvolume;
#[cfg(unix)]
mod rosetta;
#[cfg(unix)]
mod rosettabench;
#[cfg(unix)]
mod scenarios;
#[cfg(unix)]
mod servers;
#[cfg(unix)]
mod streamsession;
#[cfg(unix)]
mod transport;
#[cfg(unix)]
mod ttyexec;
#[cfg(unix)]
mod volumes;

#[cfg(unix)]
pub use harness::*;

#[cfg(unix)]
fn main() {
    harness::main();
}

/// The harness drives a VM on the Mac; it does not build anywhere else.
#[cfg(not(unix))]
fn main() {
    eprintln!("vmtest runs on macOS only: it drives the agent in a Virtualization.framework VM");
}
