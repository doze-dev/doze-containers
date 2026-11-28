//! Mount options as the plan writes them (`ro`, `nosuid`, `size=64m`, `rbind`, `rprivate`), split into what the
//! kernel's mount calls take: per-mount attribute bits, propagation, and the file system's own parameters.
//!
//! The numbers are the kernel's (`include/uapi/linux/mount.h`); they are written out here so this file compiles
//! and is tested on every system.

use doze_containers_proto::{ErrorCode, Fault};

/// `MOUNT_ATTR_RDONLY`
pub const ATTR_RDONLY: u64 = 0x01;
/// `MOUNT_ATTR_NOSUID`
pub const ATTR_NOSUID: u64 = 0x02;
/// `MOUNT_ATTR_NODEV`
pub const ATTR_NODEV: u64 = 0x04;
/// `MOUNT_ATTR_NOEXEC`
pub const ATTR_NOEXEC: u64 = 0x08;
/// `MOUNT_ATTR__ATIME`: the bits that hold the access-time mode.
pub const ATTR_ATIME_MASK: u64 = 0x70;
/// `MOUNT_ATTR_NOATIME`
pub const ATTR_NOATIME: u64 = 0x10;
/// `MOUNT_ATTR_STRICTATIME`
pub const ATTR_STRICTATIME: u64 = 0x20;
/// `MOUNT_ATTR_NODIRATIME`
pub const ATTR_NODIRATIME: u64 = 0x80;

/// `MS_UNBINDABLE`
pub const MS_UNBINDABLE: u64 = 1 << 17;
/// `MS_PRIVATE`
pub const MS_PRIVATE: u64 = 1 << 18;
/// `MS_SLAVE`
pub const MS_SLAVE: u64 = 1 << 19;
/// `MS_SHARED`
pub const MS_SHARED: u64 = 1 << 20;

/// The options of one mount, sorted by where they go.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MountOptions {
    /// `MOUNT_ATTR_*` bits to set.
    pub attrs: u64,
    /// Whether an access-time mode was named (so the mask must be cleared when changing a mount).
    pub atime: bool,
    /// A bind of the whole tree (`rbind`), not only its top mount.
    pub recursive: bool,
    /// One of the `MS_*` propagation numbers, and whether it applies to the whole tree; `None` leaves it alone.
    pub propagation: Option<(u64, bool)>,
    /// The file system's own parameters, in order: a key and its value, or a bare flag.
    pub params: Vec<(String, Option<String>)>,
}

fn attr(option: &str) -> Option<(u64, bool)> {
    Some(match option {
        "ro" => (ATTR_RDONLY, false),
        "nosuid" => (ATTR_NOSUID, false),
        "nodev" => (ATTR_NODEV, false),
        "noexec" => (ATTR_NOEXEC, false),
        "noatime" => (ATTR_NOATIME, true),
        "strictatime" => (ATTR_STRICTATIME, true),
        "relatime" => (0, true),
        "nodiratime" => (ATTR_NODIRATIME, false),
        _ => return None,
    })
}

fn propagation(option: &str) -> Option<(u64, bool)> {
    Some(match option {
        "private" => (MS_PRIVATE, false),
        "rprivate" => (MS_PRIVATE, true),
        "shared" => (MS_SHARED, false),
        "rshared" => (MS_SHARED, true),
        "slave" => (MS_SLAVE, false),
        "rslave" => (MS_SLAVE, true),
        "unbindable" => (MS_UNBINDABLE, false),
        "runbindable" => (MS_UNBINDABLE, true),
        _ => return None,
    })
}

/// Sorts a mount's options.
///
/// # Errors
/// An option with a NUL or a comma in it, which no mount call could carry.
pub fn mount_options(options: &[String]) -> Result<MountOptions, Fault> {
    let mut out = MountOptions::default();
    for option in options {
        if option.is_empty() || option.contains('\0') || option.contains(',') {
            return Err(Fault::new(
                ErrorCode::Invalid,
                format!("not a mount option: {option:?}"),
            ));
        }
        if let Some((bits, atime)) = attr(option) {
            if atime {
                out.attrs &= !ATTR_ATIME_MASK;
                out.atime = true;
            }
            out.attrs |= bits;
        } else if let Some(mode) = propagation(option) {
            out.propagation = Some(mode);
        } else {
            match option.as_str() {
                // The opposites of the bits above are the kernel's defaults; a bind is said by the mount's type.
                "rw" | "suid" | "dev" | "exec" | "diratime" | "atime" | "defaults" | "bind" => {}
                "rbind" => out.recursive = true,
                other => out.params.push(match other.split_once('=') {
                    Some((key, value)) => (key.to_owned(), Some(value.to_owned())),
                    None => (other.to_owned(), None),
                }),
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(options: &[&str]) -> MountOptions {
        mount_options(&options.iter().map(|o| (*o).to_owned()).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn the_standard_mounts_translate() {
        let proc = of(&["nosuid", "noexec", "nodev"]);
        assert_eq!(proc.attrs, ATTR_NOSUID | ATTR_NOEXEC | ATTR_NODEV);
        assert!(proc.params.is_empty() && proc.propagation.is_none() && !proc.recursive);

        let dev = of(&["nosuid", "strictatime", "mode=755", "size=65536k"]);
        assert_eq!(dev.attrs, ATTR_NOSUID | ATTR_STRICTATIME);
        assert!(dev.atime);
        assert_eq!(
            dev.params,
            vec![
                ("mode".into(), Some("755".into())),
                ("size".into(), Some("65536k".into()))
            ]
        );

        let pts = of(&[
            "nosuid",
            "noexec",
            "newinstance",
            "ptmxmode=0666",
            "mode=0620",
            "gid=5",
        ]);
        assert_eq!(pts.attrs, ATTR_NOSUID | ATTR_NOEXEC);
        assert_eq!(
            pts.params.first().unwrap(),
            &("newinstance".to_owned(), None)
        );
        assert_eq!(pts.params.len(), 4);

        let sys = of(&["nosuid", "noexec", "nodev", "ro"]);
        assert_eq!(
            sys.attrs,
            ATTR_NOSUID | ATTR_NOEXEC | ATTR_NODEV | ATTR_RDONLY
        );
    }

    #[test]
    fn binds_carry_recursion_and_propagation() {
        let bind = of(&["rbind", "ro", "rprivate"]);
        assert!(bind.recursive);
        assert_eq!(bind.attrs, ATTR_RDONLY);
        assert_eq!(bind.propagation, Some((MS_PRIVATE, true)));
        assert_eq!(
            of(&["bind", "shared"]).propagation,
            Some((MS_SHARED, false))
        );
        assert_eq!(of(&["rbind", "rslave"]).propagation, Some((MS_SLAVE, true)));
        assert!(!of(&["bind"]).recursive);
    }

    #[test]
    fn the_last_access_time_mode_wins_and_defaults_vanish() {
        assert_eq!(of(&["noatime", "strictatime"]).attrs, ATTR_STRICTATIME);
        assert_eq!(of(&["strictatime", "relatime"]).attrs, 0);
        assert!(of(&["strictatime", "relatime"]).atime);
        assert_eq!(
            of(&["rw", "exec", "suid", "dev", "defaults"]),
            MountOptions::default()
        );
    }

    #[test]
    fn options_that_cannot_travel_are_refused() {
        for bad in ["", "a\0b", "size=1,mode=2"] {
            assert!(mount_options(&[bad.to_owned()]).is_err(), "{bad:?}");
        }
    }
}
