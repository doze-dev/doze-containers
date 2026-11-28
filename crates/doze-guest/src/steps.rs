//! The order of everything the child does to become a container, as data.
//!
//! [`steps`] turns a [`RunPlan`] into the list the child walks, so the order is decided (and tested) here, on any
//! system, and the Linux code is one small function per step. The rule that shapes the order: **every path of the
//! image is resolved after `pivot_root`**, when the container's root is the process's root and a hostile symlink
//! can lead nowhere else; everything that comes from the agent's side (bind sources, the generated files) is taken
//! hold of *before* the pivot, as a detached mount that needs no path afterwards.

use doze_containers_proto::{ErrorCode, Fault};
use doze_runspec::{GeneratedFile, MountSource, PlannedMount, RunPlan};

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
    /// Make a directory, and nothing more (an anonymous volume, which lives in the writable layer for now).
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
    /// One of the generated files, in the container's `etc` directory on the agent's side.
    Generated(GeneratedFile),
    /// The agent's own binary, which is also the init a container can ask for (`doze_runspec::INIT_PATH`).
    InitBinary,
}

/// The file name of a generated file in the agent's per-container `etc` directory.
#[must_use]
pub fn generated_name(file: GeneratedFile) -> &'static str {
    match file {
        GeneratedFile::ResolvConf => "resolv.conf",
        GeneratedFile::Hostname => "hostname",
        GeneratedFile::Hosts => "hosts",
    }
}

fn unsupported(what: impl Into<String>) -> Fault {
    Fault::new(ErrorCode::Unsupported, what)
}

fn one_mount(
    mount: &PlannedMount,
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
            Ok(bind(BindSource::Path(path.clone()), false, options))
        }
        MountSource::Generated(file) => Ok(bind(BindSource::Generated(*file), true, options)),
        MountSource::InitBinary => Ok(bind(BindSource::InitBinary, true, options)),
        MountSource::Volume { name: None, .. } => Ok(Step::Directory(at)),
        MountSource::Volume {
            name: Some(name), ..
        } => Err(unsupported(format!(
            "named volumes are not built yet (volume {name:?} at {})",
            mount.destination
        ))),
    }
}

