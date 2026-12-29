//! The VM, as the engine sees it: a helper process (`vmm/vmm.swift`) that owns the Virtualization.framework
//! machine, found by the sockets and the lock in the run directory, and outliving this daemon.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use doze_containers_proto::{ErrorCode, Fault};

use crate::agent::{Agent, AgentEvent, AgentLink, Road};
use crate::config::Config;

/// A new data disk's file system: sparse, so this is a ceiling and not a cost. It grows while the VM runs, within the
/// device [`crate::disksize`] sets before each boot. `DOZE_CONTAINERS_NEW_DISK_MB` sets another, for
/// the measurements (a small disk fills in seconds).
fn new_disk_bytes() -> u64 {
    std::env::var("DOZE_CONTAINERS_NEW_DISK_MB")
        .ok()
        .and_then(|mb| mb.parse::<u64>().ok())
        .map_or(64 << 30, |mb| mb.max(256) << 20)
}

/// What the helper says about its VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VmStatus {
    /// The helper's process id.
    pub pid: u32,
    /// The physical footprint of the helper and of the process that holds the guest's memory, in bytes: what
    /// `footprint` reports for the two.
    pub footprint_bytes: u64,
    /// When the VM was started: milliseconds since the Unix epoch.
    pub started_ms: u64,
    /// The footprint of the process that holds the guest's memory alone; 0 from a helper that does not say.
    pub vm_footprint_bytes: u64,
    /// That process's resident size; 0 from a helper that does not say.
    pub vm_resident_bytes: u64,
    /// The Mac's memory pressure (`kern.memorystatus_vm_pressure_level`: 1 normal, 2 warn, 4 critical); 0 from a
    /// helper that does not say.
    pub pressure: u8,
}

impl VmStatus {
    /// What a balloon cycle can give back to the Mac now, in MiB: the guest's pages that macOS has compressed or
    /// swapped out (the footprint beyond the resident size). Virtualization.framework frees a ballooned page only if
    /// it is not resident; one in RAM stays the VM's.
    /// `None` from a helper that does not report it.
    #[must_use]
    pub fn returnable_mb(&self) -> Option<u64> {
        (self.vm_resident_bytes > 0).then(|| {
            self.vm_footprint_bytes
                .saturating_sub(self.vm_resident_bytes)
                >> 20
        })
    }
}

/// How big a VM is: its memory ceiling and its CPUs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VmSize {
    /// The most memory all containers together may use, in MiB.
    pub memory_mb: u32,
    /// The guest's CPUs.
    pub cpus: u32,
}

