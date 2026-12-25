//! Becoming a container: the child walks the plan's [`Step`]s (a new container), or joins a running one.

use std::fs::{self, File};
use std::io::Write as _;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::fs::{Mode, OFlags, ResolveFlags, makedev, mknodat, openat2, symlinkat};
use rustix::io::Errno;
use rustix::mount::{MountPropagationFlags, UnmountFlags, mount_change, unmount};
use rustix::process::{chdir, pivot_root};
use rustix::thread::{LinkNameSpaceType, move_into_link_name_space};

use crate::failure::ChildError;
use crate::ids::{inside, split_last};
use crate::linux::boot::loopback_up;
use crate::linux::stdio::open_terminal;
use crate::linux::tree::{
    attach, ensure, failed, grab, grab_fd, is_dir, new_mount, refused, resolve, set_options, shared,
};
use crate::mountopts::{ATTR_RDONLY, MountOptions};
use crate::plan::ChildConfig;
use crate::steps::{BindSource, Step, generated_name, steps_with};
use crate::sys::{self, AttrChange};

/// What the child holds while it walks the steps.
struct Walk<'a> {
    config: &'a ChildConfig,
    /// The prepared root and the directory of generated files, in the agent's view.
    root_path: &'a str,
    etc_path: &'a str,
    agent_path: &'a str,
    volumes_path: &'a str,
    /// Detached mounts taken before the pivot, by slot.
    slots: Vec<Option<OwnedFd>>,
    /// The socket a terminal's controlling end goes back to the agent over.
    handover: &'a OwnedFd,
    /// The container's root, once it is the process's root.
    root: Option<OwnedFd>,
}

type Done = Result<(), ChildError>;

