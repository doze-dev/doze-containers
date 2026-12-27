//! Starting a process: its volumes, its generated files, the clone, and the wait for it to say it has started.
//! Also the two helpers the runtime's calls lean on: the device program and the freezer's wait.

use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::os::fd::{AsFd, OwnedFd};

use crate::runtime::NetCall;
use doze_containers_proto::guest::Answer;
use doze_containers_proto::{ErrorCode, Fault};
use doze_runspec::net::NetPlan;
use doze_runspec::{MountSource, RunPlan};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::time::Timespec;

use super::{LinuxRuntime, no_data_disk};
use crate::devfilter;
use crate::failure::verdict;
use crate::linux::host;
use crate::linux::reserve;
use crate::linux::stdio::{self, Wiring};
use crate::linux::stream::Stream;
use crate::plan::ChildConfig;
use crate::sys::{self, Spawn};

/// How long a freeze or thaw may take before the agent says it did not happen. The kernel finishes one in
/// well under a millisecond; this only bounds a kernel that never does.
const FREEZE_WAIT_MS: i32 = 10_000;

/// The contents of a cgroup's `cgroup.events`: at once the first time, then when the kernel signals a change
/// (`POLLPRI` on the open file, which is how kernfs announces one). `None` when the wait ran out.
pub(super) fn changed(events: &File, first: &mut bool) -> Option<String> {
    if !std::mem::take(first) {
        let mut waiting = [PollFd::new(events, PollFlags::PRI)];
        let timeout = Timespec {
            tv_sec: i64::from(FREEZE_WAIT_MS / 1000),
            tv_nsec: 0,
        };
        match poll(&mut waiting, Some(&timeout)) {
            Ok(ready) if ready > 0 => {}
            _ => return None,
        }
    }
    // Reading through this descriptor is what tells kernfs which change it has seen.
    let mut text = vec![0u8; 256];
    let read = rustix::io::pread(events, &mut text, 0).ok()?;
    Some(String::from_utf8_lossy(text.get(..read)?).into_owned())
}

/// Loads the plan's device rules as a cgroup device program and attaches it to the container's cgroup.
pub(super) fn device_filter(
    cgroup: &std::path::Path,
    rules: &[doze_runspec::DeviceRule],
) -> Result<(), Fault> {
    let refused = |e| host("installing the device filter (cgroup BPF)", e);
    let program = sys::bpf_load_device_program(&devfilter::bytes(&devfilter::program(rules)))
        .map_err(refused)?;
    let cgroup = File::open(cgroup).map_err(refused)?;
    sys::bpf_attach_device_program(cgroup.as_fd(), program.as_fd()).map_err(refused)
}

/// The refusal of a plan that mounts a volume nobody named, on an agent that has volumes.
fn unnamed_volume(destination: &str) -> Fault {
    let message = format!(
        "the plan mounts a volume at {destination} without a name: the engine names an anonymous volume \
         (volume-create with \"anonymous\": true) and puts the name in the plan"
    );
    Fault::new(ErrorCode::Invalid, message).with_exit_code(125)
}

impl LinuxRuntime {
    /// Makes ready the volumes a plan mounts, and then, on a data disk with no room, the plan's mount points
    /// (`linux::reserve`). A volume that is not there is made, as the first
    /// `docker run -v name:/path` makes it; an empty one is filled from the image if the plan says so.
    ///
    /// Every volume has a name by now. The engine names the anonymous ones (it makes each with `volume-create`
    /// and `anonymous`, and needs the name itself: Docker shows it from the moment the container is created),
    /// so a volume without a name is a plan the agent cannot keep data for, and is refused. Without a data disk
    /// there are no volumes at all, and one without a name is a directory of the writable layer, in memory
    /// like the rest of it.
    pub(super) fn volumes_of(&self, container: &str, plan: &RunPlan) -> Result<(), Fault> {
        let root = self.layout.root(container);
        for mount in &plan.mounts.mounts {
            let MountSource::Volume {
                name,
                copy_up_if_empty,
                ..
            } = &mount.source
            else {
                continue;
            };
            let (volumes, name) = match (&self.volumes, name) {
                (Some(volumes), Some(name)) => (volumes, name),
                (None, Some(_)) => return Err(no_data_disk()),
                (None, None) => continue,
                (Some(_), None) => return Err(unnamed_volume(&mount.destination)),
            };
            // A volume that cannot be made or filled is a container that could not be started: Docker's 125.
            let unstartable = |fault: Fault| fault.with_exit_code(125);
            volumes.ensure(name).map_err(unstartable)?;
            if *copy_up_if_empty {
                let filled = volumes.fill_from(name, &root, &mount.destination);
                filled.map_err(unstartable)?;
            } else {
                volumes.keep(name).map_err(unstartable)?;
            }
        }
        match self.stacks.get(container) {
            Some(stack) => reserve::mount_points(&self.layout, container, stack, plan),
            None => Ok(()),
        }
    }

