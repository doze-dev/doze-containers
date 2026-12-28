//! The "VM" on a Linux host, where there is none: the agent (`doze-guest --host`) runs on the host's kernel as a
//! root child of this daemon, in its own process group so that it outlives the daemon as the macOS helper does,
//! and the engine reaches it over the two Unix sockets it listens on. Everything above the [`Vmm`] trait is the
//! same as on macOS.
//!
//! How each part of the VM maps:
//!
//! | VM (macOS) | Linux host |
//! |---|---|
//! | the helper's `vmm.lock` | `RUN/agent/agent.lock`, held by the agent itself (`--lock`) |
//! | vsock control and stream ports behind the helper's sockets | `RUN/agent/control.sock`, `streams.sock` (`--listen`): plain Unix sockets, whose half-close Linux keeps, so no framed sessions and no dial port; a published port is carried by connecting to the container's address (`engine::ports`) |
//! | the data disk (ext4 image) | `DATA/host`: `containers/` and `volumes/` on the host's own file system (`--data`) |
//! | the layers share at `/layers` | the layers directory itself: the engine names host paths |
//! | `stop`: the agent shuts down, the VM powers off | `shutdown` on the control connection: every container killed, bridges and the firewall table removed, the agent exits |
//! | the warm window's deadline, kept by the helper | none: the agent of an idle engine is stopped when the daemon exits (a fresh one starts in milliseconds) |
//! | the footprint of the VM's process | the agent's resident memory and its containers' cgroup memory |
//! | balloon, bind devices, Rosetta | nothing: the host's memory, paths and binfmt are the containers' own |

use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use doze_containers_proto::{ErrorCode, Fault};

use crate::agent::{Agent, AgentEvent, AgentLink, Road};
use crate::config::Config;
use crate::vmm::{VmStatus, Vmm};

/// The cgroup under which every container of the engine lives on a Linux host.
pub const CGROUP: &str = "/sys/fs/cgroup/doze-containers";

/// Another program's forward drop (Docker's, ufw's) is let through for the engine's bridges (`host::foreign`).
/// Rules matching `dz+` match nothing while no bridge of the engine's exists, so they are not taken out when the
/// agent stops; `uninstall.sh` takes them out.
#[allow(clippy::print_stderr)] // WHY: what the daemon changed in another program's firewall goes to its log
pub fn let_through() {
    if let Some(said) = crate::host::foreign::let_through() {
        eprintln!("doze-containerd: {said}");
    }
}

fn wake(what: impl std::fmt::Display) -> Fault {
    Fault::new(ErrorCode::WakeFailed, what.to_string())
}

/// The agent as a process of this host.
#[derive(Debug, Clone)]
pub struct HostAgent {
    config: Config,
    /// How this kernel mounts layer files (`file` or `loop`), as the daemon's probe found; passed to the agent.
    layer_mounts: Option<String>,
    /// [`CGROUP`]; a test has its own.
    cgroup: PathBuf,
}

/// The processes in the cgroup at `top` and in every one below it.
fn processes(top: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_to_string(top.join("cgroup.procs"))
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    for entry in std::fs::read_dir(top).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            found.extend(processes(&entry.path()));
        }
    }
    found
}

fn terminate(pids: &[String]) {
    if !pids.is_empty() {
        let _ = Command::new("kill").arg("-TERM").args(pids).status();
    }
}

impl HostAgent {
    /// The agent for this configuration.
    #[must_use]
    pub fn new(config: &Config, layer_mounts: Option<&str>) -> Self {
        Self {
            config: config.clone(),
            layer_mounts: layer_mounts.map(str::to_owned),
            cgroup: PathBuf::from(CGROUP),
        }
    }

    fn dir(&self) -> PathBuf {
        self.config.run.join("agent")
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir().join(name)
    }

    /// The agent's own data directory: where writable layers and volumes live.
    #[must_use]
    pub fn data(&self) -> PathBuf {
        self.config.data.join("host")
    }

    /// Whether an agent holds the lock: the lock dies with the process, whatever sockets a crash left behind.
    fn alive(&self) -> bool {
        match std::fs::File::options()
            .read(true)
            .write(true)
            .open(self.path("agent.lock"))
        {
            Ok(lock) => match lock.try_lock() {
                Ok(()) => {
                    let _ = lock.unlock();
                    false
                }
                Err(_) => true,
            },
            Err(_) => false,
        }
    }

    fn pid(&self) -> Option<u32> {
        std::fs::read_to_string(self.path("agent.lock"))
            .ok()?
            .trim()
            .parse()
            .ok()
    }

