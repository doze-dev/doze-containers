//! `vmtest binds`: bind mounts from the Mac, over virtio-fs.
//!
//! The VM boots with one virtio-fs device that shows several directories and starts with none
//! (`DOZE_SHARES=doze-binds/`). [`HostSide`] stands where the engine will stand: for each bind it resolves the
//! source on the Mac, makes it if Docker would, asks the harness to add the directory to the running VM's
//! device, and tells the agent (`share-add`). The scenarios:
//!
//! ```text
//! vmtest binds          the mount matrix, file semantics, ownership, file events
//! vmtest binds-matrix   one part: also binds-files, binds-big, binds-watch, binds-owner
//! vmtest binds-bench    the measurements against a volume and the writable layer
//! ```

mod bench;
mod files;
mod matrix;
mod more;
mod owner;
mod trees;
mod watch;
mod watchcost;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use doze_containers_proto::guest::{Op, ShareSpec};
use doze_guest::client::Exit;
use doze_oci::ImageConfig;
use doze_runspec::{ContainerRequest, Mount};

use crate::scenarios::Tally;
use crate::{HARNESS_ENV, Image, Vm, image, repo, shell};

/// The device every share of these tests is a directory of.
const TAG: &str = "doze-binds";

/// The engine's part in a bind mount, as these tests play it.
pub(crate) struct HostSide {
    /// The harness's socket for changing the shares of the running VM.
    control: PathBuf,
    next: u32,
    /// The directories shared, as (path on the Mac, name in the device, read-only).
    shared: Vec<(PathBuf, String, bool)>,
    /// What may be shared: the engine's policy. A source that resolves outside it is refused here.
    pub(crate) allowed: PathBuf,
}

impl HostSide {
    fn new(vm: &Vm, allowed: &Path) -> Self {
        Self {
            control: vm.sockets.join("host.sock"),
            next: 0,
            shared: Vec::new(),
            allowed: allowed.canonicalize().unwrap(),
        }
    }

    /// One line to the harness, and its answer.
    pub(crate) fn tell(&self, words: &[&str]) -> String {
        let mut stream = UnixStream::connect(&self.control).unwrap();
        stream
            .write_all(format!("{}\n", words.join("\t")).as_bytes())
            .unwrap();
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer).unwrap();
        answer.trim().to_owned()
    }

    /// Shares a directory with the running VM and tells the agent. Returns its name in the device.
    pub(crate) fn share(&mut self, vm: &mut Vm, dir: &Path, read_only: bool) -> String {
        self.next += 1;
        let name = format!("s{}", self.next);
        let mode = if read_only { "ro" } else { "rw" };
        let place = format!("{TAG}/{name}");
        let answer = self.tell(&["share", &place, dir.to_str().unwrap(), mode]);
        assert_eq!(answer, "ok", "sharing {}", dir.display());
        vm.call(Op::ShareAdd(ShareSpec {
            host_path: dir.to_str().unwrap().to_owned(),
            tag: TAG.to_owned(),
            name: Some(name.clone()),
            read_only,
        }))
        .unwrap_or_else(|fault| panic!("share-add {}: {}", dir.display(), fault.message));
        self.shared.push((dir.to_owned(), name.clone(), read_only));
        name
    }

    /// Takes a share away again, from the agent first and then from the VM.
    pub(crate) fn unshare(&mut self, vm: &mut Vm, dir: &Path) -> Result<(), String> {
        let host_path = dir.to_str().unwrap().to_owned();
        vm.call(Op::ShareRemove { host_path })
            .map_err(|fault| fault.message)?;
        let at = self.shared.iter().position(|(path, _, _)| path == dir);
        let (_, name, _) = self.shared.remove(at.unwrap());
        assert_eq!(self.tell(&["unshare", &format!("{TAG}/{name}")]), "ok");
        Ok(())
    }

    /// What the engine does with the source of one bind mount before it plans the container: resolves it on
    /// the Mac (only the host can), makes it as a directory if it is missing and Docker would (`-v` does,
    /// `--mount` refuses), checks it against what may be shared, and shares its directory unless a share
    /// holds it already. Gives the path to put in the plan.
    pub(crate) fn source(
        &mut self,
        vm: &mut Vm,
        path: &Path,
        create: bool,
    ) -> Result<String, String> {
        if !path.exists() {
            if !create {
                return Err(format!(
                    "invalid mount config for type \"bind\": bind source path does not exist: {}",
                    path.display()
                ));
            }
            std::fs::create_dir_all(path).map_err(|e| e.to_string())?;
        }
        let real = path.canonicalize().map_err(|e| e.to_string())?;
        if !real.starts_with(&self.allowed) {
            return Err(format!(
                "{} is {}, which is outside the directories that may be shared ({})",
                path.display(),
                real.display(),
                self.allowed.display()
            ));
        }
        let dir = if real.is_dir() {
            real.clone()
        } else {
            real.parent().unwrap().to_owned()
        };
        if !self.shared.iter().any(|(held, _, _)| dir.starts_with(held)) {
            self.share(vm, &dir, false);
        }
        Ok(real.to_str().unwrap().to_owned())
    }
}

/// A bind mount of a request.
pub(crate) fn bind(source: &str, target: &str, read_only: bool) -> Mount {
    Mount::Bind {
        source: source.to_owned(),
        target: target.to_owned(),
        read_only,
        propagation: None,
    }
}

