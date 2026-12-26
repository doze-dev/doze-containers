//! Ring (b): the real agent on a real kernel, as root. Every test here is `#[ignore]`d, because it needs root, a
//! cgroup v2 tree it may write to, and a root file system to run; `spikes/e0-containers/guest-boot/test-linux.sh`
//! provides all three in a privileged container and runs them.
//!
//! Each test starts its own `doze-guest --stdio` (the agent as a child of the engine, as on a Linux host) with
//! its own state directory and cgroup, and drives it through the guest protocol. What a container is like is
//! checked FROM INSIDE: the test runs a shell in it and reads what the shell saw.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
// WHY: each test is one scripted session with a real kernel, read top to bottom.
#![allow(clippy::too_many_lines, clippy::cognitive_complexity)]

mod anonymous;
mod archive;
mod boundary;
mod browse;
mod copyup;
mod disk;
mod engineops;
mod firewall;
mod hostile;
mod inside;
mod leaks;
mod lifecycle;
mod many;
mod nested;
mod netmatrix;
mod onhost;
mod rootmark;
mod streams;
mod transport;
mod trust;
mod ttyexec;
mod volumes;
mod wrappers;

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

use doze_containers_proto::guest::{Answer, Capabilities, ContainerStats, LayerSource, Op};
use doze_containers_proto::{Fault, StreamTicket};
use doze_guest::client::{Client, Exit};
use doze_oci::ImageConfig;
use doze_runspec::{ContainerRequest, Facts, Host, RunPlan};

pub(crate) const AGENT: &str = env!("CARGO_BIN_EXE_doze-guest");

/// The unpacked root file system the test script made: one directory, used as the one layer.
pub(crate) fn rootfs() -> String {
    std::env::var("DOZE_GUEST_ROOTFS").expect("DOZE_GUEST_ROOTFS (run guest-boot/test-linux.sh)")
}

pub(crate) struct Agent {
    pub(crate) child: Child,
    pub(crate) client: Client,
    pub(crate) capabilities: Capabilities,
    pub(crate) state: PathBuf,
    pub(crate) cgroup: PathBuf,
    /// Where the agent's two sockets are.
    pub(crate) sockets: PathBuf,
    tickets: u32,
}

impl Agent {
    /// Starts an agent with a state directory, a cgroup and a socket directory named after the test, and
    /// connects to it.
    pub(crate) fn start(name: &str) -> Self {
        Self::start_on(name, &Self::data(name))
    }

    /// The same, with a directory of the caller's choosing standing for the data disk.
    pub(crate) fn start_on(name: &str, data: &Path) -> Self {
        Self::start_wrapped(name, data, &[], &[])
    }

    /// The same, started by `wrapper` (a command that runs the agent somewhere else, such as `nsenter` into
    /// another network namespace; empty for none) and with `more` arguments of the agent's own.
    pub(crate) fn start_wrapped(name: &str, data: &Path, wrapper: &[&str], more: &[&str]) -> Self {
        let state = PathBuf::from(format!("/run/doze-guest-test/{name}"));
        let cgroup = PathBuf::from(format!("/sys/fs/cgroup/doze-guest-test-{name}"));
        let sockets = PathBuf::from(format!("/run/doze-guest-test/sockets-{name}"));
        // Sockets of an agent that was here before (and was killed) are not this one's.
        let _ = std::fs::remove_dir_all(&sockets);
        std::fs::create_dir_all(&sockets).unwrap();
        let mut command = match wrapper.split_first() {
            Some((program, arguments)) => {
                let mut command = Command::new(program);
                command.args(arguments).arg(AGENT);
                command
            }
            None => Command::new(AGENT),
        };
        let child = command
            .arg("--listen")
            .arg(&sockets)
            .arg("--state")
            .arg(&state)
            .arg("--cgroup")
            .arg(&cgroup)
            .arg("--data")
            .arg(data)
            .args(more)
            .spawn()
            .unwrap();
        let (client, capabilities) = Self::connect(&sockets);
        Self {
            child,
            client,
            capabilities,
            state,
            cgroup,
            sockets,
            tickets: 0,
        }
    }

    /// The directory on the test's ext4 data disk that stands for this agent's data disk.
    pub(crate) fn data(name: &str) -> PathBuf {
        PathBuf::from(format!("/run/doze-guest-data/{name}"))
    }

    /// A new control connection to an agent's sockets, greeted: what an engine that comes back makes.
    pub(crate) fn connect(sockets: &Path) -> (Client, Capabilities) {
        let (control, streams) = (sockets.join("control.sock"), sockets.join("streams.sock"));
        // The agent binds its sockets a moment after it starts.
        let mut waited = 0;
        while !(control.exists() && streams.exists()) && waited < 5000 {
            std::thread::sleep(Duration::from_millis(2));
            waited += 2;
        }
        let mut client = Client::connect(&control, &streams).unwrap();
        client.patience = Duration::from_secs(30);
        let capabilities = client
            .handshake()
            .unwrap_or_else(|fault| panic!("no ready frame: {}", fault.message));
        (client, capabilities)
    }

    /// Drops the control connection and every stream connection, and makes a new control connection: the
    /// engine daemon exiting and coming back.
    pub(crate) fn reconnect(&mut self) {
        // One engine at a time: the agent greets the next control connection when the last has closed.
        self.client.close();
        let (client, capabilities) = Self::connect(&self.sockets);
        self.client = client;
        self.capabilities = capabilities;
    }

