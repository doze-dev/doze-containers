use super::names::is_restricted_name;
use crate::error::ApiError;

/// What a `-v` string mounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindSource {
    /// An absolute path on the host.
    HostPath(String),
    /// A named volume, created if it does not exist.
    Volume(String),
    /// Nothing before the colon: a new anonymous volume.
    Anonymous,
}

/// The SELinux relabelling a `-v` string asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selinux {
    /// `z`: a label shared between containers.
    Shared,
    /// `Z`: a label private to this container.
    Private,
}

/// One entry of `HostConfig.Binds`, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bind {
    /// What is mounted.
    pub source: BindSource,
    /// Where in the container.
    pub target: String,
    /// `ro`.
    pub read_only: bool,
    /// `shared`, `rshared`, `slave`, `rslave`, `private` or `rprivate`, if one was given.
    pub propagation: Option<String>,
    /// `z` or `Z`, if one was given.
    pub selinux: Option<Selinux>,
    /// `nocopy`: do not copy the image's content into a new volume.
    pub no_copy: bool,
}

fn invalid(spec: &str, why: &str) -> ApiError {
    ApiError::bad_request(format!(
        "invalid volume specification: '{}': {why}",
        super::excerpt(spec)
    ))
}

fn is_windows_path(spec: &str) -> bool {
    let mut bytes = spec.bytes();
    let drive = bytes.next().is_some_and(|b| b.is_ascii_alphabetic());
    drive && bytes.next() == Some(b':') && matches!(bytes.next(), Some(b'\\' | b'/'))
}

#[derive(Default)]
struct Mode {
    read_only: Option<bool>,
    propagation: Option<String>,
    selinux: Option<Selinux>,
    no_copy: bool,
    consistency: bool,
}

/// Reads a mode such as `ro,z`. `None` when a word is unknown or one kind of option is given twice.
fn parse_mode(mode: &str) -> Option<Mode> {
    let mut m = Mode::default();
    for word in mode.split(',') {
        let fresh = match word {
            "ro" | "rw" => m.read_only.replace(word == "ro").is_none(),
            "z" => m.selinux.replace(Selinux::Shared).is_none(),
            "Z" => m.selinux.replace(Selinux::Private).is_none(),
            "shared" | "rshared" | "slave" | "rslave" | "private" | "rprivate" => {
                m.propagation.replace(word.to_owned()).is_none()
            }
            "nocopy" => !std::mem::replace(&mut m.no_copy, true),
            // Hints from Docker Desktop for Mac; accepted and without meaning.
            "consistent" | "cached" | "delegated" => !std::mem::replace(&mut m.consistency, true),
            _ => false,
        };
        if !fresh {
            return None;
        }
    }
    Some(m)
}

/// Checks a volume name: `[a-zA-Z0-9][a-zA-Z0-9_.-]+`, so at least two characters.
///
/// # Errors
/// A 400 in Docker's words.
pub fn validate_volume_name(name: &str) -> Result<(), ApiError> {
    if is_restricted_name(name) {
        return Ok(());
    }
    Err(ApiError::bad_request(format!(
        "\"{}\" includes invalid characters for a local volume name, only \"[a-zA-Z0-9][a-zA-Z0-9_.-]\" are allowed. If you intended to pass a host directory, use absolute path",
        super::excerpt(name)
    )))
}

