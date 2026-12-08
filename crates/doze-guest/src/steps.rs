//! The order of everything the child does to become a container, as data.
//!
//! [`steps`] turns a [`RunPlan`] into the list the child walks, so the order is decided (and tested) here, on any
//! system, and the Linux code is one small function per step. The rule that shapes the order: **every path of the
//! image is resolved after `pivot_root`**, when the container's root is the process's root and a hostile symlink
//! can lead nowhere else; everything that comes from the agent's side (bind sources, the generated files) is taken
//! hold of *before* the pivot, as a detached mount that needs no path afterwards.

use doze_containers_proto::{ErrorCode, Fault};
use doze_runspec::{GeneratedFile, MountSource, PlannedMount, RunPlan};

use crate::binds::{HostBind, HostBinds};
use crate::ids::inside;
use crate::mountopts::{MountOptions, mount_options};

/// One thing the child does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Make every mount private, so nothing done here reaches the agent's view.
    PrivateTree,
    /// Take hold of a bind source in the agent's view, as detached mount number `slot`.
    Grab {
        /// The number `Place` will name.
        slot: usize,
        /// What to take.
        source: BindSource,
        /// The whole tree under it, or only the top mount.
        recursive: bool,
    },
    /// Bring the loopback interface up.
    Loopback,
    /// Set the host and domain names.
    Hostname,
    /// Write the out-of-memory score adjustment.
    OomScore,
    /// `pivot_root` into the prepared root and let go of the old one.
    Pivot,
    /// Mount a kernel file system at a path of the container.
    Mount {
        /// The file system type.
        fstype: String,
        /// The device name to show in `/proc/mounts`.
        source: String,
        /// The path, relative to the root.
        at: String,
        /// Its options.
        options: MountOptions,
        /// Whether a symlink anywhere in `at` is refused (`/proc` and `/sys`).
        strict: bool,
    },
    /// Attach detached mount `slot` at a path of the container.
    Place {
        /// The number `Grab` gave it.
        slot: usize,
        /// The path, relative to the root.
        at: String,
        /// Its options.
        options: MountOptions,
        /// Whether the mount point is a file, if it has to be made.
        file: bool,
    },
    /// Make a directory, and nothing more (a volume without a name on an agent without a data disk).
    Directory(String),
    /// Create the plan's device nodes and symlinks in `/dev`.
    Devices,
    /// If the process gets a terminal: open one in the container's own `/dev/pts`, hand its controlling end to
    /// the agent, make it the process's standard streams, and bind it to `/dev/console` if the plan says so.
    Terminal,
    /// Make the working directory if the image lacks it (root's, mode 755), while the root can still be written.
    WorkingDir,
    /// Write the plan's kernel settings.
    Sysctls,
    /// Hide a path: `/dev/null` over a file, an empty read-only tmpfs over a directory.
    Mask(String),
    /// Remount a path read-only.
    ReadOnly(String),
    /// Remount the root read-only.
    RootReadOnly,
}

/// What a bind mount shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindSource {
    /// A path in the agent's view.
    Path(String),
    /// A path of the host, found in a directory the host shares with the VM. It is opened beneath the
    /// share's directory: a symlink in it that leads out of the share leads nowhere.
    Shared {
        /// The share's directory, in the agent's view.
        root: String,
        /// The path beneath it; empty for the directory itself.
        relative: String,
        /// The path on the host, for messages.
        host: String,
    },
    /// One of the generated files, in the container's `etc` directory on the agent's side.
    Generated(GeneratedFile),
    /// The agent's own binary, which is also the init a container can ask for (`doze_runspec::INIT_PATH`).
    InitBinary,
    /// A volume on the data disk, or a directory inside it.
    Volume {
        /// The volume's name, already checked by shape.
        name: String,
        /// A directory inside the volume to show in place of its root; resolved inside the volume, whatever
        /// symlinks it holds.
        subpath: Option<String>,
    },
}

/// The file name of a generated file in the agent's per-container `etc` directory.
#[must_use]
pub fn generated_name(file: GeneratedFile) -> &'static str {
    match file {
        GeneratedFile::ResolvConf => "resolv.conf",
        GeneratedFile::Hostname => "hostname",
        GeneratedFile::Hosts => "hosts",
        GeneratedFile::DozeCa => "doze-ca.crt",
        GeneratedFile::CaBundle => "ca-bundle.crt",
    }
}