/// The VM's process, as the engine drives it.
pub trait Vmm: Send + Sync {
    /// The size the next VM is started with (a setting changed, or the engine opened). A VM that is up keeps the
    /// size it was started with.
    fn set_size(&self, size: VmSize) {
        let _ = size;
    }
    /// The size of the VM that is up, or that the last one had; `None` when there has been none (since the
    /// machine started), or it was started by an engine that did not note it.
    fn size(&self) -> Option<VmSize> {
        None
    }
    /// Whether every flush of the next VM's guest is a full one ([`crate::settings::Settings::full_flush`]).
    fn set_full_flush(&self, on: bool) {
        let _ = on;
    }
    /// Calls `then`, once, when a full flush of the running VM's disk has failed, with macOS's reason.
    fn when_a_flush_fails(&self, then: Box<dyn FnOnce(String) + Send>) {
        drop(then);
    }
    /// Makes sure a VM is running: finds one that is, or starts one. Returns `true` if it was already running
    /// (so the agent may hold containers this daemon has not heard of).
    ///
    /// # Errors
    /// `wake-failed`, with why.
    fn ensure(&self) -> Result<bool, Fault>;
    /// The data disk's file when there is none (it was never made, or it has gone) and no VM runs from it; `None`: it is
    /// there, or this machine's guest has no such file.
    ///
    /// # Errors
    /// `wake-failed` when the disk cannot be looked at: that is not "there is none".
    fn missing_disk(&self) -> Result<Option<PathBuf>, Fault> {
        Ok(None)
    }
    /// Whether a VM is running right now, without starting one.
    fn running(&self) -> bool;
    /// Connects to the agent of the running VM.
    ///
    /// # Errors
    /// `wake-failed` if it cannot be reached or is not ready.
    fn connect(&self, events: Sender<AgentEvent>) -> Result<Arc<dyn Agent>, Fault>;
    /// The helper's own report; `None` when no VM runs.
    fn status(&self) -> Option<VmStatus>;
    /// Stops the VM (the agent is asked to shut down; a hard stop follows after `grace`) and waits until its
    /// process is gone.
    ///
    /// # Errors
    /// The VM is still there after the grace and the hard stop.
    fn stop(&self, grace: Duration) -> Result<(), Fault>;
    /// Tells the VM to stop by itself at this time (milliseconds since the Unix epoch) unless told otherwise;
    /// `None` takes the deadline away. For a daemon that is about to exit and leave a warm VM behind.
    fn set_deadline(&self, at_ms: Option<u64>);
    /// Asks the guest's balloon for all memory above `target_mb` back, so that pages the guest touched and then
    /// freed return to the host; `None` lets the guest have all of its memory again. A VM whose kernel has no
    /// balloon driver ignores it.
    fn balloon(&self, target_mb: Option<u32>) {
        let _ = target_mb;
    }
    /// What the VM's bind device shows from now on: a name in the device for each host directory. `gone` are the names
    /// of those that are not there any more, or may not be; they stay as they are for whoever has them open.
    ///
    /// `false`: this helper (one from before 0.1.13) cannot do that. With one that is gone, macOS shows nothing new.
    ///
    /// # Errors
    /// The helper could not change the device, or refused to.
    fn set_binds(
        &self,
        dirs: &BTreeMap<String, String>,
        gone: &BTreeSet<String>,
    ) -> Result<bool, Fault> {
        let _ = (dirs, gone);
        Ok(true)
    }
}

/// The real helper.
#[derive(Debug, Clone)]
pub struct Helper {
    config: Config,
    /// The size the next VM is started with: memory in MiB, CPUs.
    next: Arc<(AtomicU32, AtomicU32)>,
    /// The size the VM that is up (or the last one) was started with; zeros until it is known.
    started: Arc<(AtomicU32, AtomicU32)>,
    full_flush: Arc<AtomicBool>,
    waits: Waits,
}

/// The longest request a helper from before 0.1.13 reads.
const OLD_HELPERS_LINE: usize = 4096;

/// How long the helper is waited for, beside the time a stop gives the guest.
#[derive(Debug, Clone, Copy)]
struct Waits {
    /// After the guest's time is up: the helper then stops the VM hard, which takes it a moment.
    margin: Duration,
    /// After a SIGTERM: the helper gives the guest 10 s for one.
    after_term: Duration,
    /// For the answer that takes away the deadline of a VM that is taken over.
    claim: Duration,
    /// For one look at whether the guest still flushes, asked again when it fails.
    looks: Duration,
}

const WAITS: Waits = Waits {
    margin: Duration::from_secs(5),
    after_term: Duration::from_secs(10),
    claim: Duration::from_secs(10),
    looks: Duration::from_secs(5),
};

/// Where the size a VM was started with is noted, in the run directory: gone with the VM at a restart of the
/// machine, and read by a daemon that takes a running VM over.
const SIZE_FILE: &str = "vm-size.json";

/// Whether the helper's `answer` has `what` as true.
fn said(answer: &serde_json::Value, what: &str) -> bool {
    answer.get(what).and_then(serde_json::Value::as_bool) == Some(true)
}

fn wake(what: impl std::fmt::Display) -> Fault {
    Fault::new(ErrorCode::WakeFailed, what.to_string())
}

/// `disk`, if nothing at all has that name. A link that leads nowhere is there, and is not replaced; a name that cannot be
/// looked at (no permission, a failing disk) may be a disk full of data.
fn missing(disk: PathBuf) -> Result<Option<PathBuf>, Fault> {
    match std::fs::symlink_metadata(&disk) {
        Ok(_) => Ok(None),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Some(disk)),
        Err(e) => Err(wake(format!(
            "the engine's disk cannot be read: {}: {e}",
            disk.display()
        ))),
    }
}