/// A VM with the bind device, the images, and a directory on the Mac to work in.
pub(crate) struct Rig {
    pub(crate) vm: Vm,
    pub(crate) host: HostSide,
    /// Alpine with git, python3 and attr (`guest-boot/mkimage-git.sh`).
    pub(crate) tools: Image,
    pub(crate) node: Image,
    /// The directory on the Mac these tests make their trees in; removed at the end.
    pub(crate) dir: PathBuf,
    disk: PathBuf,
    count: u32,
}

/// The image `mkimage-git.sh` made.
fn tools_image() -> Image {
    let dir = std::env::var_os("DOZE_BIND_IMAGE").map_or_else(
        || repo().join("target-guest/binds-work/layers/out-doze-guest-git"),
        PathBuf::from,
    );
    let config = std::fs::read(dir.join("config.json")).unwrap_or_else(|e| {
        panic!(
            "{}: {e} (run spikes/e0-containers/guest-boot/mkimage-git.sh)",
            dir.display()
        )
    });
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "erofs"))
        .collect();
    files.sort();
    let layers = files.into_iter().enumerate();
    Image {
        name: "doze-guest-git",
        config: ImageConfig::parse(&config).unwrap(),
        layers: layers
            .map(|(n, file)| (format!("gt-{n:02}"), file))
            .collect(),
    }
}

impl Rig {
    pub(crate) fn boot(memory_mb: u32) -> Self {
        Self::boot_sharing(memory_mb, None)
    }

    /// The same, with one more device, `fixed`, that shows the directory `fixed` of the test directory from
    /// the start (a share decided when the VM is made, as Colima's and Docker Desktop's are).
    pub(crate) fn boot_sharing(memory_mb: u32, fixed: Option<&str>) -> Self {
        let tools = tools_image();
        let dir = repo().join(format!("target-guest/vm/binds-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let mut shares = format!("{TAG}/");
        if let Some(name) = fixed {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            shares.push_str(&format!(";{name}={}", dir.join(name).display()));
        }
        HARNESS_ENV
            .lock()
            .unwrap()
            .push(("DOZE_SHARES".to_owned(), shares));
        let (disk, argument) = crate::volumes::data_disk("binds", "64G");
        let node = image("node-22-slim", "nd");
        let vm = Vm::boot_with(&[&tools, &node], memory_mb, &[argument]);
        HARNESS_ENV.lock().unwrap().clear();
        let host = HostSide::new(&vm, &dir);
        Self {
            vm,
            host,
            tools,
            node,
            dir,
            disk,
            count: 0,
        }
    }

    /// A fresh directory on the Mac under the test directory.
    pub(crate) fn fresh(&self, name: &str) -> PathBuf {
        let path = self.dir.join(name);
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    /// Runs a shell script in a container of the tools image with these mounts, to its end.
    pub(crate) fn sh(&mut self, script: &str, mounts: Vec<Mount>) -> (Exit, String, String) {
        let request = ContainerRequest {
            mounts,
            ..shell(script)
        };
        self.run(&request)
    }

    /// Runs a python script the same way.
    pub(crate) fn py(&mut self, script: &str, mounts: Vec<Mount>) -> (Exit, String, String) {
        let request = ContainerRequest {
            mounts,
            entrypoint: Some(vec![String::new()]),
            command: Some(vec!["python3".into(), "-c".into(), script.to_owned()]),
            ..ContainerRequest::default()
        };
        self.run(&request)
    }

    pub(crate) fn run(&mut self, request: &ContainerRequest) -> (Exit, String, String) {
        self.count += 1;
        let name = format!("b{}", self.count);
        self.vm.run(&name, &self.tools, request)
    }

    /// The directory shared and the bind for it, as `-v dir:target` would make them.
    pub(crate) fn bound(&mut self, dir: &Path, target: &str, read_only: bool) -> Mount {
        let source = self.host.source(&mut self.vm, dir, true).unwrap();
        bind(&source, target, read_only)
    }

    pub(crate) fn finish(self, t: &Tally) {
        self.vm.shutdown();
        let _ = std::fs::remove_dir_all(&self.dir);
        let _ = std::fs::remove_file(&self.disk);
        t.finish();
    }
}

pub(crate) fn run(name: &str) {
    if name == "binds-bench" {
        return bench::run();
    }
    let mut rig = Rig::boot(2048);
    println!("ready {:?} after VM start", rig.vm.ready_after());
    let mut t = Tally::new();
    let wanted = |part: &str| name == "binds" || name == part;
    if wanted("binds-matrix") {
        matrix::matrix(&mut rig, &mut t);
        more::sources(&mut rig, &mut t);
        more::engine_socket(&mut rig, &mut t);
        more::shares_come_and_go(&mut rig, &mut t);
    }
    if wanted("binds-files") {
        files::semantics(&mut rig, &mut t);
        files::names(&mut rig, &mut t);
    }
    if wanted("binds-big") {
        trees::trees(&mut rig, &mut t);
    }
    if wanted("binds-owner") {
        owner::ownership(&mut rig, &mut t);
    }
    if wanted("binds-watch") {
        watch::events(&mut rig, &mut t);
    }
    rig.finish(&t);
}
