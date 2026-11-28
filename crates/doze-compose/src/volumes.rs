//! Mounts of a service: the model, and the short syntax (`./src:/app:ro`, `data:/var/lib/data`, `/anonymous`).

use std::collections::BTreeMap;

use serde::Serialize;

use crate::units::ByteSize;

/// What kind of thing is mounted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MountKind {
    /// A directory or file of the host.
    Bind,
    /// A named or anonymous volume.
    Volume,
    /// Memory.
    Tmpfs,
    /// A Windows named pipe.
    Npipe,
    /// A cluster volume.
    Cluster,
    /// The file system of an image.
    Image,
}

/// Options of a bind mount.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BindOptions {
    /// `rprivate`, `private`, `rshared`, `shared`, `rslave` or `slave`.
    pub propagation: Option<String>,
    /// Whether a missing host path is created as a directory. The short syntax and Compose's default say yes.
    pub create_host_path: bool,
    /// The SELinux relabelling: `z` (shared) or `Z` (private).
    pub selinux: Option<String>,
    /// `enabled`, `disabled`, `writable` or `readonly`: how read-only applies to mounts below this one.
    pub recursive: Option<String>,
}

impl Default for BindOptions {
    fn default() -> Self {
        Self {
            propagation: None,
            create_host_path: true,
            selinux: None,
            recursive: None,
        }
    }
}

/// Options of a volume mount.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct VolumeOptions {
    /// Do not copy what the image has at the target into a new volume.
    pub nocopy: bool,
    /// A directory inside the volume to mount instead of its root.
    pub subpath: Option<String>,
    /// Labels for the volume, when this mount creates it.
    pub labels: BTreeMap<String, String>,
}

/// Options of a tmpfs mount.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct TmpfsOptions {
    /// The size limit.
    pub size: Option<ByteSize>,
    /// The permission bits of the mount point, for example `0o1777`.
    pub mode: Option<u32>,
}

/// One mount of a service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Mount {
    /// What is mounted.
    pub kind: MountKind,
    /// A host path for a bind, a volume name for a volume, an image for an image mount. `None` for an anonymous
    /// volume or a tmpfs.
    pub source: Option<String>,
    /// The path inside the container, cleaned (`/data/` is `/data`).
    pub target: String,
    /// Whether the mount is read-only.
    pub read_only: bool,
    /// `consistent`, `cached` or `delegated`: a hint from Docker Desktop for Mac, kept but meaningless here.
    /// (Compose itself drops the hint when it comes from the short syntax.)
    pub consistency: Option<String>,
    /// Bind options: always present from the short syntax; from the long syntax only when it has a `bind`
    /// section.
    pub bind: Option<BindOptions>,
    /// Volume options; always present for a volume from the short syntax.
    pub volume: Option<VolumeOptions>,
    /// Tmpfs options.
    pub tmpfs: Option<TmpfsOptions>,
    /// For an image mount, the directory inside the image.
    pub image_subpath: Option<String>,
}

/// A mount read from the short syntax, with the options that were not understood.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortVolume {
    /// The mount.
    pub mount: Mount,
    /// Options after the second colon that Compose does not know and drops.
    pub ignored: Vec<String>,
}

/// A short volume specification that cannot be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VolumeError {
    /// The specification is empty.
    #[error("an empty volume specification: expected [source:]target[:options]")]
    Empty,
    /// Two colons with nothing between them, or a colon at an end.
    #[error("{0:?} has an empty section between colons: expected [source:]target[:options]")]
    EmptySection(String),
    /// More than source, target and options.
    #[error("{0:?} has too many colons: expected [source:]target[:options]")]
    TooManyColons(String),
}