impl Helper {
    /// The helper for this configuration.
    #[must_use]
    pub fn new(config: &Config) -> Self {
        Self {
            config: config.clone(),
            next: Arc::new((
                AtomicU32::new(config.memory_mb),
                AtomicU32::new(config.cpus),
            )),
            started: Arc::new((AtomicU32::new(0), AtomicU32::new(0))),
            full_flush: Arc::default(),
            waits: WAITS,
        }
    }

    fn note_started(&self, size: VmSize) {
        self.started.0.store(size.memory_mb, Ordering::Relaxed);
        self.started.1.store(size.cpus, Ordering::Relaxed);
    }

    /// The helper's arguments for the size the VM about to be started gets, which is noted in the run directory before the VM is there: a size
    /// without a VM is "the last one's", a VM without its size is unknown.
    fn record_size_and_args(&self) -> [String; 8] {
        let size = self.next_size();
        if let Ok(bytes) = serde_json::to_vec(&size) {
            let _ = std::fs::write(self.path(SIZE_FILE), bytes);
        }
        self.note_started(size);
        [
            "--memory".to_owned(),
            size.memory_mb.to_string(),
            "--boot-memory".to_owned(),
            self.config.boot_memory_mb.to_string(),
            "--cpus".to_owned(),
            size.cpus.to_string(),
            "--boot-cpus".to_owned(),
            self.config.boot_cpus.to_string(),
        ]
    }

