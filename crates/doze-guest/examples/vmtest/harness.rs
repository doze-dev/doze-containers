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

mod agentasks;
mod bench;
mod binds;
mod boundary;
mod cuts;
mod dialport;
mod dialsoak;
mod diskfull;
mod engineops;
mod lifecycle;
mod net;
mod netbench;
mod netmore;
mod netnames;
mod netsec;
mod netudp;
mod pgvolume;
mod rosetta;
mod rosettabench;
mod scenarios;
mod servers;
mod streamsession;
mod transport;
mod ttyexec;
mod volumes;

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, Capabilities, LayerSource, Op};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_guest::client::{Client, Exit};
use doze_oci::ImageConfig;
use doze_runspec::{ContainerRequest, Facts, Host, RunPlan};

#[derive(Debug)]
pub struct Image {
    pub name: &'static str,
    pub config: ImageConfig,
    /// Serial number and file of each layer, lowest first.
    pub layers: Vec<(String, PathBuf)>,
}

pub fn repo() -> PathBuf {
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

/// An image's layers as the agent is to find them: disks by serial number, or files of the layer share.
pub fn layers_of(image: &Image) -> Vec<LayerSource> {
    image
        .layers
        .iter()
        .map(|(serial, file)| match file.strip_prefix(layers_dir()) {
            Ok(below) if shared_layers() => LayerSource::File {
                path: format!("/layers/{}", below.display()),
            },
            _ => LayerSource::Device {
                device: serial.clone(),
            },
        })
        .collect()
}

/// Whether layers reach the VM as files of one shared directory and not as a disk each.
pub fn shared_layers() -> bool {
    std::env::var_os("DOZE_SHARE_LAYERS").is_some()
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
    pub client: Client,
    /// When the harness asked the framework to start the VM.
    pub vm_start: Instant,
    pub capabilities: Capabilities,
    /// The directory of the two Unix sockets the harness puts in front of the guest's vsock ports.
    pub sockets: PathBuf,
    /// The harness's standard input: the VM lives while this is open (and `Child::wait` would close it).
    keep_alive: Option<std::process::ChildStdin>,
    next_ticket: u32,
}

/// More environment for the harness of the boots that follow (`DOZE_SHARES`, which a scenario sets for its
/// own VM).
pub static HARNESS_ENV: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

static BOOTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Whether the VMs of this run get the NAT network device. Only the sets about networking set it: every VM
/// with the device makes macOS add a bridge interface and hand out a DHCP lease, and the rest do not need one.
pub static WITH_NETWORK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// For the sets that need the VM's own network.
pub fn with_network() {
    WITH_NETWORK.store(true, std::sync::atomic::Ordering::Relaxed);
}

impl Vm {
    /// Boots a VM with the layers of `images` attached, and waits for the agent's `ready`.
    pub fn boot(images: &[&Image], memory_mb: u32) -> Self {
        Self::boot_with(images, memory_mb, &[])
    }

    /// The same, with more disks: each as the harness takes them (`rw:SERIAL=path` for a writable one).
    pub fn boot_with(images: &[&Image], memory_mb: u32, disks: &[String]) -> Self {
        let dir = repo().join("spikes/e0-containers");
        let n = BOOTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let sockets = std::env::temp_dir().join(format!("doze-vm-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&sockets).unwrap();
        // DOZE_OUT names another directory holding `boot`, `Image` and `initramfs.cpio` (a copy of
        // guest-boot/out, so that a run is not disturbed by a build that replaces them).
        let out =
            std::env::var_os("DOZE_OUT").map_or_else(|| dir.join("guest-boot/out"), PathBuf::from);
        let mut command = Command::new(out.join("boot"));
        command
            .arg(out.join("Image"))
            .arg(out.join("initramfs.cpio"))
            .arg(memory_mb.to_string())
            // DOZE_CMDLINE: more of the kernel's command line, for a measurement (`doze.disk=discard`).
            .arg(
                HARNESS_ENV
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(n, _)| n == "DOZE_CMDLINE")
                    .map(|(_, v)| v.clone())
                    .or_else(|| std::env::var("DOZE_CMDLINE").ok())
                    .unwrap_or_default(),
            );
        // DOZE_SHARE_LAYERS=1: no disk per layer; the directory of layers is one read-only virtio-fs share
        // and each layer is mounted from its file there, as the engine does it.
        if shared_layers() {
            command.env("DOZE_LAYER_SHARE", layers_dir());
        } else {
            for image in images {
                for (serial, file) in &image.layers {
                    command.arg(format!("{serial}={}", file.display()));
                }
            }
        }
        command.args(disks).env("DOZE_SOCKETS", &sockets);
        command.envs(HARNESS_ENV.lock().unwrap().iter().cloned());
        if !WITH_NETWORK.load(std::sync::atomic::Ordering::Relaxed) {
            command.env("DOZE_NO_NET", "1");
        }
        let quiet = std::env::var_os("DOZE_VM_LOG").is_none();
        // The harness ends the VM when its standard input closes: when this process ends, however it ends.
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        command.stderr(if quiet {
            Stdio::null()
        } else {
            Stdio::inherit()
        });
        let mut child = command.spawn().expect(
            "guest-boot/out/boot (run guest-boot/build-kernel.sh and guest-boot/build.sh first)",
        );
        // The harness says when its sockets are bound and when it asks the framework to start the VM.
        let mut marks = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        while line.trim() != "!vm-start" {
            line.clear();
            assert!(
                marks.read_line(&mut line).unwrap() > 0,
                "the harness ended before starting the VM"
            );
        }
        let vm_start = Instant::now();
        let keep_alive = child.stdin.take();
        let (client, capabilities) = Self::connect(&sockets);
        Self {
            child,
            client,
            vm_start,
            capabilities,
            sockets,
            keep_alive,
            next_ticket: 0,
        }
    }

    /// A control connection to the agent, greeted.
    pub fn connect(sockets: &Path) -> (Client, Capabilities) {
        let mut client =
            Client::connect(sockets.join("control.sock"), sockets.join("streams.sock")).unwrap();
        client.patience = Duration::from_secs(120);
        let capabilities = match client.handshake() {
            Ok(capabilities) => capabilities,
            Err(fault) => panic!("no ready frame: {}", fault.message),
        };
        // What the engine does after every wake: the guest has no clock of its own.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let unix_nanos = u64::try_from(now.as_nanos()).unwrap();
        client.call(Op::SetClock { unix_nanos }).unwrap();
        let patience = std::env::var("DOZE_PATIENCE")
            .ok()
            .and_then(|s| s.parse().ok());
        client.patience = Duration::from_secs(patience.unwrap_or(60));
        (client, capabilities)
    }

    /// The engine goes away (every connection closes) and comes back.
    pub fn reconnect(&mut self) {
        self.client.close();
        let (client, capabilities) = Self::connect(&self.sockets);
        self.client = client;
        self.capabilities = capabilities;
    }

    /// Kills the VM's process: a power cut, as far as the guest is concerned.
    pub fn power_cut(mut self) {
        drop(self.keep_alive.take());
        self.child.kill().unwrap();
        self.child.wait().unwrap();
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
        let layers = layers_of(image);
        let op = Op::Prepare {
            container: container.to_owned(),
            layers,
            read_only: false,
        };
        self.call(op)
            .unwrap_or_else(|fault| panic!("prepare {container}: {}", fault.message));
    }

    /// The plan `doze-runspec` makes from the image's config and a request: everything the agent carries out.
    pub fn spec(&self, container: &str, image: &Image, request: &ContainerRequest) -> RunPlan {
        let host = Host {
            container_id: container.to_owned(),
            ..Host::default()
        };
        let facts = Facts {
            cpus: self.capabilities.cpus,
            ..Facts::default()
        };
        RunPlan::new(&image.config, request, &host, facts).unwrap()
    }

    pub fn start(&mut self, container: &str, spec: RunPlan) -> Result<StreamTicket, Fault> {
        let stdio = self.ticket();
        self.client.start(container, spec, &stdio)?;
        Ok(stdio)
    }

    pub fn exec(&mut self, container: &str, spec: RunPlan) -> Result<StreamTicket, Fault> {
        let stdio = self.ticket();
        self.client.exec(container, spec, &stdio)?;
        Ok(stdio)
    }

    /// Prepare, start, and wait for the end: the exit and everything printed.
    /// Waits for the exit of `stdio`, a process of `container`, for as long as the container is doing
    /// something: the patience is per stretch without progress (CPU time used, or output arrived), not for the
    /// whole of the work, so that a step that is slow on a loaded machine is not taken for one that hangs. On
    /// giving up it prints what the container's processes are doing (`top`), the guest's view of them.
    pub fn wait_progressing(
        &mut self,
        container: &str,
        stdio: &StreamTicket,
    ) -> Result<Exit, Fault> {
        let patience = self.client.patience;
        let slice = patience.min(Duration::from_secs(10));
        let mut last = (0u64, 0u64);
        let mut idle = Duration::ZERO;
        loop {
            self.client.patience = slice;
            let waited = self.client.wait_exit(stdio);
            self.client.patience = patience;
            match waited {
                Err(fault) if fault.code == ErrorCode::Cancelled => {}
                other => return other,
            }
            let cpu = match self.call(Op::Stats) {
                Ok(Answer::Stats(all)) => all
                    .iter()
                    .find(|s| s.container == container)
                    .map_or(0, |s| s.cpu_usec),
                _ => 0,
            };
            let output = self.client.output.get(&stdio.0).map_or(0, |o| o.received);
            if (cpu, output) == last {
                idle += slice;
            } else {
                idle = Duration::ZERO;
                println!(
                    "    ({} still working: {} ms of CPU so far, {output} bytes of output)",
                    stdio.0,
                    cpu / 1000
                );
            }
            last = (cpu, output);
            if idle >= patience {
                println!(
                    "no progress for {idle:?}: {} µs of CPU, {output} bytes of output",
                    cpu
                );
                if let Ok(Answer::Processes(all)) = self.call(Op::Top {
                    container: container.to_owned(),
                }) {
                    for p in all {
                        println!(
                            "    pid {} ({} in the container) state {} cpu {} µs: {:?}",
                            p.pid, p.container_pid, p.state, p.cpu_usec, p.command
                        );
                    }
                }
                return Err(Fault::new(
                    ErrorCode::Cancelled,
                    format!(
                        "no progress for {idle:?} waiting for the exit of {}",
                        stdio.0
                    ),
                ));
            }
        }
    }

    pub fn run(
        &mut self,
        container: &str,
        image: &Image,
        request: &ContainerRequest,
    ) -> (Exit, String, String) {
        self.prepare(container, image);
        let spec = self.spec(container, image, request);
        let stdio = self
            .start(container, spec)
            .unwrap_or_else(|fault| panic!("start {container}: {}", fault.message));
        let exit = self
            .wait_progressing(container, &stdio)
            .unwrap_or_else(|fault| {
                panic!(
                    "{container}: {}
exits {:?}
stdout {}
stderr {}",
                    fault.message,
                    self.client.exits,
                    self.client.stdout(&stdio),
                    self.client.stderr(&stdio)
                )
            });
        let out = (exit, self.client.stdout(&stdio), self.client.stderr(&stdio));
        self.release(container);
        out
    }

    /// Releases a container and its anonymous volumes with it, as `docker rm -v` and `docker run --rm` do.
    pub fn release(&mut self, container: &str) {
        self.call(Op::Release {
            container: container.to_owned(),
            volumes: self.client.anonymous_volumes(container),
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
