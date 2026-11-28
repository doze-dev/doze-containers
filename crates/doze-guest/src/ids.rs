//! Names that become paths: checked before they are joined to anything.
//!
//! A container id names a directory under the agent's state directory and a cgroup; a ticket goes into a line of
//! the channel. Both come from the engine, which is trusted, but a slash or a `..` here would be a path the agent
//! follows as root, so they are refused by shape, not by trust.

use std::path::{Path, PathBuf};

use doze_containers_proto::{ErrorCode, Fault};

fn plain(text: &str, most: usize) -> bool {
    let word = |b: u8| b.is_ascii_alphanumeric();
    match text.as_bytes() {
        [first, rest @ ..] => {
            text.len() <= most
                && word(*first)
                && rest
                    .iter()
                    .all(|b| word(*b) || matches!(b, b'_' | b'.' | b'-'))
        }
        [] => false,
    }
}

/// A container id: 1 to 128 of `[A-Za-z0-9_.-]`, starting with a letter or digit.
///
/// # Errors
/// [`ErrorCode::Invalid`] for anything else.
pub fn check_container_id(id: &str) -> Result<(), Fault> {
    if plain(id, 128) {
        Ok(())
    } else {
        Err(Fault::new(
            ErrorCode::Invalid,
            format!("not a container id: {id:?}"),
        ))
    }
}

/// A stream ticket: the same shape as a container id, up to 256 bytes.
///
/// # Errors
/// [`ErrorCode::Invalid`] for anything else.
pub fn check_ticket(ticket: &str) -> Result<(), Fault> {
    if plain(ticket, 256) {
        Ok(())
    } else {
        Err(Fault::new(ErrorCode::Invalid, "not a stream ticket"))
    }
}

/// A volume's name, which becomes a directory on the data disk: Docker's `[a-zA-Z0-9][a-zA-Z0-9_.-]*`, up to
/// 255 bytes. No slash, no `..` on its own, nothing that starts with a dot.
///
/// # Errors
/// [`ErrorCode::Invalid`] for anything else, in Docker's wording.
pub fn check_volume_name(name: &str) -> Result<(), Fault> {
    if plain(name, 255) {
        return Ok(());
    }
    let message = format!(
        "{name:?} includes invalid characters for a local volume name, only \"[a-zA-Z0-9][a-zA-Z0-9_.-]\" are allowed"
    );
    Err(Fault::new(ErrorCode::Invalid, message))
}

/// Checks the name of a network interface (a bridge, or a container's `eth0`): what the kernel takes, which is
/// at most 15 bytes, and of that only letters, digits, `_`, `.` and `-` after a letter or digit (so never a
/// path, a `.` or a `..`).
///
/// # Errors
/// [`ErrorCode::Invalid`] for anything else.
pub fn check_interface_name(name: &str) -> Result<(), Fault> {
    if plain(name, 15) {
        return Ok(());
    }
    Err(Fault::new(
        ErrorCode::Invalid,
        format!("{name:?} is not a network interface's name (1 to 15 of [a-zA-Z0-9_.-])"),
    ))
}

/// The name the agent gives the anonymous volume at mount number `index` of a container's plan. It starts with
/// an underscore, which no name of [`check_volume_name`] does, so it can never be a user's.
#[must_use]
pub fn anonymous_volume(container: &str, index: usize) -> String {
    format!("_anon.{container}.{index}")
}

/// Where a layer's block device is to be found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceRef {
    /// A device node, by path under `/dev`.
    Node(PathBuf),
    /// A virtio block device's serial number.
    Serial(String),
}

/// Reads the `device` of a layer: `/dev/vdb`, or a serial number.
///
/// # Errors
/// A path outside `/dev`, one with `..`, or an empty or odd serial.
pub fn device_ref(text: &str) -> Result<DeviceRef, Fault> {
    let bad = || Fault::new(ErrorCode::Invalid, format!("not a layer device: {text:?}"));
    if let Some(name) = text.strip_prefix("/dev/") {
        let fine = !name.is_empty() && name.split('/').all(|part| plain(part, 64));
        return if fine {
            Ok(DeviceRef::Node(PathBuf::from(text)))
        } else {
            Err(bad())
        };
    }
    if plain(text, 64) {
        Ok(DeviceRef::Serial(text.to_owned()))
    } else {
        Err(bad())
    }
}