    fn flush_args(&self) -> &'static [&'static str] {
        if self.full_flush.load(Ordering::Relaxed) {
            &["--flush", "full"]
        } else {
            &[]
        }
    }

    fn next_size(&self) -> VmSize {
        VmSize {
            memory_mb: self.next.0.load(Ordering::Relaxed),
            cpus: self.next.1.load(Ordering::Relaxed),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.config.run.join(name)
    }

    /// Whether a helper process holds the run directory's lock: the lock dies with the process, so this is
    /// true exactly while one lives, whatever sockets a crash left behind.
    fn alive(&self) -> bool {
        match File::options()
            .read(true)
            .write(true)
            .open(self.path("vmm.lock"))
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

    /// Sends the helper a signal: its pid is in the lock file.
    fn signal(&self, signal: &str) {
        let pid = std::fs::read_to_string(self.path("vmm.lock")).unwrap_or_default();
        let _ = Command::new("/bin/kill")
            .arg(signal)
            .arg(pid.trim())
            .status();
    }

    /// Whether the helper is gone before `limit` is over. While it says that the guest still writes to the disk, the limit
    /// waits: what is being written are containers' files, and the helper itself stops a guest that no longer gets on
    /// with it (`vmm/lastflush.swift`). A helper from before that never says so.
    fn ends_within(&self, limit: Duration) -> bool {
        let mut until = Instant::now() + limit;
        while self.alive() {
            if Instant::now() > until {
                if !self.flushing() {
                    return !self.alive();
                }
                until = Instant::now() + Duration::from_millis(500);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    /// Whether the helper says so. One look that fails says nothing about the guest's files: only a helper that does not
    /// answer for a while is taken not to flush.
    fn flushing(&self) -> bool {
        let until = Instant::now() + self.waits.looks;
        loop {
            match self.admin(&serde_json::json!({"op": "status"})) {
                Ok(status) => {
                    return said(&status, "flushing");
                }
                Err(_) if !self.alive() || Instant::now() > until => return false,
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    /// Takes away the deadline of the VM that is up: `false` if it is stopping already, or gone. One whose helper does not
    /// answer keeps its deadline and would stop under the containers started in it, so it is asked again for a while and
    /// then not used.
    fn claim(&self) -> Result<bool, Fault> {
        let until = Instant::now() + self.waits.claim;
        loop {
            match self.admin(&serde_json::json!({"op": "deadline", "at_ms": null})) {
                Ok(answer) if said(&answer, "ok") => return Ok(!said(&answer, "stopping")),
                _ if !self.alive() => return Ok(false),
                why if Instant::now() > until => {
                    let why = why.map_or_else(|e| e.to_string(), |answer| answer.to_string());
                    return Err(wake(format!(
                        "the VM that is running does not answer ({why}), so the deadline it was left with could not be \
                         taken away. Stop the engine and start it again"
                    )));
                }
                _ => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    fn admin(&self, request: &serde_json::Value) -> io::Result<serde_json::Value> {
        let mut stream = UnixStream::connect(self.path("vmm.sock"))?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.write_all(format!("{request}\n").as_bytes())?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line)?;
        serde_json::from_str(&line).map_err(io::Error::other)
    }

    /// The data disk: made the first time, a sparse file formatted as ext4 by `doze-ext4` (64 GiB, a 64 MiB
    /// journal, the real time, a random UUID). Nothing is run and nothing is copied. It is formatted under another
    /// name and renamed, so a crash in the middle leaves no half disk under the real one. Whether one that is not there
    /// may be made is the engine's to say, before (`engine/there.rs`).
    fn ensure_data_disk(&self) -> Result<PathBuf, Fault> {
        use doze_fs::fs::{Fs, FsFile, RealFs};
        let Some(disk) = missing(self.config.data_disk())? else {
            return Ok(self.config.data_disk());
        };
        let parent = disk.parent().unwrap_or(&self.config.data);
        std::fs::create_dir_all(parent).map_err(wake)?;
        let staged = disk.with_extension("img.tmp");
        let _ = std::fs::remove_file(&staged);
        let (file, _) = RealFs.open_or_create(&staged).map_err(wake)?;
        let random = crate::util::random_hex(16).map_err(wake)?;
        let mut uuid = [0u8; 16];
        for (byte, pair) in uuid.iter_mut().zip(random.as_bytes().chunks(2)) {
            *byte = std::str::from_utf8(pair)
                .ok()
                .and_then(|p| u8::from_str_radix(p, 16).ok())
                .unwrap_or(0);
        }
        let mut options =
            doze_ext4::Options::new(new_disk_bytes(), uuid, crate::util::now_ms() / 1000);
        options.label = b"doze-data".to_vec();
        options.journal_blocks = Some(16_384);
        doze_ext4::format(&file, &options)
            .map_err(|e| wake(format!("the data disk could not be formatted: {e}")))?;
        file.sync_data().map_err(wake)?;
        RealFs.rename(&staged, &disk).map_err(wake)?;
        RealFs.sync_dir(parent).map_err(wake)?;
        Ok(disk)
    }

    /// The last boot's lease (`uplink.json`, kept by `engine/net/uplink.rs`) as `ADDRESS/PREFIX,ROUTER`, for the
    /// VM's interface to have before the Mac's DHCP server answers: without it a container started at once after
    /// a boot had no way out for its first ~150 ms (the agent's `uplink/hint.rs`).
    fn uplink_hint(&self) -> Option<String> {
        let bytes = std::fs::read(self.config.state().join("uplink.json")).ok()?;
        let info: doze_containers_proto::guest::UplinkInfo = serde_json::from_slice(&bytes).ok()?;
        match (info.address?.to_string(), info.router?) {
            (address, std::net::IpAddr::V4(router)) if !address.contains(':') => {
                Some(format!("{address},{router}"))
            }
            _ => None,
        }
    }

    fn spawn(&self) -> Result<(), Fault> {
        for name in ["vmm.sock", "vsock.sock"] {
            let _ = std::fs::remove_file(self.path(name));
        }
        let data = self.ensure_data_disk()?;
        // The device the file system may grow into in this boot: ahead of what is used, within the Mac's room.
        match crate::disksize::grow_file(&data, self.config.disk_max_bytes) {
            Ok(Some((from, to))) => eprintln!(
                "the data disk's device: {} GiB, was {} GiB",
                to >> 30,
                from >> 30
            ),
            Ok(None) => {}
            Err(e) => eprintln!("the data disk's device could not be made larger: {e}"),
        }
        let log = File::create(self.path("vmm.log")).map_err(wake)?;
        let binary = self.config.assets.join("doze-vmm");
        let mut command = Command::new(&binary);
        command
            .arg("--run")
            .arg(&self.config.run)
            .arg("--kernel")
            .arg(self.config.assets.join("Image"))
            .arg("--initrd")
            .arg(self.config.assets.join("initramfs.cpio"))
            .arg("--data")
            .arg(data)
            .arg("--layers")
            .arg(self.config.layers())
            .args(self.record_size_and_args())
            .args(self.flush_args());
        if !self.config.net {
            command.arg("--no-net");
        } else if let Some(hint) = self.uplink_hint() {
            command.arg("--uplink").arg(hint);
        }
        // Its own process group: a Ctrl-C at the daemon's terminal, or the daemon's exit, is not the VM's.
        command
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(log);
        let mut child = command.spawn().map_err(|e| {
            wake(format!(
                "cannot start the VM helper {}: {e}",
                binary.display()
            ))
        })?;
        let mut line = String::new();
        let said = child
            .stdout
            .take()
            .map(|out| BufReader::new(out).read_line(&mut line));
        // Reaped when it ends, whenever that is; if this daemon exits first, the helper is the system's child.
        let _ = std::thread::Builder::new()
            .name("vmm-wait".into())
            .stack_size(64 * 1024)
            .spawn(move || child.wait());
        match said {
            Some(Ok(n)) if n > 0 && line.trim() == "!listening" => Ok(()),
            _ => {
                let why = std::fs::read_to_string(self.path("vmm.log")).unwrap_or_default();
                Err(wake(format!(
                    "the VM helper did not start: {}",
                    why.trim().lines().last().unwrap_or("no reason given")
                )))
            }
        }
    }
}

impl Vmm for Helper {
    fn set_full_flush(&self, on: bool) {
        self.full_flush.store(on, Ordering::Relaxed);
    }

    /// The helper keeps the request open until then; its end, or one from before that does not know the question, ends the
    /// thread.
    fn when_a_flush_fails(&self, then: Box<dyn FnOnce(String) + Send>) {
        let Ok(mut stream) = UnixStream::connect(self.path("vmm.sock")) else {
            return;
        };
        let _ = std::thread::Builder::new()
            .name("flush-failed".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let mut line = String::new();
                let asked = stream.write_all(b"{\"op\":\"flush-failed\"}\n");
                let read = asked.and_then(|()| BufReader::new(stream).read_line(&mut line));
                let answer: serde_json::Value = read
                    .ok()
                    .and_then(|_| serde_json::from_str(&line).ok())
                    .unwrap_or_default();
                if let Some(why) = answer.get("why").and_then(serde_json::Value::as_str) {
                    then(why.to_owned());
                }
            });
    }

    fn set_size(&self, size: VmSize) {
        self.next.0.store(size.memory_mb, Ordering::Relaxed);
        self.next.1.store(size.cpus, Ordering::Relaxed);
    }

    fn size(&self) -> Option<VmSize> {
        let known = VmSize {
            memory_mb: self.started.0.load(Ordering::Relaxed),
            cpus: self.started.1.load(Ordering::Relaxed),
        };
        if known.cpus > 0 {
            return Some(known);
        }
        // A VM a daemon before this one started: its note is read once.
        let noted: VmSize =
            serde_json::from_slice(&std::fs::read(self.path(SIZE_FILE)).ok()?).ok()?;
        self.note_started(noted);
        Some(noted)
    }

    fn ensure(&self) -> Result<bool, Fault> {
        std::fs::create_dir_all(&self.config.run).map_err(wake)?;
        std::fs::create_dir_all(self.config.layers()).map_err(wake)?;
        if self.alive() {
            // Taken over: the deadline a daemon before this one left is taken away before anything else. If it
            // fired already the guest is shutting down; that VM is let end and a new one started, rather than
            // connecting to one that is going (runs failed with "unexpected EOF" as it powered off).
            if self.claim()? {
                return Ok(true);
            }
            if !self.ends_within(Duration::from_secs(20)) {
                return Err(wake("the VM that was stopping did not end within 20 s"));
            }
        }
        self.spawn().map(|()| false)
    }

    fn missing_disk(&self) -> Result<Option<PathBuf>, Fault> {
        if self.alive() {
            return Ok(None);
        }
        missing(self.config.data_disk())
    }

    fn running(&self) -> bool {
        self.alive()
    }

    fn connect(&self, events: Sender<AgentEvent>) -> Result<Arc<dyn Agent>, Fault> {
        let link = AgentLink::connect(
            Road::Vsock(&self.path("vsock.sock")),
            Duration::from_secs(20),
            events,
        )?;
        Ok(link)
    }

    fn status(&self) -> Option<VmStatus> {
        if !self.alive() {
            return None;
        }
        let answer = self.admin(&serde_json::json!({"op": "status"})).ok()?;
        let number = |name: &str| {
            answer
                .get(name)
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
        };
        Some(VmStatus {
            pid: u32::try_from(number("pid")).unwrap_or(0),
            footprint_bytes: number("footprint_bytes"),
            started_ms: number("started_ms"),
            vm_footprint_bytes: number("vm_footprint_bytes"),
            vm_resident_bytes: number("vm_resident_bytes"),
            pressure: u8::try_from(number("pressure")).unwrap_or(0),
        })
    }

    fn stop(&self, grace: Duration) -> Result<(), Fault> {
        if !self.alive() {
            return Ok(());
        }
        let grace_ms = u64::try_from(grace.as_millis()).unwrap_or(3000);
        let asked = self.admin(&serde_json::json!({"op": "stop", "grace_ms": grace_ms}));
        let ended = match asked {
            Ok(_) => self.ends_within(grace + self.waits.margin),
            // It was not asked, and containers may be running: a SIGTERM asks for the same, by another way.
            Err(why) => {
                eprintln!("the VM helper could not be asked to stop ({why}): sending it a SIGTERM");
                self.signal("-TERM");
                self.ends_within(grace.max(self.waits.after_term) + self.waits.margin)
            }
        };
        if ended {
            return Ok(());
        }
        self.signal("-KILL");
        if self.ends_within(Duration::from_millis(200)) {
            return Ok(());
        }
        Err(Fault::new(
            ErrorCode::Host,
            "the VM helper could not be stopped",
        ))
    }

    fn set_deadline(&self, at_ms: Option<u64>) {
        let _ = self.admin(&serde_json::json!({"op": "deadline", "at_ms": at_ms}));
    }

    fn set_binds(
        &self,
        dirs: &BTreeMap<String, String>,
        gone: &BTreeSet<String>,
    ) -> Result<bool, Fault> {
        let request = serde_json::json!({ "op": "binds", "dirs": dirs, "gone": gone });
        let answer = self.admin(&request);
        if let Ok(answer) = &answer
            && said(answer, "ok")
        {
            return Ok(said(answer, "keeps"));
        }
        // It read so much of a request and no more, so it answers that this is none, or its end of the socket closes
        // before all is written.
        let not_read = match &answer {
            Ok(answer) => answer["error"] == "not a request",
            Err(e) => matches!(
                e.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
            ),
        };
        if not_read && request.to_string().len() >= OLD_HELPERS_LINE {
            return Err(Fault::new(
                ErrorCode::Host,
                format!(
                    "the virtual machine was started by an older engine, which can share about 40 folders and not {}: \
                     stop the engine and start it again",
                    dirs.len()
                ),
            ));
        }
        let why = answer.map_or_else(
            |e| e.to_string(),
            |answer| {
                let why = answer.get("error").and_then(serde_json::Value::as_str);
                why.unwrap_or("it does not say why").to_owned()
            },
        );
        Err(Fault::new(
            ErrorCode::Host,
            format!("the virtual machine cannot be given the folder: {why}"),
        ))
    }

    fn balloon(&self, target_mb: Option<u32>) {
        let _ = self.admin(&serde_json::json!({"op": "balloon", "target_mb": target_mb.unwrap_or_else(|| self.size().map_or(self.config.memory_mb, |s| s.memory_mb))}));
    }
}

#[cfg(test)]
mod tests;