    pub(crate) fn pid(&self) -> u32 {
        self.child.id()
    }

    pub(crate) fn call(&mut self, op: Op) -> Result<Answer, Fault> {
        self.client.call(op)
    }

    pub(crate) fn ticket(&mut self) -> StreamTicket {
        self.tickets += 1;
        StreamTicket(format!("t{}", self.tickets))
    }

    pub(crate) fn prepare_layers(
        &mut self,
        container: &str,
        layers: &[String],
        read_only: bool,
    ) -> Result<Answer, Fault> {
        let layers = layers
            .iter()
            .map(|path| LayerSource::File { path: path.clone() })
            .collect();
        self.call(Op::Prepare {
            container: container.to_owned(),
            layers,
            read_only,
        })
    }

    pub(crate) fn prepare(&mut self, container: &str) {
        self.prepare_layers(container, &[rootfs()], false)
            .unwrap_or_else(|fault| panic!("prepare: {}", fault.message));
    }

    /// The plan `doze-runspec` makes for a request (there is no image: the request names the command).
    pub(crate) fn spec(&self, container: &str, request: &ContainerRequest) -> RunPlan {
        let host = Host {
            container_id: container.to_owned(),
            ..Host::default()
        };
        let facts = Facts {
            cpus: self.capabilities.cpus,
            ..Facts::default()
        };
        RunPlan::new(&ImageConfig::default(), request, &host, facts).unwrap()
    }

    pub(crate) fn begin(
        &mut self,
        container: &str,
        request: &ContainerRequest,
    ) -> Result<StreamTicket, Fault> {
        let plan = self.spec(container, request);
        let stdio = self.ticket();
        self.client.start(container, plan, &stdio)?;
        Ok(stdio)
    }

    pub(crate) fn exec(
        &mut self,
        container: &str,
        request: &ContainerRequest,
    ) -> Result<StreamTicket, Fault> {
        let plan = self.spec(container, request);
        let stdio = self.ticket();
        self.client.exec(container, plan, &stdio)?;
        Ok(stdio)
    }

    pub(crate) fn wait(&mut self, stdio: &StreamTicket) -> (Exit, String, String) {
        let exit = self.client.wait_exit(stdio).unwrap_or_else(|fault| {
            panic!(
                "{}\nstdout {}\nstderr {}",
                fault.message,
                self.client.stdout(stdio),
                self.client.stderr(stdio)
            )
        });
        (exit, self.client.stdout(stdio), self.client.stderr(stdio))
    }

    /// Releases a container and its anonymous volumes with it, as `docker rm -v` and `docker run --rm` do.
    pub(crate) fn release(&mut self, container: &str) {
        self.call(Op::Release {
            container: container.to_owned(),
            volumes: self.client.anonymous_volumes(container),
        })
        .unwrap_or_else(|fault| panic!("release: {}", fault.message));
    }

    /// Releases a container and leaves its anonymous volumes, as `docker rm` does. Gives their names.
    pub(crate) fn release_keeping(&mut self, container: &str) -> Vec<String> {
        let kept = self.client.anonymous_volumes(container);
        self.call(Op::Release {
            container: container.to_owned(),
            volumes: Vec::new(),
        })
        .unwrap_or_else(|fault| panic!("release: {}", fault.message));
        kept
    }

    /// Prepare, start, wait, release.
    pub(crate) fn run(
        &mut self,
        container: &str,
        request: &ContainerRequest,
    ) -> (Exit, String, String) {
        self.prepare(container);
        let stdio = self
            .begin(container, request)
            .unwrap_or_else(|fault| panic!("start: {}", fault.message));
        let out = self.wait(&stdio);
        self.release(container);
        out
    }

    /// What a shell script prints inside a new container made from `request`, which must have exited 0.
    pub(crate) fn sh(
        &mut self,
        container: &str,
        script: &str,
        request: ContainerRequest,
    ) -> String {
        let (exit, out, err) = self.run(
            container,
            &ContainerRequest {
                command: Some(shell(script)),
                ..request
            },
        );
        assert_eq!(exit.code, 0, "{script}\nstdout {out}\nstderr {err}");
        out
    }

    pub(crate) fn stats(&mut self, container: &str) -> ContainerStats {
        let Ok(Answer::Stats(all)) = self.call(Op::Stats) else {
            panic!("stats")
        };
        all.into_iter().find(|s| s.container == container).unwrap()
    }

    pub(crate) fn signal(&mut self, container: &str, signal: i32, all: bool) {
        self.call(Op::Signal {
            container: container.to_owned(),
            signal,
            all,
        })
        .unwrap();
    }

    /// Asks for shutdown and checks the agent exits cleanly.
    pub(crate) fn shutdown(mut self) {
        self.call(Op::Shutdown).unwrap();
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) fn shell(script: &str) -> Vec<String> {
    vec!["/bin/sh".to_owned(), "-c".to_owned(), script.to_owned()]
}

pub(crate) fn request(script: &str) -> ContainerRequest {
    ContainerRequest {
        command: Some(shell(script)),
        ..ContainerRequest::default()
    }
}

pub(crate) fn lines(text: &str) -> Vec<&str> {
    text.lines().collect()
}
