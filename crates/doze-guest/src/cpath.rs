//! Paths of `docker cp`, worked out as text exactly as Docker works them out, before anything is opened.
//!
//! Docker's engine is written in Go and its rules are Go's `filepath` functions applied in a fixed order; the
//! recorded cases (`tests/cp-golden`) only come out the same if the same text operations are done here. None
//! of this is what keeps a path inside a container: that is the kernel's `openat2` with `RESOLVE_IN_ROOT`,
//! in `linux::archive`. These functions decide names, and which archive entries Docker would refuse.

use doze_containers_proto::{ErrorCode, Fault};

/// Go's `filepath.Clean` for an absolute path: no empty or `.` parts, `..` takes the part before it away (and
/// does nothing at the root), no slash at the end except for the root itself.
#[must_use]
pub fn clean(path: &[u8]) -> Vec<u8> {
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in path.split(|b| *b == b'/') {
        match part {
            b"" | b"." => {}
            b".." => drop(parts.pop()),
            other => parts.push(other),
        }
    }
    let mut out = Vec::with_capacity(path.len() + 1);
    for part in parts {
        out.push(b'/');
        out.extend_from_slice(part);
    }
    if out.is_empty() {
        out.push(b'/');
    }
    out
}

/// Go's `filepath.Join(base, more)` for an absolute `base`: the two with a slash between, cleaned. An
/// absolute `more` does not replace `base`; it goes under it.
#[must_use]
pub fn join(base: &[u8], more: &[u8]) -> Vec<u8> {
    clean(&[base, b"/", more].concat())
}

/// Go's `filepath.Base`: the last part of a path, after any slashes at its end; `.` for an empty path and
/// `/` for one that is only slashes.
#[must_use]
pub fn base(path: &[u8]) -> &[u8] {
    if path.is_empty() {
        return b".";
    }
    let end = path.iter().rposition(|b| *b != b'/').map_or(0, |at| at + 1);
    let Some(trimmed) = path.get(..end).filter(|trimmed| !trimmed.is_empty()) else {
        return b"/";
    };
    trimmed.rsplit(|b| *b == b'/').next().unwrap_or(trimmed)
}

/// Go's `filepath.Dir` for a clean absolute path: everything before the last part.
#[must_use]
pub fn dir(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|b| *b == b'/') {
        Some(0) | None => b"/",
        Some(at) => path.get(..at).unwrap_or(b"/"),
    }
}

/// A path as a `docker cp` request names it, made the way Docker's engine makes it before it looks: joined to
/// `/` and cleaned as text (so `..` is taken out before any link is followed), with a `/.` or a slash at the
/// end of what was asked put back, because both change what is found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    /// The absolute path, as Docker would print it: `/fx/dir`, `/fx/dir/`, `/fx/dir/.`, `/`.
    pub path: String,
}

impl Asked {
    /// Reads the `path` of a request.
    ///
    /// # Errors
    /// `invalid` for an empty path (Docker's "path cannot be empty") or one with a NUL in it.
    pub fn new(asked: &str) -> Result<Self, Fault> {
        if asked.is_empty() {
            return Err(Fault::new(ErrorCode::Invalid, "path cannot be empty"));
        }
        if asked.contains('\0') {
            return Err(Fault::new(ErrorCode::Invalid, "path holds a NUL"));
        }
        let mut path = clean(asked.as_bytes());
        let slash = |path: &[u8]| path.ends_with(b"/");
        if base(&path) != b"." && base(asked.as_bytes()) == b"." {
            if !slash(&path) {
                path.push(b'/');
            }
            path.push(b'.');
        }
        if !slash(&path) && slash(asked.as_bytes()) {
            path.push(b'/');
        }
        Ok(Self {
            path: String::from_utf8_lossy(&path).into_owned(),
        })
    }

    /// The name Docker gives what is found: the last part of the path, `.` or `/`.
    #[must_use]
    pub fn name(&self) -> String {
        String::from_utf8_lossy(base(self.path.as_bytes())).into_owned()
    }

    /// The path relative to the container's root, as the lookup takes it: `.` for the root itself. The
    /// slash or `/.` at its end stays, and makes the kernel follow a link there.
    #[must_use]
    pub fn relative(&self) -> String {
        match self.path.trim_start_matches('/') {
            "" => ".".to_owned(),
            rest => rest.to_owned(),
        }
    }