impl Walk<'_> {
    fn root(&self) -> Result<&OwnedFd, ChildError> {
        self.root
            .as_ref()
            .ok_or_else(|| ChildError::other("mounts", "a step ran before the pivot"))
    }

    fn step(&mut self, step: &Step) -> Done {
        match step {
            Step::PrivateTree => mount_change(
                "/",
                MountPropagationFlags::REC | MountPropagationFlags::PRIVATE,
            )
            .map_err(|e| refused("making the mount tree private", e)),
            Step::Grab {
                slot,
                source,
                recursive,
            } => self.grab(*slot, source, *recursive),
            Step::Loopback => loopback_up().map_err(|e| failed("bringing loopback up", &e)),
            Step::Hostname => self.names(),
            Step::OomScore => self.oom_score(),
            Step::Pivot => self.pivot(),
            Step::Mount {
                fstype,
                source,
                at,
                options,
                strict,
            } => {
                let what = format!("mounting {fstype} at /{at}");
                let place = ensure(self.root()?.as_fd(), at, false, *strict)
                    .map_err(|e| refused(&what, e))?;
                let mount = new_mount(fstype, source, options).map_err(|e| refused(&what, e))?;
                attach(mount, place).map_err(|e| refused(&what, e))
            }
            Step::Place {
                slot,
                at,
                options,
                file,
            } => self.place(*slot, at, options, *file),
            Step::Directory(at) => ensure(self.root()?.as_fd(), at, false, false)
                .map(drop)
                .map_err(|e| refused(format!("making /{at}"), e)),
            Step::Devices => self.devices(),
            Step::Terminal if self.config.plan.process.tty => terminal(
                self.root()?.as_fd(),
                self.handover,
                self.config.plan.mounts.console,
            ),
            Step::Terminal => Ok(()),
            Step::WorkingDir => {
                let cwd = self.config.plan.process.working_dir.as_str();
                let relative =
                    inside(cwd).map_err(|f| ChildError::other("working directory", f.message))?;
                ensure(self.root()?.as_fd(), &relative, false, false)
                    .map(drop)
                    .map_err(|e| refused(format!("making the working directory {cwd}"), e))
            }
            Step::Sysctls => self.sysctls(),
            Step::Mask(at) => self.mask(at),
            Step::ReadOnly(at) => self.read_only(at),
            Step::RootReadOnly => {
                let change = AttrChange {
                    set: ATTR_RDONLY,
                    ..AttrChange::default()
                };
                sys::mount_setattr(self.root()?.as_fd(), change)
                    .map_err(|e| failed("making the root read-only", &e))
            }
        }
    }

    fn grab(&mut self, slot: usize, source: &BindSource, recursive: bool) -> Done {
        let tree = match source {
            BindSource::Path(path) => {
                grab(path, recursive).map_err(|e| refused(format!("bind source {path}"), e))
            }
            BindSource::Shared {
                root,
                relative,
                host,
            } => shared(root, relative, host, recursive),
            BindSource::Generated(file) => {
                let path = format!("{}/{}", self.etc_path, generated_name(*file));
                grab(&path, recursive).map_err(|e| refused(format!("bind source {path}"), e))
            }
            BindSource::InitBinary => {
                grab(self.agent_path, recursive).map_err(|e| refused("binding the init binary", e))
            }
            BindSource::Volume { name, subpath } => {
                self.volume(name, subpath.as_deref(), recursive)
            }
        }?;
        if self.slots.len() <= slot {
            self.slots.resize_with(slot + 1, || None);
        }
        if let Some(place) = self.slots.get_mut(slot) {
            *place = Some(tree);
        }
        Ok(())
    }

    /// A volume's content, or a directory inside it. The directory is found inside the volume whatever
    /// symlinks the volume holds: a link that points out of it leads nowhere.
    fn volume(
        &self,
        name: &str,
        subpath: Option<&str>,
        recursive: bool,
    ) -> Result<OwnedFd, ChildError> {
        let what = format!("mounting the volume {name}");
        let data = format!("{}/{name}/_data", self.volumes_path);
        let Some(subpath) = subpath else {
            return grab(&data, recursive).map_err(|e| refused(&what, e));
        };
        let top = File::open(&data).map_err(|e| failed(&what, &e))?;
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let inside = openat2(&top, subpath, flags, Mode::empty(), ResolveFlags::IN_ROOT)
            .map_err(|e| refused(format!("{what}: its subpath {subpath:?}"), e))?;
        grab_fd(inside.as_fd(), recursive).map_err(|e| refused(&what, e))
    }

    fn names(&self) -> Done {
        let spec = &self.config.plan.process;
        rustix::system::sethostname(spec.hostname.as_bytes())
            .map_err(|e| refused("setting the host name", e))?;
        if !spec.domainname.is_empty() {
            rustix::system::setdomainname(spec.domainname.as_bytes())
                .map_err(|e| refused("setting the domain name", e))?;
        }
        Ok(())
    }

    fn oom_score(&self) -> Done {
        let score = self.config.plan.process.oom_score_adj;
        if score == 0 {
            return Ok(());
        }
        fs::write("/proc/self/oom_score_adj", score.to_string())
            .map_err(|e| failed("setting oom_score_adj", &e))
    }

    /// `pivot_root(".", ".")` stacks the old root on the new one at `/`; unmounting `.` then takes the old root
    /// away, with every mount of the agent's that came along in the copy of its mount namespace.
    fn pivot(&mut self) -> Done {
        chdir(self.root_path).map_err(|e| refused("chdir to the root", e))?;
        pivot_root(".", ".").map_err(|e| refused("pivot_root", e))?;
        unmount(".", UnmountFlags::DETACH).map_err(|e| refused("unmounting the old root", e))?;
        chdir("/").map_err(|e| refused("chdir to /", e))?;
        let root = File::open("/").map_err(|e| failed("opening the new root", &e))?;
        self.root = Some(root.into());
        Ok(())
    }

    fn place(&mut self, slot: usize, at: &str, options: &MountOptions, file: bool) -> Done {
        let what = format!("mounting a bind at /{at}");
        let tree = self.slots.get_mut(slot).and_then(Option::take);
        let tree = tree.ok_or_else(|| ChildError::other(&what, "its source was never taken"))?;
        set_options(tree.as_fd(), options).map_err(|e| failed(&what, &e))?;
        // The mount point is made as what the source is: a file (or a device node) goes over a file.
        let file = file || !is_dir(tree.as_fd()).map_err(|e| refused(&what, e))?;
        let place = ensure(self.root()?.as_fd(), at, file, false).map_err(|e| refused(&what, e))?;
        // The kernel's word for one over the other is "invalid argument". Met when a folder is replaced by a file
        // on the host, and the container has the folder it was given before.
        if is_dir(place.as_fd()).map_err(|e| refused(&what, e))? == file {
            let (bound, there) = if file {
                ("file", "folder")
            } else {
                ("folder", "file")
            };
            let text = format!(
                "what is bound is a {bound} and the container has a {there} there; make the container again if that changed"
            );
            return Err(ChildError::other(&what, text));
        }
        attach(tree, place).map_err(|e| refused(&what, e))
    }

    fn devices(&mut self) -> Done {
        let plan = &self.config.plan.mounts;
        let root = self.root()?.as_fd();
        for node in &plan.devices {
            let relative =
                inside(&node.path).map_err(|f| ChildError::other("device nodes", f.message))?;
            let (parent, leaf) = split_last(&relative);
            let what = format!("making the device {}", node.path);
            let dir = ensure(root, parent, false, false).map_err(|e| refused(&what, e))?;
            let mode = Mode::from_raw_mode(node.mode & 0o7777);
            let device = makedev(node.major, node.minor);
            match mknodat(
                &dir,
                leaf,
                rustix::fs::FileType::CharacterDevice,
                mode,
                device,
            ) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(e) => return Err(refused(&what, e)),
            }
        }
        for (link, target) in &plan.dev_symlinks {
            let relative =
                inside(link).map_err(|f| ChildError::other("device links", f.message))?;
            let (parent, leaf) = split_last(&relative);
            let what = format!("making the link {link}");
            let dir = ensure(root, parent, false, false).map_err(|e| refused(&what, e))?;
            match symlinkat(target.as_str(), &dir, leaf) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(e) => return Err(refused(&what, e)),
            }
        }
        Ok(())
    }

    fn sysctls(&self) -> Done {
        let root = self.root()?.as_fd();
        for (name, value) in &self.config.plan.sysctls {
            let what = format!("setting sysctl {name}");
            let path = doze_runspec::sysctl_path(name);
            let relative = inside(&path).map_err(|f| ChildError::other(&what, f.message))?;
            let how = ResolveFlags::IN_ROOT | ResolveFlags::NO_SYMLINKS;
            let file = openat2(
                root,
                relative.as_str(),
                OFlags::WRONLY | OFlags::CLOEXEC,
                Mode::empty(),
                how,
            )
            .map_err(|e| refused(&what, e))?;
            File::from(file)
                .write_all(value.as_bytes())
                .map_err(|e| failed(&what, &e))?;
        }
        Ok(())
    }

    /// `/dev/null` over a file, an empty read-only tmpfs over a directory; a path that is not there needs no mask.
    fn mask(&self, at: &str) -> Done {
        let what = format!("masking /{at}");
        let root = self.root()?.as_fd();
        let place = match resolve(root, at, false) {
            Err(Errno::NOENT | Errno::NOTDIR) => return Ok(()),
            other => other.map_err(|e| refused(&what, e))?,
        };
        let cover = if is_dir(place.as_fd()).map_err(|e| refused(&what, e))? {
            let options = MountOptions {
                attrs: ATTR_RDONLY,
                ..MountOptions::default()
            };
            new_mount("tmpfs", "tmpfs", &options)
        } else {
            resolve(root, "dev/null", false).and_then(|null| grab_fd(null.as_fd(), false))
        };
        attach(cover.map_err(|e| refused(&what, e))?, place).map_err(|e| refused(&what, e))
    }

    fn read_only(&self, at: &str) -> Done {
        let what = format!("making /{at} read-only");
        let place = match resolve(self.root()?.as_fd(), at, false) {
            Err(Errno::NOENT | Errno::NOTDIR) => return Ok(()),
            other => other.map_err(|e| refused(&what, e))?,
        };
        let copy = grab_fd(place.as_fd(), true).map_err(|e| refused(&what, e))?;
        let change = AttrChange {
            set: ATTR_RDONLY,
            recursive: true,
            ..AttrChange::default()
        };
        sys::mount_setattr(copy.as_fd(), change).map_err(|e| failed(&what, &e))?;
        attach(copy, place).map_err(|e| refused(&what, e))
    }
}

