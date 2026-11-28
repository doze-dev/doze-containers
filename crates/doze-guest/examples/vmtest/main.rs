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

mod bench;
mod lifecycle;
mod scenarios;
mod servers;

use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, Capabilities, LayerSource, Op};
use doze_containers_proto::{Fault, StreamTicket};
use doze_guest::client::{Client, Exit};
use doze_guest::plan::RunPlan;
use doze_oci::ImageConfig;
use doze_runspec::{ContainerRequest, Host, ProcessSpec};

#[derive(Debug)]
pub struct Image {
    pub name: &'static str,
    pub config: ImageConfig,
    /// Serial number and file of each layer, lowest first.
    pub layers: Vec<(String, PathBuf)>,
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn layers_dir() -> PathBuf {
    std::env::var_os("DOZE_LAYERS").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from("/private/tmp/claude-501/-Users-srini-Code-doze-dev-wt-cutover/fb33548f-84d9-444c-9fec-4ad626240fd6/scratchpad/real")
    })
}

pub fn image(name: &'static str, tag: &str) -> Image {
    let config = repo()
        .join("crates/doze-oci/tests/fixtures")
        .join(name)
        .join("config.json");
    let config = ImageConfig::parse(&std::fs::read(&config).unwrap()).unwrap();
    let dir = layers_dir().join(format!("out-{name}"));
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| {
            panic!(
                "{}: {e} (set DOZE_LAYERS; see spikes/e0-containers/erofs-oracle)",
                dir.display()
            )
        })
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "erofs"))
        .collect();
    files.sort();
    assert_eq!(
        files.len(),
        config.rootfs.diff_ids.len(),
        "{name}: one EROFS image per layer"
    );
    let layers = files
        .into_iter()
        .enumerate()
        .map(|(n, file)| (format!("{tag}-{n:02}"), file))
        .collect();
    Image {
        name,
        config,
        layers,
    }
}

pub fn images() -> Vec<Image> {
    vec![
        image("alpine-3.20", "al"),
        image("node-22-slim", "nd"),
        image("postgres-16", "pg"),
    ]
}

#[derive(Debug)]
pub struct Vm {
    pub child: Child,
    pub client: Client<ChildStdin>,
    /// When the harness asked the framework to start the VM.
    pub vm_start: Instant,
    pub capabilities: Capabilities,
    next_ticket: u32,
}

impl Vm {
    /// Boots a VM with the layers of `images` attached, and waits for the agent's `ready`.
    pub fn boot(images: &[&Image], memory_mb: u32) -> Self {
        let dir = repo().join("spikes/e0-containers");
        let mut command = Command::new(dir.join("guest-boot/out/boot"));
        command
            .arg(dir.join("vz/Image-run"))
            .arg(dir.join("guest-boot/out/initramfs.cpio"))
            .arg(memory_mb.to_string())
            .arg("");
        for image in images {
            for (serial, file) in &image.layers {
                command.arg(format!("{serial}={}", file.display()));
            }
        }
        let quiet = std::env::var_os("DOZE_VM_LOG").is_none();
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        command.stderr(if quiet {
            Stdio::null()
        } else {
            Stdio::inherit()
        });
        let mut child = command
            .spawn()
            .expect("guest-boot/out/boot (run guest-boot/build.sh first)");
        let mut client = Client::new(child.stdout.take().unwrap(), child.stdin.take().unwrap());
        client.patience = Duration::from_secs(120);
        let capabilities = match client.handshake() {
            Ok(capabilities) => capabilities,
            Err(fault) => panic!("no ready frame: {}\n{:#?}", fault.message, client.noise),
        };
        client.patience = Duration::from_secs(
            std::env::var("DOZE_PATIENCE")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(60),
        );
        let vm_start = client
            .marks
            .iter()
            .find(|(mark, _)| mark == "!vm-start")
            .expect("the harness's !vm-start line")
            .1;
        Self {
            child,
            client,
            vm_start,
            capabilities,
            next_ticket: 0,
        }
    }

    pub fn ready_after(&self) -> Duration {
        self.client.ready_at.unwrap().duration_since(self.vm_start)
    }