/// Reads one `-v` string: `/host:/ctr`, `/host:/ctr:ro,z`, `name:/ctr`, `/ctr`, `/ctr:ro`.
///
/// Windows paths (`C:\data:/data`) are recognised and refused: this engine runs Linux containers from a Unix host.
///
/// # Errors
/// A 400 for a Windows path, a relative host path, a bad volume name, a target that is not an absolute path
/// or is `/`, an unknown or repeated mode, or too many colons.
pub fn parse_bind(spec: &str) -> Result<Bind, ApiError> {
    if is_windows_path(spec) {
        return Err(invalid(spec, "Windows paths are not supported"));
    }
    let parts: Vec<&str> = spec.split(':').collect();
    let (source, target, mode) = match parts.as_slice() {
        [target] => (None, *target, None),
        // `/ctr:ro` is an anonymous volume with a mode; `a:/ctr` is a source and a target.
        [first, second] if parse_mode(second).is_some() && first.starts_with('/') => {
            (None, *first, Some(*second))
        }
        [source, target] => (Some(*source), *target, None),
        [source, target, mode] => (Some(*source), *target, Some(*mode)),
        _ => return Err(invalid(spec, "too many colons")),
    };
    let mode = match mode {
        Some(text) => parse_mode(text).ok_or_else(|| invalid(spec, "invalid mode"))?,
        None => Mode::default(),
    };
    if !target.starts_with('/') {
        return Err(invalid(spec, "mount path must be absolute"));
    }
    if target.trim_end_matches('/').is_empty() {
        return Err(invalid(spec, "destination can't be '/'"));
    }
    let source = match source {
        None => BindSource::Anonymous,
        Some("") => return Err(invalid(spec, "empty source")),
        Some(path) if path.starts_with('/') => BindSource::HostPath(path.to_owned()),
        Some(name) => {
            validate_volume_name(name)?;
            BindSource::Volume(name.to_owned())
        }
    };
    Ok(Bind {
        source,
        target: target.to_owned(),
        read_only: mode.read_only.unwrap_or(false),
        propagation: mode.propagation,
        selinux: mode.selinux,
        no_copy: mode.no_copy,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bind(s: &str) -> Bind {
        parse_bind(s).unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    #[test]
    fn shapes() {
        let b = bind("/host/dir:/ctr");
        assert_eq!(b.source, BindSource::HostPath("/host/dir".into()));
        assert_eq!(
            (b.target.as_str(), b.read_only, b.selinux, b.no_copy),
            ("/ctr", false, None, false)
        );
        let b = bind("/host:/ctr:ro,z");
        assert!(b.read_only);
        assert_eq!(b.selinux, Some(Selinux::Shared));
        let b = bind("doze-s2-vol:/data:rw,Z,rshared,nocopy");
        assert_eq!(b.source, BindSource::Volume("doze-s2-vol".into()));
        assert_eq!(
            (b.read_only, b.selinux, b.propagation.as_deref(), b.no_copy),
            (false, Some(Selinux::Private), Some("rshared"), true)
        );
        assert_eq!(bind("/data").source, BindSource::Anonymous);
        let b = bind("/data:ro");
        assert_eq!(
            (b.source, b.target.as_str(), b.read_only),
            (BindSource::Anonymous, "/data", true)
        );
        assert_eq!(
            bind("/var/run/docker.sock:/var/run/docker.sock").source,
            BindSource::HostPath("/var/run/docker.sock".into())
        );
        assert!(!bind("/a:/b:cached").read_only);
        // A volume called `ro` is a volume, not a mode.
        assert_eq!(bind("ro:/x").source, BindSource::Volume("ro".into()));
    }

    #[test]
    fn refuses() {
        for bad in [
            "",
            ":",
            "/a:",
            ":/b",
            "/a:b",
            "/a:/",
            "/a://",
            "/",
            "./rel:/b",
            "../rel:/b",
            "rel/path:/b",
            "a:/b",
            "-a:/b",
            "/a:/b:fast",
            "/a:/b:ro,rw",
            "/a:/b:z,Z",
            "/a:/b:ro,",
            "/a:/b:shared,private",
            "/a:/b:ro:extra",
            "relative",
        ] {
            assert_eq!(parse_bind(bad).unwrap_err().status(), 400, "{bad}");
        }
    }

    #[test]
    fn windows_paths_are_named_as_unsupported() {
        for spec in [r"C:\data:/data", "c:/data:/data", r"D:\a:C:\b:ro"] {
            let e = parse_bind(spec).unwrap_err();
            assert!(
                e.to_string().contains("Windows paths are not supported"),
                "{spec}: {e}"
            );
        }
    }

    #[test]
    fn volume_names() {
        for good in [
            "ab",
            "doze-s2c_cachedata",
            "buildx_buildkit_doze-s2-builder0_state",
            "a.b",
        ] {
            validate_volume_name(good).unwrap();
        }
        for bad in ["", "a", "a/b", ".a", "a b", "a:b"] {
            assert!(validate_volume_name(bad).is_err(), "{bad}");
        }
    }
}
