//! A volume that is a folder of the person's own: `docker volume create -o type=none -o o=bind -o device=/a/folder`, and
//! Compose's `driver_opts` of the same. Its data is that folder's, so a container that mounts the volume binds the folder,
//! and removing the volume leaves the folder as it is. No other option of Docker's `local` driver is taken: accepted and
//! not honoured, the data would be somewhere else than the person was told.
//!
//! On the container's record it stays a volume with its name, as Docker shows it. It is a bind wherever a start is planned
//! ([`Engine::as_binds`]). A volume an engine before this one took the options of and made on its own disk has its data there, and
//! stays there.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, Mount};

use super::{Engine, fault, resolved_ahead, rule};
use crate::config::Config;
use crate::state::VolumeRecord;

/// The folder, and whether it is only read.
#[derive(Debug, PartialEq, Eq)]
struct Folder {
    device: PathBuf,
    read_only: bool,
}

fn refused(why: &str) -> Fault {
    fault(
        ErrorCode::Invalid,
        format!(
            "Doze Containers does not make a volume with {why}: a volume is on the engine's own disk (no driver options), \
             or a folder of yours (type=none, o=bind, device=/an/absolute/path)"
        ),
    )
}

/// What the driver options ask for: nothing, or a folder.
fn folder(options: &BTreeMap<String, String>) -> Result<Option<Folder>, Fault> {
    if options.is_empty() {
        return Ok(None);
    }
    let of = |key: &str| options.get(key).map_or("", String::as_str);
    if let Some(key) = options
        .keys()
        .find(|k| !matches!(k.as_str(), "type" | "o" | "device"))
    {
        return Err(refused(&format!("the driver option {key}")));
    }
    if !matches!(of("type"), "" | "none" | "bind") {
        return Err(refused(&format!("the driver option type={}", of("type"))));
    }
    let (mut bind, mut read_only) = (false, false);
    for word in of("o").split(',').map(str::trim).filter(|w| !w.is_empty()) {
        match word {
            "bind" | "rbind" => bind = true,
            "ro" => read_only = true,
            "rw" => read_only = false,
            _ => return Err(refused(&format!("the mount option {word}"))),
        }
    }
    if !bind {
        return Err(refused("driver options and no o=bind"));
    }
    let device = PathBuf::from(of("device"));
    if !device.is_absolute() {
        return Err(refused(&format!("device={:?}", of("device"))));
    }
    Ok(Some(Folder { device, read_only }))
}

/// Holds the options of a volume that is being made to what is honoured, and its folder to the rule of what may be bound.
/// The folder may still be missing, as with Docker: the start says so.
///
/// # Errors
/// `invalid`, naming the option or the rule.
pub(crate) fn check_options(
    config: &Config,
    options: &BTreeMap<String, String>,
) -> Result<(), Fault> {
    match folder(options)? {
        Some(folder) => rule::check(
            config,
            &folder.device.display().to_string(),
            &resolved_ahead(&folder.device),
        ),
        None => Ok(()),
    }
}

/// Where the person was told that the data of `volume` is, if an engine before this one put it on its own disk all the same.
pub(crate) fn said_elsewhere(volume: &VolumeRecord) -> Option<&str> {
    let options = &volume.options;
    let device = options.get("device").filter(|d| !d.is_empty())?;
    let kept = options.get("type").is_none_or(|t| t != "tmpfs");
    (volume.in_guest && kept).then_some(device)
}

/// The bind a mount of `volume` is, if it is a folder's.
fn bind_of(volume: &VolumeRecord, mount: &Mount) -> Option<Mount> {
    let Mount::Volume {
        target,
        read_only,
        subpath,
        ..
    } = mount
    else {
        return None;
    };
    let folder = folder(&volume.options).ok()?.filter(|_| !volume.in_guest)?;
    let mut source = folder.device;
    if let Some(below) = subpath {
        source.push(below.trim_start_matches('/'));
    }
    Some(Mount::Bind {
        source: resolved_ahead(&source).display().to_string(),
        target: target.clone(),
        read_only: *read_only || folder.read_only,
        propagation: None,
    })
}

/// The folder that a mount of `volume` fills from the image if it is empty, and the image's path. None with `nocopy`, for a
/// part of the volume, and for a folder that is only read.
pub(super) fn to_fill<'a>(volume: &VolumeRecord, mount: &'a Mount) -> Option<(PathBuf, &'a str)> {
    let Mount::Volume {
        target,
        nocopy: false,
        subpath: None,
        ..
    } = mount
    else {
        return None;
    };
    let folder = folder(&volume.options).ok()?.filter(|_| !volume.in_guest)?;
    (!folder.read_only).then(|| (resolved_ahead(&folder.device), target.as_str()))
}

