//! `doze-containerd`: the Doze Containers engine daemon.
//!
//! ```text
//! doze-containerd [--home DIR] [--data DIR] [--run DIR] [--assets DIR] [--log FILE|-] [--log-bytes N]
//!                  [--memory MB] [--boot-memory MB] [--cpus N] [--boot-cpus N] [--disk-max-gib N] [--warm-secs N] [--pull-workers N]
//!                  [--stream-min-mb N] [--push-chunk-mb N]
//!                  [--heartbeat-ms N]
//!                  [--balloon-continuous] [--idle-exit-secs N|never] [--sleep-heavy-secs N|never] [--no-net]
//!                  [--reclaim-idle-secs N|never] [--waking-page-ms N]
//!                  [--builder-image REF] [--builder-idle-secs N] [--builder-cache-mb N]
//!                  [--share-root DIR]... [--names-home DIR | --no-names]
//!                  [--inherit | --launchd] [--socket-group NAME]
//! doze-containerd --doctor --json [the directory flags]
//! doze-containerd --print-launchd-job --home DIR [--label LABEL] [-- FLAGS]
//! doze-containerd --version
//! doze-containerd --print-trust-roots
//! ```
//!
//! On macOS the directories come from Doze's home (`--home DIR`, else `$DOZE_HOME`; `doze_containers_client::dirs`):
//! DATA `<home>/containers/data` (which must be on APFS: the VM's data disk is a sparse file), RUN
//! `<home>/containers/run`, or a directory under `$TMPDIR` named by the home's hash when that would make a socket
//! path longer than 103 bytes, the assets beside the daemon, and the log `<home>/containers/logs/engine.log`. Each
//! flag (or `DOZE_CONTAINERS_DATA`, `_RUN`, `_ASSETS`) overrides its default. `--log FILE` keeps the daemon's own
//! standard error in FILE and FILE.1, at most `--log-bytes` (8 MiB) together; `--log -` leaves it on standard
//! error. The engine's own registry is reached only by its builder, inside the VM: nothing of it listens on the
//! host.
//!
//! `--memory`, `--cpus` and `--warm-secs` are the defaults until a person keeps a setting (`engine.configure`,
//! `engine.warm`; `DATA/state/settings.json`), which then wins: a daemon started with `--memory 4096` on an engine
//! whose kept memory is 8192 starts its VM with 8192. Without `--memory` and `--cpus` the VM is sized from the Mac.
//! The proxy, the mirrors of Docker Hub, the insecure registries and the range networks take their
//! addresses from have no flags: they are settings only.
//!
//! A container with published ports gets a `.doze` name (`web.containers.doze`) in the registry of Doze's home, or
//! of `--names-home DIR`; `--no-names` (or `DOZE_ZONE=off`) gives none. Not on Linux.
//!
//! `--doctor --json` prints the host's checks as one JSON document and exits 0 when every required one passes.
//! `--version` prints `doze-containerd X.Y.Z`, then `control protocol N, guest protocol M`, and starts nothing.
//! `--print-trust-roots` writes this machine's trust roots to standard output for the daemon that ran it (macOS:
//! `doze_containers::transport::roots`) and starts nothing.
//!
//! On Linux there is no VM: the agent runs on the host's kernel (`hostagent`), the daemon must be root, and it
//! refuses to start on a host that lacks a kernel feature it needs, naming each (`host::checks`). The directories
//! default to `/var/lib/doze-containers`, `/run/doze-containers` and the daemon's own directory (where
//! `doze-guest` is). `--socket-group` gives that group the sockets (mode 660), as Docker's `docker` group.
//!
//! It listens on `RUN/engine.sock` (the control protocol) and `RUN/docker.sock` (the Docker Engine API); each
//! speaks both. With `--inherit` its standard input is a listening socket some supervisor held for it (launchd's
//! or systemd's inetd-style activation) and it binds nothing. With `--launchd` (macOS) the socket is the one launchd
//! holds for the job's `Sockets` entry `Listener` (`launch_activate_socket`): the daemon must have been started by
//! launchd as that job, and binds nothing. `--print-launchd-job` prints that job's plist and does nothing else
//! (`doze_containers::launchd`). It exits by itself when nobody is connected,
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
    eprintln!("doze-containerd: runs on macOS and Linux only (on Windows, inside WSL)");
    std::process::ExitCode::from(2)
}