/// An absolute path of the plan as a path relative to the container's root: `/a/./b/` is `a/b`, `/` is empty.
///
/// # Errors
/// A relative path, or one with a `..` part (the plans are cleaned on the host, so this is a broken plan).
pub fn inside(path: &str) -> Result<String, Fault> {
    let bad = |why: &str| {
        Fault::new(
            ErrorCode::Invalid,
            format!("path {path:?} in the plan {why}"),
        )
    };
    if !path.starts_with('/') {
        return Err(bad("is not absolute"));
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err(bad("has a .. part")),
            other if other.contains('\0') => return Err(bad("has a NUL")),
            other => parts.push(other),
        }
    }
    Ok(parts.join("/"))
}

/// A relative path's directory and last part: `a/b/c` is (`a/b`, `c`); `c` is (``, `c`).
#[must_use]
pub fn split_last(relative: &str) -> (&str, &str) {
    relative.rsplit_once('/').unwrap_or(("", relative))
}

/// Where a symlink leads, worked out by text alone and held inside the root: `link_dir` is the directory the link
/// is in (relative to the root), `target` what the link says. An absolute target starts at the root; `..` at the
/// root stays at the root. This is how a mount point is found when the image has a dangling symlink there: the
/// kernel cannot open what does not exist, so the agent works out where it would be and makes it, inside the root.
#[must_use]
pub fn follow(link_dir: &str, target: &str) -> String {
    let mut parts: Vec<&str> = if target.starts_with('/') {
        Vec::new()
    } else {
        link_dir
            .split('/')
            .filter(|part| !part.is_empty())
            .collect()
    };
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            other => parts.push(other),
        }
    }
    parts.join("/")
}

/// Where the agent keeps each container's mounts, and where its cgroups go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// The state directory (a tmpfs): `c/<id>/...` under it.
    pub state: PathBuf,
    /// The cgroup v2 directory that holds one directory per container.
    pub cgroups: PathBuf,
    /// The data disk's mount point (or, on a Linux host, a directory that stands for it): containers'
    /// writable layers and volumes live there and outlive the agent. `None` is no data disk: writable layers
    /// are tmpfs and there are no volumes.
    pub data: Option<PathBuf>,
}

impl Layout {
    /// The directory of one container. The id must have passed [`check_container_id`].
    #[must_use]
    pub fn container(&self, id: &str) -> PathBuf {
        self.state.join("c").join(id)
    }

    /// Where layer `index` (0 is the lowest) is mounted.
    #[must_use]
    pub fn layer(&self, id: &str, index: usize) -> PathBuf {
        self.container(id).join("l").join(index.to_string())
    }

    /// The container's writable tmpfs, with `upper` and `work` in it.
    #[must_use]
    pub fn writable(&self, id: &str) -> PathBuf {
        self.container(id).join("rw")
    }

    /// The container's root: the overlay.
    #[must_use]
    pub fn root(&self, id: &str) -> PathBuf {
        self.container(id).join("root")
    }

    /// The container's writable layer on the data disk (`upper` and `work` in it), if there is a data disk.
    #[must_use]
    pub fn persistent(&self, id: &str) -> Option<PathBuf> {
        self.data
            .as_ref()
            .map(|data| data.join("containers").join(id))
    }

    /// Where the volumes are, if there is a data disk.
    #[must_use]
    pub fn volumes(&self) -> Option<PathBuf> {
        self.data.as_ref().map(|data| data.join("volumes"))
    }

    /// The container's cgroup.
    #[must_use]
    pub fn cgroup(&self, id: &str) -> PathBuf {
        self.cgroups.join(id)
    }
}

