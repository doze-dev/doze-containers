//! Which folder a path leads to: a name in the bind device is for one folder of the Mac, not for a path.
//!
//! macOS's file server opens a shared folder once and keeps to it. Take the folder away and make it again (a
//! `git switch` does), and what the VM is shown under the old name is still the first one: empty if it was deleted,
//! "operation not permitted" if it was moved. The helper cannot tell either, since it knows a share by its path. So
//! the folder's own identity is part of the name: a folder that was made again has another name, and what shows the
//! old one is seen to be of no use by looking at the name.

use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// A file or folder of the Mac, whatever its path: its device and its inode, which APFS never gives twice. Not its
/// creation time: setting an older modification time (`touch -t`, `rsync -a`) moves that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Which {
    device: u64,
    inode: u64,
}

impl Which {
    /// What the path leads to now; `None` if nothing is there.
    pub(crate) fn at(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        Some(Self {
            device: meta.dev(),
            inode: meta.ino(),
        })
    }

    /// The folder a name in the device is for. `None` for a name an engine before 0.1.11 gave, which is made of
    /// the path alone.
    pub(crate) fn named(name: &str) -> Option<Self> {
        let mut parts = name.split('-').skip(1);
        let mut number = || u64::from_str_radix(parts.next()?, 16).ok();
        Some(Self {
            device: number()?,
            inode: number()?,
        })
    }
}

/// The name of the folder at `dir` in the bind device: stable, short, and not the path. `None` if there is no
/// folder there.
pub(crate) fn name_of(dir: &Path) -> Option<String> {
    let which = Which::at(dir).filter(|_| dir.is_dir())?;
    let digest = doze_oci::Digest::of(dir.display().to_string().as_bytes());
    let path = digest.hex().get(..16)?;
    Some(format!("{path}-{:x}-{:x}", which.device, which.inode))
}

/// Whether the folder a name shows is the one at `dir` now. A name that does not say which folder it is for (a VM
/// taken over from an engine before 0.1.11) is believed: a container may be running from it.
pub(crate) fn shows(name: &str, dir: &Path) -> bool {
    Which::named(name).is_none_or(|which| dir.is_dir() && Which::at(dir) == Some(which))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_for_one_folder_and_an_old_engines_name_is_believed() {
        let root = std::env::temp_dir().join(format!("doze-folder-{}", std::process::id()));
        let (dir, kept) = (root.join("a"), root.join("kept"));
        std::fs::create_dir_all(&dir).unwrap();
        let name = name_of(&dir).unwrap();
        assert!(shows(&name, &dir));
        assert_eq!(Which::named(&name), Which::at(&dir));
        std::fs::rename(&dir, &kept).unwrap();
        assert!(!shows(&name, &dir), "nothing is there");
        std::fs::create_dir(&dir).unwrap();
        assert!(!shows(&name, &dir), "another is there");
        assert_ne!(name_of(&dir).unwrap(), name);
        std::fs::remove_dir(&dir).unwrap();
        std::fs::rename(&kept, &dir).unwrap();
        assert!(shows(&name, &dir), "the first one is back");
        std::fs::remove_dir(&dir).unwrap();
        std::fs::write(&dir, "").unwrap();
        assert!(name_of(&dir).is_none(), "a file is not a folder");
        assert!(!shows(&name, &dir));
        assert!(shows("0c66a13b24ca9a6d", &dir));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
