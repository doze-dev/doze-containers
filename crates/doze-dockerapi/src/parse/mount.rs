use super::bind::validate_volume_name;
use crate::body::Mount;
use crate::error::ApiError;

/// The kinds of `--mount` this engine can be asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountKind {
    /// A host path.
    Bind,
    /// A named volume.
    Volume,
    /// A volume with no name, made for this container.
    AnonymousVolume,
    /// Memory.
    Tmpfs,
    /// An image's file system, read-only.
    Image,
}

fn refuse(present: bool, field: &str) -> Result<(), String> {
    if present {
        Err(format!("field {field} must not be specified"))
    } else {
        Ok(())
    }
}

fn need_source(m: &Mount) -> Result<(), String> {
    if m.source.is_empty() {
        Err("field Source must not be empty".to_owned())
    } else {
        Ok(())
    }
}

fn absolute(path: &str) -> Result<(), String> {
    if path.starts_with('/') {
        Ok(())
    } else {
        Err(format!(
            "invalid mount path: '{}' mount path must be absolute",
            super::excerpt(path)
        ))
    }
}

fn check_target(m: &Mount) -> Result<(), String> {
    if m.target.is_empty() {
        return Err("field Target must not be empty".to_owned());
    }
    absolute(&m.target)?;
    if m.target.trim_end_matches('/').is_empty() {
        return Err("invalid specification: destination can't be '/'".to_owned());
    }
    Ok(())
}

fn check_volume(m: &Mount) -> Result<MountKind, String> {
    refuse(m.bind_options.is_some(), "BindOptions")?;
    refuse(m.tmpfs_options.is_some(), "TmpfsOptions")?;
    refuse(m.image_options.is_some(), "ImageOptions")?;
    if m.source.is_empty() {
        if m.read_only {
            return Err("must not set ReadOnly mode when using anonymous volumes".to_owned());
        }
        return Ok(MountKind::AnonymousVolume);
    }
    validate_volume_name(&m.source).map_err(|e| e.to_string())?;
    Ok(MountKind::Volume)
}

fn check(m: &Mount) -> Result<MountKind, String> {
    check_target(m)?;
    match m.r#type.as_str() {
        "bind" => {
            need_source(m)?;
            refuse(m.volume_options.is_some(), "VolumeOptions")?;
            refuse(m.tmpfs_options.is_some(), "TmpfsOptions")?;
            refuse(m.image_options.is_some(), "ImageOptions")?;
            absolute(&m.source)?;
            Ok(MountKind::Bind)
        }
        "volume" => check_volume(m),
        "tmpfs" => {
            refuse(m.bind_options.is_some(), "BindOptions")?;
            refuse(m.volume_options.is_some(), "VolumeOptions")?;
            refuse(m.image_options.is_some(), "ImageOptions")?;
            refuse(!m.source.is_empty(), "Source")?;
            Ok(MountKind::Tmpfs)
        }
        "image" => {
            need_source(m)?;
            refuse(m.bind_options.is_some(), "BindOptions")?;
            refuse(m.volume_options.is_some(), "VolumeOptions")?;
            refuse(m.tmpfs_options.is_some(), "TmpfsOptions")?;
            Ok(MountKind::Image)
        }
        "npipe" | "cluster" => Err("mount type not supported on this engine".to_owned()),
        _ => Err("mount type unknown".to_owned()),
    }
}