fn unsupported(what: impl Into<String>) -> Fault {
    Fault::new(ErrorCode::Unsupported, what)
}

fn one_mount(
    mount: &PlannedMount,
    host: &HostBinds,
    slot: &mut usize,
    before: &mut Vec<Step>,
) -> Result<Step, Fault> {
    let at = inside(&mount.destination)?;
    let options = mount_options(&mount.options)?;
    let mut bind = |source: BindSource, file: bool, options: MountOptions| {
        let step = Step::Place {
            slot: *slot,
            at: at.clone(),
            options: options.clone(),
            file,
        };
        before.push(Step::Grab {
            slot: *slot,
            source,
            recursive: options.recursive,
        });
        *slot += 1;
        step
    };
    match &mount.source {
        MountSource::Kernel(device) => Ok(Step::Mount {
            strict: matches!(mount.fstype.as_str(), "proc" | "sysfs"),
            fstype: mount.fstype.clone(),
            source: device.clone(),
            at,
            options,
        }),
        MountSource::HostPath(path) => {
            inside(path)?;
            Ok(match host.binds.get(&mount.destination) {
                Some(HostBind::Shared {
                    root,
                    relative,
                    host,
                }) => {
                    let source = BindSource::Shared {
                        root: root.clone(),
                        relative: relative.clone(),
                        host: host.clone(),
                    };
                    bind(source, false, options)
                }
                // The agent's listening socket: a file to mount on.
                Some(HostBind::Socket { path }) => {
                    bind(BindSource::Path(path.clone()), true, options)
                }
                None => bind(BindSource::Path(path.clone()), false, options),
            })
        }
        MountSource::Generated(file) => Ok(bind(BindSource::Generated(*file), true, options)),
        MountSource::InitBinary => Ok(bind(BindSource::InitBinary, true, options)),
        // A volume without a name is a directory in the writable layer. It gets here only on an agent without
        // a data disk: one with a disk refuses the plan before the child is made (the engine names them).
        MountSource::Volume { name: None, .. } => Ok(Step::Directory(at)),
        MountSource::Volume {
            name: Some(name),
            subpath,
            ..
        } => {
            if let Some(subpath) = subpath {
                inside(&format!("/{subpath}"))?;
            }
            let source = BindSource::Volume {
                name: name.clone(),
                subpath: subpath.clone(),
            };
            Ok(bind(source, false, options))
        }
    }
}

/// The child's steps for a new container, in order.
///
/// # Errors
/// A plan that asks for what this version does not do (host devices), or one with a path or an
/// option that is not what `doze-runspec` writes.
pub fn steps(plan: &RunPlan) -> Result<Vec<Step>, Fault> {
    steps_with(plan, &HostBinds::default())
}

/// [`steps`], with where the host sources of the plan's bind mounts are (a share, the engine's socket).
///
/// # Errors
/// As [`steps`].
pub fn steps_with(plan: &RunPlan, host: &HostBinds) -> Result<Vec<Step>, Fault> {
    let mounts = &plan.mounts;
    if let Some(device) = mounts.host_devices.first() {
        return Err(unsupported(format!(
            "host devices are not built yet (device {})",
            device.host_path
        )));
    }
    let mut before = vec![Step::PrivateTree];
    let mut after = Vec::new();
    let mut slot = 0;
    for mount in &mounts.mounts {
        after.push(one_mount(mount, host, &mut slot, &mut before)?);
        if mount.destination == "/dev" && matches!(mount.source, MountSource::Kernel(_)) {
            after.push(Step::Devices);
        }
    }
    before.extend([Step::Loopback, Step::Hostname, Step::OomScore, Step::Pivot]);
    before.extend(after);
    before.extend([Step::Terminal, Step::WorkingDir]);
    if !plan.sysctls.is_empty() {
        before.push(Step::Sysctls);
    }
    for path in &mounts.masked_paths {
        before.push(Step::Mask(inside(path)?));
    }
    for path in &mounts.read_only_paths {
        before.push(Step::ReadOnly(inside(path)?));
    }
    if mounts.rootfs_read_only {
        before.push(Step::RootReadOnly);
    }
    Ok(before)
}

#[cfg(test)]
#[path = "steps_tests.rs"]
mod tests;
