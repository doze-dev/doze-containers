//! The order of the child's steps, for the plans `doze-runspec` makes.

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
        .find(|s| matches!(s, Step::Grab { source: BindSource::Path(p), .. } if p == "/srv/code"))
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
fn a_volume_is_a_bind_and_what_is_not_built_is_refused_by_name() {
    let named = ContainerRequest {
        mounts: vec![Mount::Volume {
            name: Some("pgdata".into()),
            target: "/v".into(),
            read_only: true,
            nocopy: false,
            subpath: None,
        }],
        ..Default::default()
    };
    let with_volume = steps(&plan(&named)).unwrap();
    let grab = with_volume.iter().find_map(|s| match s {
        Step::Grab {
            slot,
            source:
                BindSource::Volume {
                    name,
                    subpath: None,
                },
            recursive: true,
        } if name == "pgdata" => Some(*slot),
        _ => None,
    });
    let placed = with_volume.iter().any(|s| matches!(s, Step::Place { slot, at, file: false, options } if Some(*slot) == grab && at == "v" && options.attrs == crate::mountopts::ATTR_RDONLY));
    assert!(
        placed,
        "a named volume is taken before the pivot and placed read-only: {with_volume:?}"
    );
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

#[test]
fn a_host_source_in_a_share_is_opened_beneath_it_and_the_engines_socket_is_a_file() {
    use crate::binds::{HostBind, HostBinds};
    let bind = |source: &str, target: &str| Mount::Bind {
        source: source.to_owned(),
        target: target.to_owned(),
        read_only: false,
        propagation: None,
    };
    let request = ContainerRequest {
        mounts: vec![
            bind("/Users/me/app", "/app"),
            bind("/var/run/docker.sock", "/var/run/docker.sock"),
            bind("/srv/plain", "/plain"),
        ],
        ..ContainerRequest::default()
    };
    let mut host = HostBinds::default();
    let shared = HostBind::Shared {
        root: "/run/doze/shares/binds/s1".into(),
        relative: String::new(),
        host: "/Users/me/app".into(),
    };
    host.binds.insert("/app".into(), shared);
    let socket = HostBind::Socket {
        path: "/run/doze/sockets/0.sock".into(),
    };
    host.binds.insert("/var/run/docker.sock".into(), socket);
    let steps = steps_with(&plan(&request), &host).unwrap();
    let grabbed: Vec<&BindSource> = steps
        .iter()
        .filter_map(|step| match step {
            Step::Grab { source, .. } => Some(source),
            _ => None,
        })
        .collect();
    assert!(grabbed.iter().any(|s| matches!(s, BindSource::Shared { root, relative, .. } if root.ends_with("/s1") && relative.is_empty())));
    assert!(grabbed.contains(&&BindSource::Path("/run/doze/sockets/0.sock".into())));
    assert!(grabbed.contains(&&BindSource::Path("/srv/plain".into())));
    // The socket's mount point is made as a file.
    let file = steps.iter().any(
        |step| matches!(step, Step::Place { at, file: true, .. } if at == "var/run/docker.sock"),
    );
    assert!(file);
}