/// A path as text, for a fault's message.
#[must_use]
pub fn shown(path: &Path) -> String {
    path.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_cannot_leave_their_directory() {
        for good in ["a", "0123456789ab", "web-1", "a.b_c-d", &"x".repeat(128)] {
            assert!(check_container_id(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            ".",
            "..",
            "../x",
            "a/b",
            "-a",
            ".a",
            "a b",
            "a\n",
            "a\0",
            "é",
            &"x".repeat(129),
        ] {
            assert!(check_container_id(bad).is_err(), "{bad:?}");
            assert!(check_ticket(bad).is_err() || bad.len() == 129, "{bad:?}");
        }
        let layout = Layout {
            state: "/run/doze".into(),
            cgroups: "/sys/fs/cgroup/doze".into(),
            data: Some("/data".into()),
        };
        assert_eq!(layout.layer("c1", 3), PathBuf::from("/run/doze/c/c1/l/3"));
        assert_eq!(layout.root("c1"), PathBuf::from("/run/doze/c/c1/root"));
        assert_eq!(layout.writable("c1"), PathBuf::from("/run/doze/c/c1/rw"));
        assert_eq!(layout.cgroup("c1"), PathBuf::from("/sys/fs/cgroup/doze/c1"));
        assert_eq!(
            layout.persistent("c1"),
            Some(PathBuf::from("/data/containers/c1"))
        );
        assert_eq!(layout.volumes(), Some(PathBuf::from("/data/volumes")));
        let bare = Layout {
            data: None,
            ..layout
        };
        assert_eq!((bare.persistent("c1"), bare.volumes()), (None, None));
    }

    #[test]
    fn a_volume_name_cannot_leave_the_volumes_directory() {
        for good in ["v", "pgdata", "my-vol_1.2", "0", &"n".repeat(255)] {
            assert!(check_volume_name(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            ".",
            "..",
            "../etc",
            "a/b",
            "/abs",
            ".hidden",
            "_anon.c.0",
            "-x",
            "a b",
            "a\0b",
            "é",
            &"n".repeat(256),
        ] {
            let fault = check_volume_name(bad).unwrap_err();
            assert_eq!(fault.code, ErrorCode::Invalid, "{bad:?}");
            assert!(
                fault
                    .message
                    .contains("includes invalid characters for a local volume name")
            );
        }
        assert_eq!(anonymous_volume("web-1", 3), "_anon.web-1.3");
        assert!(
            check_volume_name(&anonymous_volume("c", 0)).is_err(),
            "never a user's name"
        );
    }

    #[test]
    fn devices_are_nodes_or_serials() {
        assert_eq!(
            device_ref("/dev/vdb").unwrap(),
            DeviceRef::Node("/dev/vdb".into())
        );
        assert_eq!(
            device_ref("/dev/disk/x").unwrap(),
            DeviceRef::Node("/dev/disk/x".into())
        );
        assert_eq!(
            device_ref("alpine-00").unwrap(),
            DeviceRef::Serial("alpine-00".into())
        );
        for bad in [
            "",
            "/dev/",
            "/dev/../etc/passwd",
            "/etc/passwd",
            "a/b",
            "/dev/a//b",
            "/dev/..",
        ] {
            assert!(device_ref(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_symlink_is_followed_by_text_and_never_out_of_the_root() {
        assert_eq!(follow("etc", "hosts.real"), "etc/hosts.real");
        assert_eq!(follow("etc", "/run/hosts"), "run/hosts");
        assert_eq!(follow("a/b", "../c"), "a/c");
        assert_eq!(follow("a/b", "../../../../../etc/shadow"), "etc/shadow");
        assert_eq!(follow("", "../.."), "");
        assert_eq!(follow("a", "./b//c/."), "a/b/c");
        assert_eq!(follow("a", "/"), "");
    }

    #[test]
    fn plan_paths_become_relative() {
        assert_eq!(inside("/").unwrap(), "");
        assert_eq!(inside("/proc").unwrap(), "proc");
        assert_eq!(inside("/a/./b//c/").unwrap(), "a/b/c");
        assert!(inside("proc").is_err());
        assert!(inside("/a/../b").is_err());
        assert!(inside("/a/\0").is_err());
        assert_eq!(split_last("a/b/c"), ("a/b", "c"));
        assert_eq!(split_last("c"), ("", "c"));
    }
}