    fn spawn(&self) -> Result<(), Fault> {
        let dir = self.dir();
        std::fs::create_dir_all(&dir).map_err(wake)?;
        // The agent's sockets take root's requests: the directory is root's alone.
        let _ = std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700));
        for name in ["control.sock", "streams.sock"] {
            let _ = std::fs::remove_file(self.path(name));
        }
        std::fs::create_dir_all(self.data()).map_err(wake)?;
        let binary = self.config.assets.join("doze-guest");
        let log = std::fs::File::options()
            .create(true)
            .append(true)
            // The run directory is open to look into, for the socket in it.
            .mode(0o600)
            .open(self.config.run.join("agent.log"))
            .map_err(wake)?;
        let mut command = Command::new(&binary);
        command
            .arg("--listen")
            .arg(&dir)
            .arg("--host")
            .arg("--lock")
            .arg(self.path("agent.lock"))
            .arg("--state")
            .arg(self.path("state"))
            .arg("--cgroup")
            .arg(&self.cgroup)
            .arg("--data")
            .arg(self.data())
            .arg("--exe")
            .arg(&binary);
        if let Some(method) = &self.layer_mounts {
            command.arg("--layer-mounts").arg(method);
        }
        // Its own process group: a Ctrl-C at the daemon's terminal, or the daemon's exit, is not the agent's.
        command
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log);
        let mut child = command
            .spawn()
            .map_err(|e| wake(format!("cannot start the agent {}: {e}", binary.display())))?;
        // Ready when its control socket takes a connection (it listens after taking its lock); an agent that
        // exits first says why in its log.
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            if UnixStream::connect(self.path("control.sock")).is_ok() {
                break;
            }
            if let Ok(Some(status)) = child.try_wait() {
                let why =
                    std::fs::read_to_string(self.config.run.join("agent.log")).unwrap_or_default();
                return Err(wake(format!(
                    "the agent exited ({status}): {}",
                    why.trim().lines().last().unwrap_or("no reason given")
                )));
            }
            if Instant::now() > until {
                return Err(wake("the agent did not listen within 10 s"));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        // Reaped when it ends, whenever that is; if this daemon exits first, the agent is the system's child.
        let _ = std::thread::Builder::new()
            .name("agent-wait".into())
            .stack_size(64 * 1024)
            .spawn(move || child.wait());
        Ok(())
    }

    /// Asks the agent to shut down on a control connection of its own: hello, `ready`, then `shutdown`.
    fn ask_shutdown(&self) -> io::Result<()> {
        let mut stream = UnixStream::connect(self.path("control.sock"))?;
        stream.set_read_timeout(Some(Duration::from_secs(
            u64::from(doze_containers_proto::guest::SHUTDOWN_SECS) + 5,
        )))?;
        let hello = doze_containers_proto::Hello {
            proto: doze_containers_proto::GUEST_PROTO,
            peer: "engine".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            stream: None,
        };
        stream
            .write_all(&doze_containers_proto::wire::encode(&hello).map_err(io::Error::other)?)?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut line = String::new();
        reader.read_line(&mut line)?; // its hello
        line.clear();
        reader.read_line(&mut line)?; // ready
        let request = doze_containers_proto::guest::Request {
            id: 1,
            op: doze_containers_proto::guest::Op::Shutdown,
        };
        stream
            .write_all(&doze_containers_proto::wire::encode(&request).map_err(io::Error::other)?)?;
        line.clear();
        reader.read_line(&mut line)?;
        Ok(())
    }

    /// The agent's resident memory, and that of everything in the containers' cgroup.
    fn footprint(&self, pid: u32) -> u64 {
        let resident = std::fs::read_to_string(format!("/proc/{pid}/status"))
            .ok()
            .and_then(|s| {
                s.lines()
                    .find_map(|l| l.strip_prefix("VmRSS:"))
                    .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
            })
            .unwrap_or(0)
            * 1024;
        let containers = std::fs::read_to_string(self.cgroup.join("memory.current"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        resident + containers
    }
}

impl Vmm for HostAgent {
    fn ensure(&self) -> Result<bool, Fault> {
        std::fs::create_dir_all(&self.config.run).map_err(wake)?;
        std::fs::create_dir_all(self.config.layers()).map_err(wake)?;
        let existed = self.alive();
        if !existed {
            self.spawn()?;
        }
        let_through();
        Ok(existed)
    }

    fn running(&self) -> bool {
        self.alive()
    }

    fn connect(&self, events: Sender<AgentEvent>) -> Result<Arc<dyn Agent>, Fault> {
        let link = AgentLink::connect(
            Road::Unix {
                control: &self.path("control.sock"),
                streams: &self.path("streams.sock"),
            },
            Duration::from_secs(20),
            events,
        )?;
        Ok(link)
    }

    fn status(&self) -> Option<VmStatus> {
        if !self.alive() {
            return None;
        }
        let pid = self.pid()?;
        let started_ms = std::fs::metadata(self.path("agent.lock"))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0));
        Some(VmStatus {
            pid,
            footprint_bytes: self.footprint(pid),
            started_ms,
            ..VmStatus::default()
        })
    }

    fn stop(&self, grace: Duration) -> Result<(), Fault> {
        if !self.alive() {
            return Ok(());
        }
        let asked = self.ask_shutdown();
        if let Err(why) = &asked {
            // It was not asked, and containers may be running: they are asked themselves, before the kill.
            eprintln!(
                "the agent could not be asked to stop ({why}): sending its containers a SIGTERM"
            );
            terminate(&processes(&self.cgroup));
        }
        let until = Instant::now() + grace + Duration::from_secs(5);
        while self.alive() {
            let nobody = asked.is_err() && processes(&self.cgroup).is_empty();
            if Instant::now() > until || nobody {
                // It does not answer or does not go: killed, and every container with it (its cgroup).
                if let Some(pid) = self.pid() {
                    let _ = Command::new("kill")
                        .arg("-KILL")
                        .arg(pid.to_string())
                        .status();
                }
                let _ = std::fs::write(self.cgroup.join("cgroup.kill"), "1");
                std::thread::sleep(Duration::from_millis(200));
                if self.alive() {
                    return Err(Fault::new(
                        ErrorCode::Host,
                        "the agent could not be stopped",
                    ));
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }

    /// No helper keeps a deadline on a host: an agent with nothing running is stopped now, as the daemon leaves
    /// (it is the only process of the engine left, and a new one starts in milliseconds); one that holds
    /// containers is never given one (the engine calls this only with nothing held).
    fn set_deadline(&self, at_ms: Option<u64>) {
        if at_ms.is_some() {
            let _ = self.stop(Duration::from_secs(3));
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// An agent that could not be asked to stop was killed at once, and its containers with it. They are asked first:
    /// every process of the engine's cgroup, however deep.
    #[test]
    fn containers_of_an_agent_that_does_not_answer_get_a_sigterm() {
        let top = std::env::temp_dir().join(format!("doze-cgroup-{}", std::process::id()));
        let deep = top.join("c1").join("child");
        std::fs::create_dir_all(&deep).unwrap();
        let mut child = Command::new("/bin/sh")
            .args([
                "-c",
                "trap 'exit 0' TERM; echo up; while :; do sleep 0.02; done",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut said)
            .unwrap();
        std::fs::write(top.join("cgroup.procs"), "").unwrap();
        std::fs::write(deep.join("cgroup.procs"), format!("{}\n", child.id())).unwrap();
        let found = processes(&top);
        assert_eq!(found, [child.id().to_string()]);
        terminate(&found);
        assert!(child.wait().unwrap().success());
        std::fs::remove_dir_all(&top).unwrap();
    }

    /// The same with the whole of `stop`: the agent goes once its containers have ended, and not before.
    #[test]
    fn an_agent_that_does_not_answer_is_killed_after_its_containers_have_ended() {
        let top = std::env::temp_dir().join(format!("doze-deaf-agent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let mut host = HostAgent::new(
            &Config::new(&top.join("data"), &top.join("run"), &top),
            None,
        );
        host.cgroup = top.join("cgroup");
        for dir in [&host.cgroup, &host.dir()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let up = |script: &str| {
            let mut child = Command::new("/bin/sh")
                .args(["-c", script])
                .current_dir(&top)
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            BufReader::new(child.stdout.take().unwrap())
                .read_line(&mut String::new())
                .unwrap();
            child
        };
        let mut database = up(
            "trap 'sleep 0.4; echo done > saved; exit 0' TERM; echo up; for i in $(seq 500); do sleep 0.02; done",
        );
        let procs = host.cgroup.join("cgroup.procs");
        std::fs::write(&procs, format!("{}\n", database.id())).unwrap();
        let mut agent = up("echo up; exec sleep 60");
        let mut lock = std::fs::File::create(host.path("agent.lock")).unwrap();
        lock.lock().unwrap();
        std::io::Write::write_all(&mut lock, agent.id().to_string().as_bytes()).unwrap();
        let ended = std::thread::spawn(move || {
            let _ = database.wait();
            let _ = std::fs::write(&procs, "");
        });
        let saved = top.join("saved");
        let agents = std::thread::spawn(move || {
            agent.wait().unwrap();
            let whole = std::fs::read_to_string(saved).is_ok_and(|s| s == "done\n");
            drop(lock);
            whole
        });
        let from = Instant::now();
        host.stop(Duration::from_secs(2)).unwrap();
        assert!(agents.join().unwrap(), "the database had saved");
        assert!(
            from.elapsed() < Duration::from_secs(5),
            "not waited for longer"
        );
        ended.join().unwrap();
        std::fs::remove_dir_all(&top).unwrap();
    }
}