/// Makes this process the first process of a new container: every step of the plan, in order. Returns the
/// container's root.
///
/// `paths` are, in the agent's view: the prepared root, the directory of generated files, the agent's binary,
/// and the directory of volumes.
pub(crate) fn new_container(
    config: &ChildConfig,
    paths: [&String; 4],
    handover: &OwnedFd,
) -> Result<OwnedFd, ChildError> {
    let plan = steps_with(&config.plan, &config.host)
        .map_err(|fault| ChildError::other("plan", fault.message))?;
    let [root_path, etc_path, agent_path, volumes_path] = paths;
    let mut walk = Walk {
        config,
        root_path,
        etc_path,
        agent_path,
        volumes_path,
        slots: Vec::new(),
        handover,
        root: None,
    };
    for step in &plan {
        walk.step(step)?;
    }
    let root = walk.root.take();
    root.ok_or_else(|| ChildError::other("plan", "it has no pivot"))
}

/// Gives this process a terminal from the container's own `/dev/pts`: its controlling end goes to the agent,
/// its far end becomes the three standard streams and the controlling terminal, and (for a new container whose
/// plan says so) `/dev/console`.
pub(crate) fn terminal(root: BorrowedFd<'_>, handover: &OwnedFd, console: bool) -> Done {
    let what = "opening a terminal";
    let pts = resolve(root, "dev/pts", true).map_err(|e| refused(what, e))?;
    let far = open_terminal(pts.as_fd(), handover).map_err(|e| failed(what, &e))?;
    rustix::stdio::dup2_stdin(&far).map_err(|e| refused(what, e))?;
    rustix::stdio::dup2_stdout(&far).map_err(|e| refused(what, e))?;
    rustix::stdio::dup2_stderr(&far).map_err(|e| refused(what, e))?;
    rustix::process::ioctl_tiocsctty(&far)
        .map_err(|e| refused("taking the controlling terminal", e))?;
    if console {
        let place = ensure(root, "dev/console", true, false)
            .map_err(|e| refused("making /dev/console", e))?;
        let node = grab_fd(far.as_fd(), false)
            .map_err(|e| refused("binding the terminal to /dev/console", e))?;
        attach(node, place).map_err(|e| refused("binding the terminal to /dev/console", e))?;
    }
    Ok(())
}