    /// A running container's `/etc/hosts` and `/etc/resolv.conf` are files of the agent's, bound into it:
    /// written in place, the container reads the new content at once.
    pub(super) fn rewrite_files(
        &self,
        container: &str,
        (hosts, resolv_conf): (Option<&str>, Option<&str>),
    ) -> Result<(), Fault> {
        for (name, content) in [("hosts", hosts), ("resolv.conf", resolv_conf)] {
            if let Some(content) = content {
                let path = self.layout.container(container).join("etc").join(name);
                fs::write(&path, content)
                    .map_err(|e| host(format!("writing {}", path.display()), e))?;
            }
        }
        Ok(())
    }

    pub(super) fn write_etc(&self, container: &str, plan: &RunPlan) -> Result<String, Fault> {
        let etc = self.layout.container(container).join("etc");
        let files = [
            ("hosts", &plan.files.hosts),
            ("hostname", &plan.files.hostname),
            ("resolv.conf", &plan.files.resolv_conf),
        ];
        for (name, content) in files {
            let path = etc.join(name);
            fs::write(&path, content)
                .map_err(|e| host(format!("writing {}", path.display()), e))?;
        }
        if !plan.files.ca.is_empty() {
            let own = self
                .layout
                .root(container)
                .join(doze_runspec::trust::BUNDLE_FILE.trim_start_matches('/'));
            let files = [
                ("doze-ca.crt", plan.files.ca.clone()),
                (
                    "ca-bundle.crt",
                    bundle(fs::read_to_string(own).unwrap_or_default(), &plan.files.ca),
                ),
            ];
            for (name, content) in files {
                let path = etc.join(name);
                fs::write(&path, content)
                    .map_err(|e| host(format!("writing {}", path.display()), e))?;
            }
        }
        Ok(etc.display().to_string())
    }

    /// Clones a child into `cgroup` (and `namespaces`), hands it `config`, and waits until it has either started
    /// the program or said why not.
    pub(super) fn launch(
        &mut self,
        namespaces: u64,
        cgroup: &std::path::Path,
        config: &ChildConfig,
        (container, ticket): (&str, &str),
        net: Option<&NetPlan>,
    ) -> Result<u32, Fault> {
        let spawn_error =
            |what: &str, e: std::io::Error| host(format!("starting the process: {what}"), e);
        let wiring = if config.plan.process.tty {
            stdio::terminal()
        } else {
            stdio::pipes(config.plan.process.open_stdin)
        };
        let mut wiring: Wiring = wiring.map_err(|e| spawn_error("standard streams", e))?;
        let pipe = || rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC);
        let (config_read, config_write) = pipe().map_err(|e| spawn_error("pipe", e.into()))?;
        let (report_read, report_write) = pipe().map_err(|e| spawn_error("pipe", e.into()))?;
        let json = serde_json::to_vec(config)
            .map_err(|e| Fault::new(ErrorCode::Internal, e.to_string()))?;
        let cgroup_dir = File::open(cgroup).map_err(|e| spawn_error("opening the cgroup", e))?;
        crate::linux::trace::stage("stdio, pipes, config");

        // The child's descriptors 0 to 5 are put in place from copies numbered above them: the three standard
        // streams, the configuration, the report, and the terminal handover.
        let above = |fd: &OwnedFd| rustix::io::fcntl_dupfd_cloexec(fd, 10);
        let mut fds = wiring.child_above(10).map_err(|e| spawn_error("dup", e))?;
        fds.insert(
            3,
            above(&config_read).map_err(|e| spawn_error("dup", e.into()))?,
        );
        fds.insert(
            4,
            above(&report_write).map_err(|e| spawn_error("dup", e.into()))?,
        );
        let borrowed: Vec<_> = fds.iter().map(AsFd::as_fd).collect();
        let request = Spawn {
            namespaces,
            cgroup: cgroup_dir.as_fd(),
            exe: &self.exe,
            args: &[c"doze-guest", c"--child"],
            fds: &borrowed,
        };
        let pid = sys::spawn(&request).map_err(|e| spawn_error("clone3", e))?;
        crate::linux::trace::stage("clone3");
        let _ = self.wake.send(());
        drop((fds, config_read, report_write, cgroup_dir));
        // The child waits for its configuration. Until it gets it, its network namespace is ours to fill:
        // the program never runs without its interfaces, addresses, routes and DNS server.
        if let Some(plan) = net
            && let Err(fault) = self.net.attach(container, pid, plan)
        {
            let _ = sys::kill(pid, 9);
            self.net.ended(container);
            return Err(fault);
        }