/// Reads one entry of the short `volumes` syntax.
///
/// `TARGET` is an anonymous volume; `SOURCE:TARGET[:OPTIONS]` is a bind mount when the source looks like a
/// path (it starts with `.`, `/`, `~`, `\\` or a Windows drive) and a named volume otherwise. Options are
/// separated by commas: `ro`, `rw`, `z`, `Z`, a propagation mode, `nocopy`, and the consistency hints
/// `cached`, `delegated` and `consistent`. A relative source is kept as written; the loader resolves it.
///
/// # Errors
/// [`VolumeError`] when the sections do not add up.
pub fn parse_volume(spec: &str) -> Result<ShortVolume, VolumeError> {
    let shown = || spec.chars().take(80).collect::<String>();
    if spec.is_empty() {
        return Err(VolumeError::Empty);
    }
    let fields = if spec.len() <= 2 {
        vec![spec]
    } else {
        split_fields(spec)
    };
    if fields.iter().any(|f| f.is_empty()) {
        return Err(VolumeError::EmptySection(shown()));
    }
    let (source, target, options) = match fields.as_slice() {
        [target] => ("", *target, ""),
        [source, target] => (*source, *target, ""),
        [source, target, options] => (*source, *target, *options),
        _ => return Err(VolumeError::TooManyColons(shown())),
    };
    let is_bind = is_file_path(source);
    let mut short = ShortVolume {
        mount: Mount {
            kind: if is_bind {
                MountKind::Bind
            } else {
                MountKind::Volume
            },
            source: (!source.is_empty()).then(|| source.to_owned()),
            target: crate::paths::clean(target),
            read_only: false,
            consistency: None,
            bind: None,
            volume: None,
            tmpfs: None,
            image_subpath: None,
        },
        ignored: Vec::new(),
    };
    for option in options.split(',').filter(|o| !o.is_empty()) {
        apply_option(&mut short, option);
    }
    if is_bind {
        short.mount.bind.get_or_insert_with(BindOptions::default);
    } else {
        short
            .mount
            .volume
            .get_or_insert_with(VolumeOptions::default);
    }
    Ok(short)
}

fn apply_option(short: &mut ShortVolume, option: &str) {
    let mount = &mut short.mount;
    match option {
        "ro" => mount.read_only = true,
        "rw" => mount.read_only = false,
        "nocopy" => {
            mount
                .volume
                .get_or_insert_with(VolumeOptions::default)
                .nocopy = true
        }
        "z" | "Z" => {
            mount.bind.get_or_insert_with(BindOptions::default).selinux = Some(option.to_owned());
        }
        "rprivate" | "private" | "rshared" | "shared" | "rslave" | "slave" => {
            mount
                .bind
                .get_or_insert_with(BindOptions::default)
                .propagation = Some(option.to_owned());
        }
        "cached" | "delegated" | "consistent" => mount.consistency = Some(option.to_owned()),
        other => short.ignored.push(other.to_owned()),
    }
}

/// Splits at colons, except the colon after a Windows drive letter that starts a section.
fn split_fields(spec: &str) -> Vec<&str> {
    let mut fields = Vec::new();
    let mut start = 0;
    for (i, c) in spec.char_indices() {
        if c != ':' {
            continue;
        }
        let section = spec.get(start..i).unwrap_or("");
        let mut chars = section.chars();
        let drive = matches!((chars.next(), chars.next()), (Some(l), None) if l.is_alphabetic());
        if drive {
            continue;
        }
        fields.push(section);
        start = i + 1;
    }
    fields.push(spec.get(start..).unwrap_or(""));
    fields
}

/// Whether a source is a host path and not a volume name.
fn is_file_path(source: &str) -> bool {
    if source.starts_with(['.', '/', '~']) || source.starts_with(r"\\") {
        return true;
    }
    let mut chars = source.chars();
    matches!((chars.next(), chars.next()), (Some(l), Some(':')) if l.is_alphabetic())
}

