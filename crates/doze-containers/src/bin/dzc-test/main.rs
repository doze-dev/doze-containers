//! `dzc-test`: a test client for the Doze Containers engine. Not the `doze` CLI: it exists so that the engine can be
//! driven and measured on its own.
//!
//! ```text
//! dzc-test pull REF | images | rmi NAME
//! dzc-test run [-d] [-i] [-t] [--rm] [--name N] [-e K=V] [-v VOL:/PATH] [--sleep SECS] IMAGE [CMD...]
//! dzc-test create ... | start C | stop [-t SECS] C | kill [-s SIG] C | rm [-f] C
//! dzc-test ps [-a] | inspect C | logs [-f] [--tail N] C | exec [-i] [-t] C CMD...
//! dzc-test events [--since SEQ] | df | volume create NAME | volume ls | volume rm NAME
//! dzc-test engine status|wake|stop
//! dzc-test launch -- COMMAND...     runs COMMAND with DOCKER_HOST set to the engine's Docker socket
//! dzc-test launch --docker-socket   starts the engine if it is not running and prints its Docker socket as DOCKER_HOST takes it
//! dzc-test doctor [--json PATH|-]   (Linux) the host, its kernel, the engine and their last errors; needs no root
//! ```
//!
//! The directories come from `DOZE_CONTAINERS_DATA`, `DOZE_CONTAINERS_RUN` and `DOZE_CONTAINERS_ASSETS`. If no
//! daemon answers on the socket, `dzc-test` starts one (`doze-containersd`, beside this binary) and goes on.
#![allow(clippy::print_stdout, clippy::print_stderr)] // WHY: a command-line tool's output

#[cfg(unix)]
mod args;
#[cfg(unix)]
mod doctor;
#[cfg(unix)]
mod io;
#[cfg(unix)]
mod unix;

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    unix::main()
}

/// The engine runs on macOS and Linux; on Windows it is the Linux engine inside WSL.
#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    eprintln!("dzc-test: runs on macOS and Linux only (on Windows, inside WSL)");
    std::process::ExitCode::from(2)
}