    /// The path without what was put back at its end: the directory an archive is unpacked into.
    #[must_use]
    pub fn directory(&self) -> Vec<u8> {
        clean(self.path.as_bytes())
    }
}

/// Where an archive entry goes, as Docker decides it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// The entry names the directory being unpacked into: Docker passes over it.
    Top,
    /// The entry's absolute path in the container (under the directory), clean.
    At(Vec<u8>),
}

fn quoted(bytes: &[u8]) -> String {
    format!("{:?}", String::from_utf8_lossy(bytes))
}

/// Where the entry `name` goes when unpacked into the directory `into` (absolute, clean). An absolute name
/// is taken as relative; `..` is worked out as text.
///
/// # Errors
/// A name that ends up outside the directory, in Docker's words.
pub fn place(into: &[u8], name: &[u8]) -> Result<Place, Fault> {
    let full = join(into, name);
    if full == into {
        return Ok(Place::Top);
    }
    let prefix = if into == b"/" {
        into.to_vec()
    } else {
        [into, b"/"].concat()
    };
    if full.starts_with(&prefix) {
        return Ok(Place::At(full));
    }
    let message = format!("{} is outside of {}", quoted(name), quoted(into));
    Err(Fault::new(ErrorCode::Invalid, message))
}

/// Checks a symbolic link entry at `at` (absolute, clean) that points to `target`: Docker refuses one whose
/// target, read as text from the link's directory, is not under the directory being unpacked into. An
/// absolute target counts as under the link's own directory, as Docker counts it; where it really leads is
/// decided when it is followed, inside the container's root.
///
/// # Errors
/// Docker's "invalid symlink".
pub fn check_symlink(into: &[u8], at: &[u8], target: &[u8]) -> Result<(), Fault> {
    if join(dir(at), target).starts_with(into) {
        return Ok(());
    }
    let message = format!("invalid symlink {} -> {}", quoted(at), quoted(target));
    Err(Fault::new(ErrorCode::Invalid, message))
}

/// The absolute path a hard link entry's target names: relative to the directory being unpacked into, never
/// to the root.
///
/// # Errors
/// Docker's "invalid hardlink" for a target that, as text, is not under the directory.
pub fn hardlink_target(into: &[u8], target: &[u8]) -> Result<Vec<u8>, Fault> {
    let full = join(into, target);
    if full.starts_with(into) {
        return Ok(full);
    }
    let message = format!("invalid hardlink {} -> {}", quoted(&full), quoted(target));
    Err(Fault::new(ErrorCode::Invalid, message))
}

/// Where a path leads when every symbolic link on it is followed inside the root, as far as the path exists:
/// Docker's `FollowSymlinkInScope(path, "/")`, which is what the `linkTarget` of its stat answer is.
/// `link_at` reads the link at an absolute clean path, and gives `None` for anything that is not a link or
/// is not there. Gives `None` after 255 links, which is a loop.
pub fn follow(path: &[u8], link_at: &mut dyn FnMut(&[u8]) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let mut rest: Vec<u8> = clean(path);
    let mut done: Vec<u8> = Vec::new();
    let mut links = 0;
    while !rest.is_empty() {
        let (part, after) = match rest.iter().position(|b| *b == b'/') {
            Some(at) => (
                rest.get(..at).unwrap_or_default().to_vec(),
                rest.get(at + 1..).unwrap_or_default().to_vec(),
            ),
            None => (std::mem::take(&mut rest), Vec::new()),
        };
        rest = after;
        if part.is_empty() {
            continue;
        }
        let here = clean(&[b"/", done.as_slice(), part.as_slice()].concat());
        if here == b"/" {
            done.clear();
            continue;
        }
        let Some(target) = link_at(&here) else {
            done.extend_from_slice(&part);
            done.push(b'/');
            continue;
        };
        links += 1;
        if links > 255 {
            return None;
        }
        if target.starts_with(b"/") {
            done.clear();
        }
        rest = [target.as_slice(), b"/", rest.as_slice()].concat();
    }
    Some(clean(&[b"/", done.as_slice()].concat()))
}

#[cfg(test)]
#[path = "cpath_tests.rs"]
mod tests;
