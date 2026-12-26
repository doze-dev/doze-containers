//! `/.dockerenv`: the empty file at the root of a container, by which programs tell that they are in one.
//!
//! Docker makes it once, in a layer of its own below the container's (`daemon/initlayer`), so `docker diff` and
//! `docker commit` do not show it and `docker export` does. Here it is in the container's writable layer from its
//! first moment, and `diff` and `commit` pass over it (`crate::changeset`).

use std::fs::{OpenOptions, symlink_metadata};
use std::io;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const NAME: &str = ".dockerenv";

/// Whether the image has the name: the highest layer that says anything of it decides, and an EROFS layer says
/// "removed" with a character device, as overlayfs reads it.
fn in_image(lowers: &[PathBuf]) -> bool {
    lowers
        .iter()
        .rev()
        .find_map(|layer| symlink_metadata(layer.join(NAME)).ok())
        .is_some_and(|found| !found.file_type().is_char_device())
}

/// Makes the file in `upper`, a writable layer nothing has used yet, before it is stacked on `lowers` (lowest
/// first). What the image has under that name stays as it is: Docker replaces it with an empty file.
pub(super) fn make(lowers: &[PathBuf], upper: &Path) -> io::Result<()> {
    if in_image(lowers) {
        return Ok(());
    }
    let made = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(upper.join(NAME));
    match made {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn it_is_made_empty_and_the_images_own_is_left_as_it_is() {
        let base = std::env::temp_dir().join(format!("doze-rootmark-{}", std::process::id()));
        let (plain, with) = (base.join("plain"), base.join("with"));
        let (first, second) = (base.join("first"), base.join("second"));
        for dir in [&plain, &with, &first, &second] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(with.join(NAME), "the image's").unwrap();

        make(std::slice::from_ref(&plain), &first).unwrap();
        let made = fs::metadata(first.join(NAME)).unwrap();
        assert_eq!((made.len(), made.permissions().mode() & 0o777), (0, 0o755));
        // Made again (a start that failed half way): not an error, and nothing changes.
        make(std::slice::from_ref(&plain), &first).unwrap();

        make(&[with, plain], &second).unwrap();
        assert!(!second.join(NAME).exists());
        fs::remove_dir_all(&base).unwrap();
    }
}
