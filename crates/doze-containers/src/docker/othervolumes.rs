//! Volumes a create takes from elsewhere: every mount of another container (`--volumes-from`), and a new volume's
//! labels, which a client may send with the mount.

use std::collections::BTreeMap;
use std::sync::Arc;

use doze_dockerapi::ApiError;
use doze_dockerapi::body::HostConfig;
use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, Mount};

use super::api_error;
use crate::engine::Engine;

/// Splits `name[:mode]`: the container, and whether its mounts are taken read-only.
fn source(text: &str) -> Result<(&str, bool), ApiError> {
    let (name, mode) = text.split_once(':').unwrap_or((text, ""));
    if name.is_empty() {
        let message = format!("malformed volumes-from specification: {text}");
        return Err(ApiError::BadRequest(message));
    }
    let mut read_only = false;
    for word in mode.split(',').filter(|w| !w.is_empty()) {
        match word {
            "ro" => read_only = true,
            "rw" | "z" | "Z" => {}
            _ => return Err(ApiError::BadRequest(format!("invalid mode: {mode}"))),
        }
    }
    Ok((name, read_only))
}

/// `mount` as the container that takes it over has it: its volume by name, nothing copied from this image. A tmpfs
/// is one container's own.
fn taken(mount: &Mount, only_read: bool) -> Option<Mount> {
    let mut mount = mount.clone();
    match &mut mount {
        Mount::Bind { read_only, .. } => *read_only |= only_read,
        Mount::Volume {
            read_only, nocopy, ..
        } => {
            *read_only |= only_read;
            *nocopy = true;
        }
        Mount::Tmpfs { .. } => return None,
    }
    Some(mount)
}

/// Adds the mounts of the containers `host.volumes_from` names to `request`. As under Docker, a later container's
/// mount wins over an earlier one's at the same path, the request's own mounts win over both, and only an unnamed
/// volume gives way.
///
/// # Errors
/// 400 for a container that is not there, or a mode that is none.
pub(super) fn take<F: Fs>(
    engine: &Arc<Engine<F>>,
    host: &HostConfig,
    request: &mut ContainerRequest,
) -> Result<(), ApiError> {
    let mut all: Vec<Mount> = Vec::new();
    for text in &host.volumes_from {
        let (name, read_only) = source(text)?;
        let from = engine
            .inspect(name)
            .map_err(|_| ApiError::BadRequest(format!("No such container: {name}")))?;
        for mount in &from.request.mounts {
            if let Some(mount) = taken(mount, read_only) {
                all.retain(|m| m.target() != mount.target());
                all.push(mount);
            }
        }
    }
    let unnamed = |m: &Mount| matches!(m, Mount::Volume { name: None, .. });
    for mount in all {
        let target = mount.target().to_owned();
        let own = |m: &Mount| m.target() == target && !unnamed(m);
        if request.mounts.iter().any(own) || request.tmpfs.contains_key(&target) {
            continue;
        }
        request.mounts.retain(|m| m.target() != target);
        request.mounts.push(mount);
    }
    Ok(())
}

/// Makes each named volume that a `--mount` gives labels for and that is not there yet, with its labels: a clean-up
/// by label (Testcontainers' Ryuk) finds it.
///
/// # Errors
/// A name that is no volume's.
pub(super) fn label<F: Fs>(engine: &Arc<Engine<F>>, host: &HostConfig) -> Result<(), ApiError> {
    for mount in &host.mounts {
        let labels = mount.volume_options.as_ref().map(|o| &o.labels);
        if let Some(labels) = labels.filter(|l| !l.is_empty())
            && mount.r#type == "volume"
            && !mount.source.is_empty()
        {
            engine
                .volume_create(Some(mount.source.clone()), labels.clone(), BTreeMap::new())
                .map_err(api_error)?;
        }
    }
    Ok(())
}