    pub fn ticket(&mut self) -> StreamTicket {
        self.next_ticket += 1;
        StreamTicket(format!("t{}", self.next_ticket))
    }

    pub fn call(&mut self, op: Op) -> Result<Answer, Fault> {
        self.client.call(op)
    }

    pub fn prepare(&mut self, container: &str, image: &Image) {
        let layers = image
            .layers
            .iter()
            .map(|(serial, _)| LayerSource::Device {
                device: serial.clone(),
            })
            .collect();
        let op = Op::Prepare {
            container: container.to_owned(),
            layers,
            read_only: false,
        };
        self.call(op)
            .unwrap_or_else(|fault| panic!("prepare {container}: {}", fault.message));
    }

    /// The spec `doze-runspec` makes from the image's config and a request, with its run plan attached.
    pub fn spec(&self, container: &str, image: &Image, request: &ContainerRequest) -> ProcessSpec {
        let host = Host {
            container_id: container.to_owned(),
            ..Host::default()
        };
        let mut spec = doze_runspec::resolve(&image.config, request, &host).unwrap();
        RunPlan::from_request(request, &spec, self.capabilities.cpus)
            .unwrap()
            .attach(&mut spec)
            .unwrap();
        spec
    }

    pub fn start(&mut self, container: &str, spec: ProcessSpec) -> Result<StreamTicket, Fault> {
        let stdio = self.ticket();
        self.call(Op::Start {
            container: container.to_owned(),
            spec: Box::new(spec),
            stdio: stdio.clone(),
        })?;
        Ok(stdio)
    }

    pub fn exec(&mut self, container: &str, spec: ProcessSpec) -> Result<StreamTicket, Fault> {
        let stdio = self.ticket();
        self.call(Op::Exec {
            container: container.to_owned(),
            spec: Box::new(spec),
            stdio: stdio.clone(),
        })?;
        Ok(stdio)
    }

    /// Prepare, start, and wait for the end: the exit and everything printed.
    pub fn run(
        &mut self,
        container: &str,
        image: &Image,
        request: &ContainerRequest,
    ) -> (Exit, String, String) {
        self.prepare(container, image);
        let spec = self.spec(container, image, request);
        let streams = if spec.tty { 1 } else { 2 };
        let stdio = self
            .start(container, spec)
            .unwrap_or_else(|fault| panic!("start {container}: {}", fault.message));
        let exit = self
            .client
            .wait_exit(&stdio, streams)
            .unwrap_or_else(|fault| {
                panic!(
                    "{container}: {}\nexits {:?}\nstdout {}\nstderr {}\nnoise {:#?}",
                    fault.message,
                    self.client.exits,
                    self.client.stdout(&stdio),
                    self.client.stderr(&stdio),
                    self.client.noise
                )
            });
        let out = (exit, self.client.stdout(&stdio), self.client.stderr(&stdio));
        self.release(container);
        out
    }

    pub fn release(&mut self, container: &str) {
        self.call(Op::Release {
            container: container.to_owned(),
        })
        .unwrap_or_else(|fault| panic!("release {container}: {}", fault.message));
    }

    /// Asks the agent to shut down and waits for the VM to power off.
    pub fn shutdown(mut self) {
        self.call(Op::Shutdown).unwrap();
        let status = self.child.wait().unwrap();
        assert!(
            status.success(),
            "the VM did not power off cleanly: {status}"
        );
    }
}

impl Drop for Vm {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn command(words: &[&str]) -> ContainerRequest {
    ContainerRequest {
        command: Some(words.iter().map(|w| (*w).to_owned()).collect()),
        ..ContainerRequest::default()
    }
}

pub fn shell(script: &str) -> ContainerRequest {
    ContainerRequest {
        entrypoint: Some(vec![String::new()]),
        ..command(&["/bin/sh", "-c", script])
    }
}

fn main() {
    let what = std::env::args().nth(1).unwrap_or_else(|| "all".to_owned());
    match what.as_str() {
        "bench" => bench::run(),
        name => scenarios::run(name),
    }
}