/// The child's steps for a new container, in order.
///
/// # Errors
/// A plan that asks for what this version does not do (named volumes, host devices), or one with a path or an
/// option that is not what `doze-runspec` writes.
pub fn steps(plan: &RunPlan) -> Result<Vec<Step>, Fault> {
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
        after.push(one_mount(mount, &mut slot, &mut before)?);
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
mod tests {
    use super::*;
    use crate::plan::tests::plan_of;
    use doze_runspec::{ContainerRequest, Mount};

    /// The plan of a request for an image that declares a volume at `/data`.
    fn plan(request: &ContainerRequest) -> RunPlan {
        let mut plan = plan_of(&ContainerRequest {
            command: Some(vec!["true".into()]),
            ..request.clone()
        });
        let mut with_volume = request.clone();
        with_volume.command = Some(vec!["true".into()]);
        plan.mounts = doze_runspec::mount_plan(&with_volume, &["/data".to_owned()]).unwrap();
        plan
    }

    fn position(steps: &[Step], want: impl Fn(&Step) -> bool) -> usize {
        steps.iter().position(want).unwrap()
    }

    #[test]
    fn the_default_plan_in_order() {
        let steps = steps(&plan(&ContainerRequest::default())).unwrap();
        let names: Vec<String> = steps
            .iter()
            .map(|step| match step {
                Step::Mount { at, fstype, .. } => format!("mount {fstype} {at}"),
                Step::Place { slot, at, file, .. } => format!("place {slot} {at} file={file}"),
                Step::Grab {
                    slot,
                    source,
                    recursive,
                } => format!("grab {slot} {source:?} {recursive}"),
                Step::Mask(path) => format!("mask {path}"),
                Step::ReadOnly(path) => format!("ro {path}"),
                Step::Directory(path) => format!("dir {path}"),
                other => format!("{other:?}"),
            })
            .collect();
        let want = [
            "PrivateTree",
            "grab 0 Generated(ResolvConf) true",
            "grab 1 Generated(Hostname) true",
            "grab 2 Generated(Hosts) true",
            "Loopback",
            "Hostname",
            "OomScore",
            "Pivot",
            "mount proc proc",
            "mount sysfs sys",
            "mount tmpfs dev",
            "Devices",
            "mount devpts dev/pts",
            "mount tmpfs dev/shm",
            "mount mqueue dev/mqueue",
            "mount cgroup2 sys/fs/cgroup",
            "dir data",
            "place 0 etc/resolv.conf file=true",
            "place 1 etc/hostname file=true",
            "place 2 etc/hosts file=true",
            "Terminal",
            "WorkingDir",
            "mask proc/acpi",
        ];
        assert_eq!(&names[..want.len()], &want, "{names:#?}");
        assert_eq!(names.last().unwrap(), "ro proc/sysrq-trigger");
        assert_eq!(names.iter().filter(|n| n.starts_with("mask ")).count(), 12);
        assert_eq!(names.iter().filter(|n| n.starts_with("ro ")).count(), 5);
    }

    #[test]
    fn nothing_of_the_image_is_touched_before_the_pivot() {
        let request = ContainerRequest {
            read_only_rootfs: true,
            sysctls: [("net.ipv4.ip_forward".to_owned(), "1".to_owned())].into(),
            mounts: vec![Mount::Bind {
                source: "/srv/code".into(),
                target: "/app".into(),
                read_only: true,
                propagation: None,
            }],
            ..Default::default()
        };
        let steps = steps(&plan(&request)).unwrap();
        let pivot = position(&steps, |s| *s == Step::Pivot);
        for (at, step) in steps.iter().enumerate() {
            let agent_side = matches!(
                step,
                Step::PrivateTree
                    | Step::Grab { .. }
                    | Step::Loopback
                    | Step::Hostname
                    | Step::OomScore
            );
            assert_eq!(agent_side, at < pivot, "{step:?} at {at}, pivot at {pivot}");
        }
        // The masks come after every mount (a mount over a masked path would undo it), the read-only root last.
        let last_mount = steps
            .iter()
            .rposition(|s| matches!(s, Step::Mount { .. } | Step::Place { .. }))
            .unwrap();
        assert_eq!(
            steps[last_mount + 1],
            Step::Terminal,
            "the terminal comes from the container's own devpts"
        );
        let sysctl = position(&steps, |s| *s == Step::Sysctls);
        let first_mask = position(&steps, |s| matches!(s, Step::Mask(_)));
        let first_ro = position(&steps, |s| matches!(s, Step::ReadOnly(_)));
        assert!(last_mount < sysctl && sysctl < first_mask && first_mask < first_ro);
        assert_eq!(steps.last().unwrap(), &Step::RootReadOnly);
        // The bind is grabbed with its tree and placed read-only.
        let grab = steps
            .iter()
            .find(
                |s| matches!(s, Step::Grab { source: BindSource::Path(p), .. } if p == "/srv/code"),
            )
            .unwrap();
        let Step::Grab {
            slot,
            recursive: true,
            ..
        } = grab
        else {
            panic!("{grab:?}")
        };
        let place = steps
            .iter()
            .find(|s| matches!(s, Step::Place { slot: n, .. } if n == slot))
            .unwrap();
        let Step::Place {
            at,
            options,
            file: false,
            ..
        } = place
        else {
            panic!("{place:?}")
        };
        assert_eq!(at, "app");
        assert_eq!(options.attrs, crate::mountopts::ATTR_RDONLY);
    }

    #[test]
    fn a_privileged_container_has_no_masks() {
        let steps = steps(&plan(&ContainerRequest {
            privileged: true,
            ..Default::default()
        }))
        .unwrap();
        assert!(
            !steps
                .iter()
                .any(|s| matches!(s, Step::Mask(_) | Step::ReadOnly(_)))
        );
    }

    #[test]
    fn a_user_mount_at_dev_means_no_device_nodes_of_ours() {
        let request = ContainerRequest {
            mounts: vec![Mount::Bind {
                source: "/dev".into(),
                target: "/dev".into(),
                read_only: false,
                propagation: None,
            }],
            ..Default::default()
        };
        let steps = steps(&plan(&request)).unwrap();
        assert!(!steps.contains(&Step::Devices));
    }

    #[test]
    fn what_is_not_built_is_refused_by_name() {
        let named = ContainerRequest {
            mounts: vec![Mount::Volume {
                name: Some("pgdata".into()),
                target: "/v".into(),
                read_only: false,
                nocopy: false,
                subpath: None,
            }],
            ..Default::default()
        };
        let fault = steps(&plan(&named)).unwrap_err();
        assert_eq!(fault.code, ErrorCode::Unsupported);
        assert!(fault.message.contains("pgdata"), "{}", fault.message);
        let device = ContainerRequest {
            devices: vec![doze_runspec::Device {
                host_path: "/dev/fuse".into(),
                container_path: String::new(),
                permissions: String::new(),
            }],
            ..Default::default()
        };
        assert!(
            steps(&plan(&device))
                .unwrap_err()
                .message
                .contains("/dev/fuse")
        );
    }

    #[test]
    fn a_plan_with_a_path_that_climbs_is_refused() {
        let mut bad = plan(&ContainerRequest::default());
        bad.mounts.masked_paths.push("/proc/../../etc".into());
        assert_eq!(steps(&bad).unwrap_err().code, ErrorCode::Invalid);
    }
}