/// The source of a short specification and everything after it (starting at the colon), when the source is a
/// host path. The loader uses this to make the path absolute without touching the rest.
pub(crate) fn bind_source(spec: &str) -> Option<(&str, &str)> {
    if spec.len() <= 2 {
        return None;
    }
    let fields = split_fields(spec);
    let source = *fields.first()?;
    if fields.len() < 2 || !is_file_path(source) {
        return None;
    }
    Some((source, spec.get(source.len()..)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mount(spec: &str) -> Mount {
        let short = parse_volume(spec).unwrap();
        assert!(short.ignored.is_empty(), "{:?}", short.ignored);
        short.mount
    }

    #[test]
    fn anonymous_and_named_volumes() {
        let m = mount("/var/lib/data");
        assert_eq!(
            (m.kind, m.source.as_deref(), m.target.as_str()),
            (MountKind::Volume, None, "/var/lib/data")
        );
        assert_eq!(m.volume, Some(VolumeOptions::default()));
        let m = mount("pgdata:/var/lib/postgresql/data/");
        assert_eq!(m.kind, MountKind::Volume);
        assert_eq!(m.source.as_deref(), Some("pgdata"));
        assert_eq!(m.target, "/var/lib/postgresql/data");
        assert!(!m.read_only && m.bind.is_none());
        let m = mount("cache:/cache:ro,nocopy");
        assert!(m.read_only && m.volume.unwrap().nocopy);
    }

    #[test]
    fn bind_mounts() {
        for (spec, source) in [
            ("./src:/app", "./src"),
            ("../shared:/app", "../shared"),
            (".:/app", "."),
            ("/etc/localtime:/etc/localtime", "/etc/localtime"),
            ("~/.ssh:/root/.ssh", "~/.ssh"),
            (r"C:\data:/data", r"C:\data"),
            ("c:/data:/data", "c:/data"),
            (r"\\host\share:/data", r"\\host\share"),
        ] {
            let m = mount(spec);
            assert_eq!(m.kind, MountKind::Bind, "{spec}");
            assert_eq!(m.source.as_deref(), Some(source), "{spec}");
            assert_eq!(m.bind, Some(BindOptions::default()), "{spec}");
        }
    }

    #[test]
    fn modes() {
        let m = mount("./src:/app:ro");
        assert!(m.read_only);
        assert!(!mount("./src:/app:rw").read_only);
        let m = mount("./src:/app:ro,z");
        assert_eq!(m.bind.unwrap().selinux.as_deref(), Some("z"));
        let m = mount("./src:/app:Z,rshared");
        let bind = m.bind.unwrap();
        assert_eq!(
            (bind.selinux.as_deref(), bind.propagation.as_deref()),
            (Some("Z"), Some("rshared"))
        );
        assert_eq!(
            mount("./src:/app:cached").consistency.as_deref(),
            Some("cached")
        );
        assert_eq!(
            mount("./src:/app:delegated,ro").consistency.as_deref(),
            Some("delegated")
        );
        let short = parse_volume("./src:/app:ro,bogus").unwrap();
        assert_eq!(short.ignored, ["bogus"]);
        assert!(short.mount.read_only);
    }

    #[test]
    fn very_short_specifications_are_targets() {
        assert_eq!(mount("/").target, "/");
        assert_eq!(mount("ab").target, "ab");
        assert_eq!(mount("a:").target, "a:");
    }

    #[test]
    fn what_is_refused() {
        assert_eq!(parse_volume(""), Err(VolumeError::Empty));
        assert!(matches!(
            parse_volume("ab::/b"),
            Err(VolumeError::EmptySection(_))
        ));
        assert!(matches!(
            parse_volume("src:/b:"),
            Err(VolumeError::EmptySection(_))
        ));
        assert!(matches!(
            parse_volume(":/b:ro"),
            Err(VolumeError::EmptySection(_))
        ));
        assert!(matches!(
            parse_volume("ab:/b:ro:x"),
            Err(VolumeError::TooManyColons(_))
        ));
    }

    #[test]
    fn the_source_can_be_split_off() {
        assert_eq!(bind_source("./src:/app:ro"), Some(("./src", ":/app:ro")));
        assert_eq!(bind_source(r"C:\d:/data"), Some((r"C:\d", ":/data")));
        assert_eq!(bind_source("named:/app"), None);
        assert_eq!(bind_source("/anonymous"), None);
    }
}
