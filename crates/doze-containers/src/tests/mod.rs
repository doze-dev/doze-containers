//! The crate's tests: no VM, no network, no real disk. What needs the real VM is in
//! `spikes/e0-containers/engine/test-vm.sh`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod archiveput;
mod binds;
mod browse;
mod build_login;
mod builder_idle;
mod builder_registry;
mod collected;
mod counts;
mod cpufit;
mod damaged;
mod disk;
mod doze;
mod dozing;
mod dying;
mod ending;
mod enginesock;
mod execstart;
mod fields;
mod filters;
mod folder_volumes;
mod framed;
mod held;
mod holds;
mod hostoptions;
mod http;
mod idle;
mod images;
mod judged;
mod late;
mod lateend;
mod life;
mod listening;
mod login;
mod logs;
mod memory;
mod mirrors;
#[cfg(target_os = "macos")]
mod names;
mod needs;
mod net;
mod oom;
mod orderings;
mod overtaken;
mod owned_volumes;
mod peers;
mod ports;
mod prune;
mod pulls;
mod pushes;
mod ready;
mod removals;
mod replaced;
mod rm_volumes;
#[cfg(feature = "tls")]
mod routes;
mod secrets;
mod settings;
mod settingup;
mod sleeptimer;
mod stacked;
mod state;
mod stock;
mod stream;
mod takenover;
mod there;
mod told;
mod told_wire;
mod unserved;
mod unused;
mod vm;
mod waking;
mod warm;
mod whole;
mod wire_memory;
mod zero;