impl<F: Fs> Engine<F> {
    /// The volumes `request` mounts that may be folders. The folders themselves are looked at without the engine's lock: one
    /// on a network disk that does not answer would hold every other request.
    pub(super) fn with_options(
        &self,
        request: &ContainerRequest,
    ) -> BTreeMap<String, VolumeRecord> {
        let names = crate::engine::removing::named(request);
        let inner = self.lock();
        names
            .filter_map(|n| inner.store.volumes.get_key_value(n))
            .filter(|(_, v)| !v.options.is_empty())
            .map(|(n, v)| (n.clone(), v.clone()))
            .collect()
    }

    /// `request` with each volume that is a folder as the bind it is.
    pub(crate) fn as_binds(&self, request: &ContainerRequest) -> ContainerRequest {
        let volumes = self.with_options(request);
        let mut request = request.clone();
        for mount in &mut request.mounts {
            let Mount::Volume { name: Some(n), .. } = &*mount else {
                continue;
            };
            if let Some(bind) = volumes.get(n).and_then(|v| bind_of(v, mount)) {
                *mount = bind;
            }
        }
        request
    }

    /// Before a volume that is a folder is kept, or used: from then on an engine that would not use the folder does not
    /// open this data (`dataformat.rs`).
    ///
    /// # Errors
    /// `host`: the disk refuses.
    pub(crate) fn folders_are_used(&self) -> Result<(), Fault> {
        crate::dataformat::raise(&self.fs, &self.config.data).map_err(|e| fault(ErrorCode::Host, e))
    }

    /// [`Engine::as_binds`] for a start: each folder is held to the rule as it is now (a link may lead somewhere else
    /// since), and a subpath may not lead out of it.
    ///
    /// # Errors
    /// `invalid`, naming the folder and the rule; or the option, of a volume that an engine before this one took and never
    /// made: to make it now would be to put its data where nobody looks for it.
    pub(crate) fn binds_to_start(
        &self,
        request: &ContainerRequest,
    ) -> Result<ContainerRequest, Fault> {
        let volumes = self.with_options(request);
        for (name, volume) in volumes.iter().filter(|(_, v)| !v.in_guest) {
            if let Err(mut why) = folder(&volume.options) {
                why.message = format!("the volume {name}: {}", why.message);
                return Err(why);
            }
        }
        let bound = self.as_binds(request);
        let mut folders = false;
        for (was, is) in request.mounts.iter().zip(&bound.mounts) {
            let (Mount::Volume { name: Some(n), .. }, Mount::Bind { source, .. }) = (was, is)
            else {
                continue;
            };
            folders = true;
            rule::check(&self.config, source, Path::new(source))?;
            let top = volumes
                .get(n)
                .and_then(|v| folder(&v.options).ok().flatten());
            if top.is_some_and(|f| !Path::new(source).starts_with(resolved_ahead(&f.device))) {
                return Err(fault(
                    ErrorCode::Invalid,
                    format!("the subpath of the volume {n} leads out of it, to {source}"),
                ));
            }
        }
        if folders {
            self.folders_are_used()?;
        }
        Ok(bound)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn asked(options: &[(&str, &str)]) -> Result<Option<Folder>, Fault> {
        folder(
            &options
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        )
    }

    #[test]
    fn a_folder_is_taken_and_every_other_option_is_refused_by_name() {
        let at = |read_only| {
            Ok(Some(Folder {
                device: "/a/b".into(),
                read_only,
            }))
        };
        assert_eq!(asked(&[]), Ok(None));
        let given = |o| asked(&[("type", "none"), ("o", o), ("device", "/a/b")]);
        assert_eq!(given("bind"), at(false));
        assert_eq!(given("rbind,rw"), at(false));
        assert_eq!(given("bind,ro"), at(true));
        for (options, named) in [
            (
                &[
                    ("type", "nfs"),
                    ("o", "addr=10.0.0.1,rw"),
                    ("device", ":/x"),
                ][..],
                "type=nfs",
            ),
            (&[("type", "tmpfs"), ("device", "tmpfs")], "type=tmpfs"),
            (
                &[("type", "none"), ("o", "bind"), ("device", "./pgdata")],
                "./pgdata",
            ),
            (&[("type", "none"), ("o", "bind")], "device"),
            (&[("type", "none"), ("device", "/a/b")], "o=bind"),
            (
                &[("type", "none"), ("o", "bind,uid=1"), ("device", "/a/b")],
                "uid=1",
            ),
            (&[("size", "10g")], "size"),
        ] {
            let why = asked(options).unwrap_err();
            assert!(why.message.contains(named), "{options:?}: {why:?}");
        }
    }
}