/// Checks one entry of `HostConfig.Mounts`, as far as it can be checked without a file system.
/// Whether a bind's source exists is the engine's question.
///
/// # Errors
/// A 400 that starts `invalid mount config for type "bind":`, as Docker's does: an empty or relative target, a
/// target of `/`, a missing or relative bind source, a source on a tmpfs, options that belong to another type,
/// a read-only anonymous volume, or a type this engine does not have.
pub fn validate_mount(mount: &Mount) -> Result<MountKind, ApiError> {
    check(mount).map_err(|why| {
        ApiError::bad_request(format!(
            "invalid mount config for type \"{}\": {why}",
            super::excerpt(&mount.r#type)
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::body::{BindOptions, TmpfsOptions, VolumeOptions};

    fn mount(kind: &str, source: &str, target: &str) -> Mount {
        Mount {
            r#type: kind.into(),
            source: source.into(),
            target: target.into(),
            ..Mount::default()
        }
    }

    #[test]
    fn accepts() {
        assert_eq!(
            validate_mount(&mount("bind", "/host", "/ctr")).unwrap(),
            MountKind::Bind
        );
        // What buildx's container driver sends.
        assert_eq!(
            validate_mount(&mount(
                "volume",
                "buildx_buildkit_doze-s2-builder0_state",
                "/var/lib/buildkit"
            ))
            .unwrap(),
            MountKind::Volume
        );
        assert_eq!(
            validate_mount(&mount("volume", "", "/data")).unwrap(),
            MountKind::AnonymousVolume
        );
        let tmpfs = Mount {
            tmpfs_options: Some(TmpfsOptions {
                size_bytes: 1 << 20,
                ..TmpfsOptions::default()
            }),
            ..mount("tmpfs", "", "/run")
        };
        assert_eq!(validate_mount(&tmpfs).unwrap(), MountKind::Tmpfs);
        assert_eq!(
            validate_mount(&mount("image", "alpine", "/img")).unwrap(),
            MountKind::Image
        );
        let bind = Mount {
            read_only: true,
            bind_options: Some(BindOptions::default()),
            ..mount("bind", "/a", "/b")
        };
        assert_eq!(validate_mount(&bind).unwrap(), MountKind::Bind);
    }

    #[test]
    fn refuses_in_dockers_words() {
        let cases = [
            (
                mount("bind", "/a", ""),
                "invalid mount config for type \"bind\": field Target must not be empty",
            ),
            (
                mount("bind", "/a", "rel"),
                "invalid mount config for type \"bind\": invalid mount path: 'rel' mount path must be absolute",
            ),
            (
                mount("bind", "", "/b"),
                "invalid mount config for type \"bind\": field Source must not be empty",
            ),
            (
                mount("bind", "rel", "/b"),
                "invalid mount config for type \"bind\": invalid mount path: 'rel' mount path must be absolute",
            ),
            (
                mount("tmpfs", "/a", "/b"),
                "invalid mount config for type \"tmpfs\": field Source must not be specified",
            ),
            (
                mount("nfs", "/a", "/b"),
                "invalid mount config for type \"nfs\": mount type unknown",
            ),
            (
                mount("", "/a", "/b"),
                "invalid mount config for type \"\": mount type unknown",
            ),
            (
                mount("bind", "/a", "/"),
                "invalid mount config for type \"bind\": invalid specification: destination can't be '/'",
            ),
        ];
        for (m, want) in cases {
            let e = validate_mount(&m).unwrap_err();
            assert_eq!((e.status(), e.to_string().as_str()), (400, want));
        }
        let wrong = Mount {
            volume_options: Some(VolumeOptions::default()),
            ..mount("bind", "/a", "/b")
        };
        assert!(
            validate_mount(&wrong)
                .unwrap_err()
                .to_string()
                .ends_with("field VolumeOptions must not be specified")
        );
        let wrong = Mount {
            bind_options: Some(BindOptions::default()),
            ..mount("volume", "vol", "/b")
        };
        assert!(
            validate_mount(&wrong)
                .unwrap_err()
                .to_string()
                .ends_with("field BindOptions must not be specified")
        );
        let anonymous_ro = Mount {
            read_only: true,
            ..mount("volume", "", "/b")
        };
        assert!(
            validate_mount(&anonymous_ro)
                .unwrap_err()
                .to_string()
                .ends_with("anonymous volumes")
        );
        assert!(validate_mount(&mount("volume", "bad/name", "/b")).is_err());
        assert!(validate_mount(&mount("npipe", "x", "/b")).is_err());
    }
}
