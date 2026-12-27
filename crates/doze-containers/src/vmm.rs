//! The VM, as the engine sees it: a helper process (`vmm/vmm.swift`) that owns the Virtualization.framework
//! machine, found by the sockets and the lock in the run directory, and outliving this daemon.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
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
    /// What the VM's bind device shows from now on: a name in the device for each host directory.
    ///
    /// # Errors
    /// The helper could not change the device.
    fn set_binds(&self, dirs: &std::collections::BTreeMap<String, String>) -> Result<(), Fault> {
        let _ = dirs;
        Ok(())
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
    waits: Waits,
}

/// How long the helper is waited for, beside the time a stop gives the guest.
#[derive(Debug, Clone, Copy)]
struct Waits {
    /// After the guest's time is up: the helper then stops the VM hard, which takes it a moment.
    margin: Duration,
    /// After a SIGTERM: the helper gives the guest 10 s for one.
    after_term: Duration,
    /// For the answer that takes away the deadline of a VM that is taken over.
    claim: Duration,
}

const WAITS: Waits = Waits {
    margin: Duration::from_secs(5),
    after_term: Duration::from_secs(10),
    claim: Duration::from_secs(10),
};

/// Where the size a VM was started with is noted, in the run directory: gone with the VM at a restart of the
/// machine, and read by a daemon that takes a running VM over.
const SIZE_FILE: &str = "vm-size.json";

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

    fn flushing(&self) -> bool {
        let status = self.admin(&serde_json::json!({"op": "status"}));
        status.is_ok_and(|s| s.get("flushing").and_then(serde_json::Value::as_bool) == Some(true))
    }

    /// Takes away the deadline of the VM that is up: `false` if it is stopping already, or gone. One whose helper does not
    /// answer keeps its deadline and would stop under the containers started in it, so it is asked again for a while and
    /// then not used.
    fn claim(&self) -> Result<bool, Fault> {
        let until = Instant::now() + self.waits.claim;
        loop {
            match self.admin(&serde_json::json!({"op": "deadline", "at_ms": null})) {
                Ok(answer) => {
                    let stopping = answer.get("stopping").and_then(serde_json::Value::as_bool);
                    return Ok(stopping != Some(true));
                }
                Err(_) if !self.alive() => return Ok(false),
                Err(why) if Instant::now() > until => {
                    return Err(wake(format!(
                        "the VM that is running does not answer ({why}), so the deadline it was left with could not be \
                         taken away. Stop the engine and start it again"
                    )));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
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
            .args(self.record_size_and_args());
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

    fn set_binds(&self, dirs: &std::collections::BTreeMap<String, String>) -> Result<(), Fault> {
        match self.admin(&serde_json::json!({ "op": "binds", "dirs": dirs })) {
            Ok(answer) if answer.get("ok").and_then(serde_json::Value::as_bool) == Some(true) => {
                Ok(())
            }
            Ok(_) => Err(Fault::new(
                ErrorCode::Host,
                "the VM has no device for bind mounts",
            )),
            Err(e) => Err(Fault::new(
                ErrorCode::Host,
                format!("the VM helper did not take the bind directories: {e}"),
            )),
        }
    }

    fn balloon(&self, target_mb: Option<u32>) {
        let _ = self.admin(&serde_json::json!({"op": "balloon", "target_mb": target_mb.unwrap_or_else(|| self.size().map_or(self.config.memory_mb, |s| s.memory_mb))}));
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// A helper as this process sees one: the lock is held while a child process lives (its pid is in it), and the admin
    /// socket gives `answer`s, `None` for no socket at all. How the child ended.
    fn stand_in(
        name: &str,
        script: &str,
        answer: Option<fn(&str, Instant) -> &'static str>,
    ) -> (Helper, std::thread::JoinHandle<std::process::ExitStatus>) {
        let top = std::env::temp_dir().join(format!("dzv-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(&top).unwrap();
        let mut helper = Helper::new(&Config::new(&top.join("data"), &top, &top));
        helper.waits = Waits {
            margin: Duration::from_millis(300),
            after_term: Duration::from_millis(300),
            claim: Duration::from_millis(900),
        };
        let mut child = Command::new("/bin/sh")
            .args(["-c", script])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // Its traps are set once it has said so.
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut String::new())
            .unwrap();
        let mut lock = File::create(top.join("vmm.lock")).unwrap();
        lock.lock().unwrap();
        writeln!(lock, "{}", child.id()).unwrap();
        if let Some(answer) = answer {
            let admin = std::os::unix::net::UnixListener::bind(top.join("vmm.sock")).unwrap();
            let from = Instant::now();
            std::thread::spawn(move || {
                for client in admin.incoming() {
                    let mut client = client.unwrap();
                    let mut line = String::new();
                    BufReader::new(client.try_clone().unwrap())
                        .read_line(&mut line)
                        .unwrap();
                    let _ = client.write_all(answer(&line, from).as_bytes());
                }
            });
        }
        let ended = std::thread::spawn(move || {
            let status = child.wait().unwrap();
            drop(lock);
            status
        });
        (helper, ended)
    }

    const PATIENT: &str = "trap 'exit 0' TERM; echo up; while :; do sleep 0.02; done";

    /// The guest was still writing its files to the disk when the time for a stop was up, and the helper was killed.
    #[test]
    fn a_helper_whose_guest_still_flushes_is_waited_for() {
        fn busy(line: &str, _: Instant) -> &'static str {
            if line.contains("status") {
                "{\"ok\":true,\"state\":\"stopping\",\"flushing\":true}\n"
            } else {
                "{\"ok\":true}\n"
            }
        }
        let (helper, ended) = stand_in("flush", "echo up; sleep 2", Some(busy));
        helper.stop(Duration::from_millis(50)).unwrap();
        let status = ended.join().unwrap();
        assert!(status.success(), "ended by itself: {status}");
    }

    /// The helper's own half: the wait goes on while the disk's image is written to, and ends 5 s after the last write.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_helper_waits_while_the_disk_is_written_to() {
        let top = std::env::temp_dir().join(format!("dzv-lastflush-{}", std::process::id()));
        std::fs::create_dir_all(&top).unwrap();
        let main = r#"
import Foundation
let image = CommandLine.arguments[1]
func write() { usleep(2000); try! Data([1]).write(to: URL(fileURLWithPath: image)) }
write()
var wait = FlushWait(image: image)
for _ in 0..<200 { write(); guard wait.goesOn(after: 250) else { exit(1) } }
for _ in 0..<19 { guard wait.goesOn(after: 250) else { exit(2) } }
if wait.goesOn(after: 250) { exit(3) }
var endless = FlushWait(image: image)
write()
if endless.goesOn(after: FlushWait.longestMs) { exit(4) }
"#;
        std::fs::write(top.join("main.swift"), main).unwrap();
        let built = Command::new("xcrun")
            .args(["swiftc", "-swift-version", "5", "-o"])
            .arg(top.join("run"))
            .arg(top.join("main.swift"))
            .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vmm/lastflush.swift"))
            .status()
            .unwrap();
        assert!(built.success());
        let ran = Command::new(top.join("run"))
            .arg(top.join("image"))
            .status()
            .unwrap();
        std::fs::remove_dir_all(&top).unwrap();
        assert!(ran.success(), "{ran}");
    }

    /// What a guest's flush is on the Mac is one word in the helper, and nothing but a power cut shows a wrong one.
    #[test]
    fn a_guests_flush_reaches_the_medium_unless_it_is_measured_without() {
        let helper = include_str!("../vmm/vmm.swift");
        let chosen = "getenv(\"DOZE_VMM_PLAIN_FSYNC\") == nil ? .full : .fsync";
        assert!(helper.contains(chosen));
        assert_eq!(helper.matches("synchronizationMode:").count(), 1);
        assert!(helper.contains("synchronizationMode: sync)"));
    }

    /// One that does not flush gets the time it always had.
    #[test]
    fn a_helper_that_neither_ends_nor_flushes_is_killed() {
        let (helper, ended) = stand_in(
            "hung",
            "echo up; exec sleep 30",
            Some(|_, _| "{\"ok\":true}\n"),
        );
        let from = Instant::now();
        helper.stop(Duration::from_millis(50)).unwrap();
        assert!(!ended.join().unwrap().success());
        assert!(from.elapsed() < Duration::from_secs(10));
    }

    /// A stop request that did not get through (a full descriptor table, a socket somebody removed) was followed by
    /// SIGKILL at once, with containers running.
    #[test]
    fn a_stop_that_cannot_be_asked_is_a_sigterm_first() {
        let (helper, ended) = stand_in("deaf", PATIENT, None);
        helper.stop(Duration::from_millis(50)).unwrap();
        let status = ended.join().unwrap();
        assert!(status.success(), "ended by its own handler: {status}");
        let deaf = "trap '' TERM; echo up; while :; do sleep 0.02; done";
        let (helper, ended) = stand_in("deafer", deaf, None);
        helper.stop(Duration::from_millis(50)).unwrap();
        assert!(!ended.join().unwrap().success(), "and SIGKILL after");
    }

    /// The deadline the daemon before left was not taken away, and the VM was used all the same: it stopped under the
    /// containers that had just started.
    #[test]
    fn a_vm_whose_deadline_stays_is_not_taken_over() {
        let (helper, ended) = stand_in("late", PATIENT, None);
        let why = helper.ensure().unwrap_err();
        assert!(why.message.contains("deadline"), "{why:?}");
        helper.stop(Duration::ZERO).unwrap();
        ended.join().unwrap();
        // One that answers a moment later is.
        fn soon(_: &str, from: Instant) -> &'static str {
            if from.elapsed() < Duration::from_millis(200) {
                ""
            } else {
                "{\"ok\":true,\"stopping\":false}\n"
            }
        }
        let (helper, ended) = stand_in("soon", PATIENT, Some(soon));
        assert_eq!(helper.ensure(), Ok(true));
        let pid = std::fs::read_to_string(helper.path("vmm.lock")).unwrap();
        Command::new("/bin/kill").arg(pid.trim()).status().unwrap();
        ended.join().unwrap();
    }

    /// Only a name that is not there makes a new disk. Anything else in its place may be the disk with the data: a link to
    /// a volume that is not mounted was replaced by an empty disk.
    #[test]
    fn a_disk_is_made_only_where_nothing_is() {
        let top = std::env::temp_dir().join(format!("doze-disk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(top.join("data/vm")).unwrap();
        let config = Config::new(&top.join("data"), &top.join("run"), &top);
        let disk = config.data_disk();
        let helper = Helper::new(&config);
        std::os::unix::fs::symlink("/nowhere/data.img", &disk).unwrap();
        assert_eq!(helper.missing_disk(), Ok(None));
        assert_eq!(helper.ensure_data_disk(), Ok(disk.clone()));
        assert!(std::fs::symlink_metadata(&disk).unwrap().is_symlink());
        std::fs::remove_dir_all(top.join("data/vm")).unwrap();
        std::fs::write(top.join("data/vm"), "in the way").unwrap();
        assert!(helper.missing_disk().is_err(), "a look that fails");
        std::fs::remove_file(top.join("data/vm")).unwrap();
        assert_eq!(helper.missing_disk(), Ok(Some(disk.clone())));
        helper.ensure_data_disk().unwrap();
        let made = std::fs::metadata(&disk).unwrap().len();
        std::fs::remove_dir_all(&top).unwrap();
        assert!(made > 0);
    }
}