        crate::linux::trace::stage("network");
        // A child that dies early closes its end; the write then fails and the report says why, or is empty.
        let _ = File::from(config_write).write_all(&json);
        wiring.settle();
        let (tty, container) = (config.plan.process.tty, container.to_owned());
        let stream = Stream::start(&self.registry, ticket, &container, tty, wiring.into_ends());
        crate::linux::trace::stage("config sent, output streams");
        let mut report = Vec::new();
        let _ = File::from(report_read).read_to_end(&mut report);
        crate::linux::trace::stage("the child's setup to its report");
        if let Err(fault) = verdict(&report) {
            // The output threads end with the child; nobody will ever attach.
            stream.forget();
            // A network this launch attached is let go of, and nothing else would: an exit is only cleaned up
            // after for a process that started. Left held, the namespace and its interface would stay on the
            // bridge with an address the engine has already given back. An exec comes this way too, with no
            // network of its own: the one it failed in belongs to a container that is running, and stays.
            if net.is_some() {
                self.net.ended(&container);
            }
            return Err(fault);
        }
        self.streams.insert(ticket.to_owned(), stream);
        self.tickets.insert(pid, ticket.to_owned());
        Ok(pid)
    }

    /// Everything about networks, handed to [`crate::linux::net::Net`].
    pub(super) fn net_call(&mut self, call: NetCall<'_>) -> Result<Answer, Fault> {
        const DONE: Answer = Answer::Done {};
        match call {
            NetCall::Uplink => Ok(self.net.uplink_answer()),
            NetCall::Create(spec) => self.net.create(spec).map(|()| DONE),
            NetCall::Remove(spec) => self.net.remove(spec).map(|()| DONE),
            NetCall::Connect {
                container,
                interface,
                routes,
                files,
                ..
            } => {
                self.net.connect(container, interface, routes)?;
                self.rewrite_files(container, files).map(|()| DONE)
            }
            NetCall::Disconnect {
                container,
                interface,
                routes,
                files,
                ..
            } => {
                self.net.disconnect(container, interface, routes)?;
                self.rewrite_files(container, files).map(|()| DONE)
            }
            NetCall::Dns { container, view } => {
                self.net.dns_replace(container, view).map(|()| DONE)
            }
            NetCall::Firewall(policy) => self.net.firewall(policy).map(|()| DONE),
            NetCall::Dial {
                container,
                port,
                address,
                stdio,
                carries,
                ..
            } => {
                if self
                    .registry
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .contains_key(&stdio.0)
                {
                    return Err(Fault::new(
                        ErrorCode::Conflict,
                        "the stream ticket is in use",
                    ));
                }
                self.net
                    .dial(container, (address, port), stdio, carries)
                    .map(|()| DONE)
            }
        }
    }

    /// The cgroup an `exec` is cloned into: where the container's first process is now, as runc does it. A
    /// container may move itself into a cgroup of its own making and enable controllers for its children in
    /// its own cgroup (BuildKit does: `/init`, `+pids`); cgroup v2 then refuses a process in the container's
    /// cgroup ("no internal processes": `clone3` says EBUSY), and the first process's cgroup is a leaf that
    /// takes one. A cgroup that is not under the container's own (it cannot be, from inside its cgroup
    /// namespace, but the agent does not take that on trust) or that is gone gives the container's own.
    pub(super) fn exec_cgroup(&self, container: &str, init: u32) -> std::path::PathBuf {
        let own = self.layout.cgroup(container);
        let text = fs::read_to_string(format!("/proc/{init}/cgroup")).unwrap_or_default();
        let place = text
            .lines()
            .find_map(|line| line.strip_prefix("0::"))
            .unwrap_or_default();
        let root = std::path::Path::new("/sys/fs/cgroup");
        let at = root.join(place.trim_start_matches('/'));
        let inside = at.starts_with(&own) && !place.split('/').any(|part| part == "..");
        if inside && at.join("cgroup.procs").exists() {
            at
        } else {
            own
        }
    }
}

/// The system bundle a container that trusts the doze root sees: the image's own roots, then the root, each block
/// on lines of its own. An image with no bundle gets the root alone.
fn bundle(own: String, root: &str) -> String {
    let mut out = own;
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(root);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod bundle_tests {
    use super::bundle;

    #[test]
    fn the_root_follows_the_images_own_roots() {
        assert_eq!(bundle(String::new(), "R"), "R\n");
        assert_eq!(bundle("A".into(), "R\n"), "A\nR\n");
        assert_eq!(bundle("A\n".into(), "R"), "A\nR\n");
    }
}