/// Moves this process into the namespaces of a running container's first process. The process-id namespace only
/// takes effect for children, so the caller forks next.
pub(crate) fn join(pid: u32) -> Result<(), ChildError> {
    let spaces = [
        ("cgroup", LinkNameSpaceType::ControlGroup),
        ("ipc", LinkNameSpaceType::InterProcessCommunication),
        ("uts", LinkNameSpaceType::HostNameAndNISDomainName),
        ("net", LinkNameSpaceType::Network),
        ("pid", LinkNameSpaceType::ProcessID),
        ("mnt", LinkNameSpaceType::Mount),
    ];
    // Open them all first: after joining the mount namespace, /proc is the container's.
    let mut open = Vec::with_capacity(spaces.len());
    for (name, kind) in spaces {
        let path = format!("/proc/{pid}/ns/{name}");
        let file = File::open(&path).map_err(|e| failed(format!("opening {path}"), &e))?;
        open.push((name, kind, file));
    }
    for (name, kind, file) in open {
        move_into_link_name_space(file.as_fd(), Some(kind))
            .map_err(|e| refused(format!("joining the {name} namespace"), e))?;
    }
    chdir("/").map_err(|e| refused("chdir to /", e))
}

/// Joins the network namespace of process `pid` (a container that shares another's network), and nothing else.
pub(crate) fn join_net(pid: u32) -> Result<(), ChildError> {
    let path = format!("/proc/{pid}/ns/net");
    let file = File::open(&path).map_err(|e| failed(format!("opening {path}"), &e))?;
    move_into_link_name_space(file.as_fd(), Some(LinkNameSpaceType::Network))
        .map_err(|e| refused("joining the network namespace", e))
}
