//! `doze-containersd`: the Doze Containers engine daemon.
//!
//! ```text
//! doze-containersd --data DIR --run DIR --assets DIR [--memory MB] [--cpus N] [--warm-secs N] [--pull-workers N] [--stream-min-mb N] [--heartbeat-ms N] [--balloon-continuous]
//!                  [--idle-exit-secs N|never] [--sleep-heavy-secs N|never] [--no-net] [--inherit] [--socket-group NAME]
//! ```
//!
//! On Linux there is no VM: the agent runs on the host's kernel (`hostagent`), the daemon must be root, and it
//! refuses to start on a host that lacks a kernel feature it needs, naming each (`host::checks`). The directories
//! default to `/var/lib/doze-containers`, `/run/doze-containers` and the daemon's own directory (where
//! `doze-guest` is). `--socket-group` gives that group the sockets (mode 660), as Docker's `docker` group.
//!
//! It listens on `RUN/engine.sock` (the control protocol) and `RUN/docker.sock` (the Docker Engine API); each
//! speaks both. With `--inherit` its standard input is a listening socket some supervisor held for it (launchd's
//! or systemd's inetd-style activation) and it binds nothing. It exits by itself when nobody is connected,
//! nothing runs and nothing is being pulled for `--idle-exit-secs` (30 by default), leaving a warm VM its
//! deadline; whatever connects next starts it again.
#![allow(clippy::print_stderr)] // WHY: a daemon's own failures go to its standard error, which its starter keeps

#[cfg(unix)]
mod unix;

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    unix::main()
}

/// The engine runs on macOS and Linux; on Windows it is the Linux engine inside WSL.
#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    eprintln!("doze-containersd: runs on macOS and Linux only (on Windows, inside WSL)");
    std::process::ExitCode::from(2)
}
