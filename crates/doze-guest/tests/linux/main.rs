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

mod hostile;
mod inside;
mod leaks;
mod lifecycle;
mod streams;
mod wrappers;

use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use doze_containers_proto::guest::{Answer, Capabilities, ContainerStats, LayerSource, Op};
use doze_containers_proto::{Fault, StreamTicket};
use doze_guest::client::{Client, Exit};
use doze_guest::plan::RunPlan;
use doze_oci::ImageConfig;
use doze_runspec::{ContainerRequest, Host, ProcessSpec};

pub(crate) const AGENT: &str = env!("CARGO_BIN_EXE_doze-guest");

/// The unpacked root file system the test script made: one directory, used as the one layer.
pub(crate) fn rootfs() -> String {
    std::env::var("DOZE_GUEST_ROOTFS").expect("DOZE_GUEST_ROOTFS (run guest-boot/test-linux.sh)")
}

pub(crate) struct Agent {
    pub(crate) child: Child,
    pub(crate) client: Client<Box<dyn Write>>,
    pub(crate) capabilities: Capabilities,
    pub(crate) state: PathBuf,
    pub(crate) cgroup: PathBuf,
    tickets: u32,
}

impl Agent {
    /// Starts an agent with a state directory and a cgroup named after the test.
    pub(crate) fn start(name: &str) -> Self {
        let state = PathBuf::from(format!("/run/doze-guest-test/{name}"));
        let cgroup = PathBuf::from(format!("/sys/fs/cgroup/doze-guest-test-{name}"));
        let mut child = Command::new(AGENT)
            .args(["--stdio", "--state"])
            .arg(&state)
            .arg("--cgroup")
            .arg(&cgroup)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let writer: Box<dyn Write> = Box::new(child.stdin.take().unwrap());
        let mut client = Client::new(child.stdout.take().unwrap(), writer);
        client.patience = Duration::from_secs(30);
        let capabilities = client
            .handshake()
            .unwrap_or_else(|fault| panic!("no ready frame: {}", fault.message));
        Self {
            child,
            client,
            capabilities,
            state,
            cgroup,
            tickets: 0,
        }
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

    /// The spec `doze-runspec` makes for a request (there is no image: the request names the command), with its
    /// run plan attached.
    pub(crate) fn spec(&self, container: &str, request: &ContainerRequest) -> ProcessSpec {
        let host = Host {
            container_id: container.to_owned(),
            ..Host::default()
        };
        let mut spec = doze_runspec::resolve(&ImageConfig::default(), request, &host).unwrap();
        RunPlan::from_request(request, &spec, self.capabilities.cpus)
            .unwrap()
            .attach(&mut spec)
            .unwrap();
        spec
    }

    pub(crate) fn begin(
        &mut self,
        container: &str,
        request: &ContainerRequest,
    ) -> Result<StreamTicket, Fault> {
        let spec = self.spec(container, request);
        let stdio = self.ticket();
        self.call(Op::Start {
            container: container.to_owned(),
            spec: Box::new(spec),
            stdio: stdio.clone(),
        })?;
        Ok(stdio)
    }

    pub(crate) fn exec(
        &mut self,
        container: &str,
        request: &ContainerRequest,
    ) -> Result<StreamTicket, Fault> {
        let spec = self.spec(container, request);
        let stdio = self.ticket();
        self.call(Op::Exec {
            container: container.to_owned(),
            spec: Box::new(spec),
            stdio: stdio.clone(),
        })?;
        Ok(stdio)
    }

    pub(crate) fn wait(&mut self, stdio: &StreamTicket) -> (Exit, String, String) {
        self.wait_streams(stdio, 2)
    }

    /// A process with a terminal has one output stream, any other two.
    pub(crate) fn wait_streams(
        &mut self,
        stdio: &StreamTicket,
        streams: u8,
    ) -> (Exit, String, String) {
        let exit = self
            .client
            .wait_exit(stdio, streams)
            .unwrap_or_else(|fault| {
                panic!(
                    "{}\nstdout {}\nstderr {}",
                    fault.message,
                    self.client.stdout(stdio),
                    self.client.stderr(stdio)
                )
            });
        (exit, self.client.stdout(stdio), self.client.stderr(stdio))
    }

    pub(crate) fn release(&mut self, container: &str) {
        self.call(Op::Release {
            container: container.to_owned(),
        })
        .unwrap_or_else(|fault| panic!("release: {}", fault.message));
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
        let out = self.wait_streams(&stdio, if request.tty { 1 } else { 2 });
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
