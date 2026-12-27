//! `docker commit`: a new image from a container's writable layer, as Moby makes it. The layer is a tar of what the
//! agent's `changes` names: an added directory whole, a changed directory as itself only, a file as itself, a deleted
//! path as a whiteout (`.wh.<name>`); the contents come from `archive-get`. The config is the image's, with the
//! container's own settings over it (what `docker run` gave), then the `--change` instructions; one history entry
//! more. The container is paused while its files are read, unless asked not to be.

use std::io::Read;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use doze_containers_proto::guest::ChangeKind;
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_oci::Digest;
use serde_json::{Value, json};

use super::{Engine, fault, host};
use crate::paxrecords::{Pairs, append_xattrs, records, xattrs};

/// What `docker commit` asks.
#[derive(Debug, Clone, Default)]
pub struct CommitSpec {
    /// The name to give the image (`repo[:tag]`); none makes an image known by its id only.
    pub reference: Option<String>,
    /// `--message`.
    pub comment: String,
    /// `--author`.
    pub author: String,
    /// Pause the container while its files are read (Docker's default).
    pub pause: bool,
    /// `--change` instructions: CMD, ENTRYPOINT, ENV, EXPOSE, LABEL, USER, WORKDIR, VOLUME, STOPSIGNAL.
    pub changes: Vec<String>,
}

fn io(e: std::io::Error) -> Fault {
    fault(ErrorCode::Internal, e.to_string())
}

/// The arguments of CMD or ENTRYPOINT: a JSON array as it is, anything else through `/bin/sh -c`.
fn command(rest: &str) -> Value {
    serde_json::from_str::<Vec<String>>(rest)
        .map_or_else(|_| json!(["/bin/sh", "-c", rest]), |exec| json!(exec))
}

/// `ENV key=value ...` or `ENV key value`: replaces or adds each.
fn env_change(config: &mut serde_json::Map<String, Value>, rest: &str) {
    let mut env: Vec<String> = config
        .get("Env")
        .and_then(|e| serde_json::from_value(e.clone()).ok())
        .unwrap_or_default();
    let given: Vec<(String, String)> = if rest.contains('=') {
        rest.split_whitespace()
            .filter_map(|p| {
                p.split_once('=')
                    .map(|(k, v)| (k.to_owned(), v.trim_matches('"').to_owned()))
            })
            .collect()
    } else {
        rest.split_once(' ')
            .map(|(k, v)| vec![(k.to_owned(), v.trim().to_owned())])
            .unwrap_or_default()
    };
    for (key, value) in given {
        env.retain(|e| e.split_once('=').map_or(e.as_str(), |(k, _)| k) != key);
        env.push(format!("{key}={value}"));
    }
    config.insert("Env".into(), json!(env));
}

/// Adds `items` to the object `field` of `config` (made if it is not one).
fn object_union(
    config: &mut serde_json::Map<String, Value>,
    field: &str,
    items: Vec<(String, Value)>,
) {
    let set = config.entry(field).or_insert_with(|| json!({}));
    if !set.is_object() {
        *set = json!({});
    }
    if let Some(map) = set.as_object_mut() {
        map.extend(items);
    }
}

/// Applies one `--change` instruction to an image's `config` object.
///
/// # Errors
/// `invalid` for an instruction `docker commit` does not take, in Docker's words.
pub(crate) fn apply_change(
    config: &mut serde_json::Map<String, Value>,
    line: &str,
) -> Result<(), Fault> {
    let (word, rest) = line
        .trim()
        .split_once(char::is_whitespace)
        .unwrap_or((line.trim(), ""));
    let rest = rest.trim();
    let pairs = |rest: &str| -> Vec<(String, String)> {
        rest.split_whitespace()
            .filter_map(|p| {
                p.split_once('=')
                    .map(|(k, v)| (k.to_owned(), v.trim_matches('"').to_owned()))
            })
            .collect()
    };
    match word.to_ascii_uppercase().as_str() {
        "CMD" => drop(config.insert("Cmd".into(), command(rest))),
        "ENTRYPOINT" => drop(config.insert("Entrypoint".into(), command(rest))),
        "USER" => drop(config.insert("User".into(), json!(rest))),
        "WORKDIR" => drop(config.insert("WorkingDir".into(), json!(rest))),
        "STOPSIGNAL" => drop(config.insert("StopSignal".into(), json!(rest))),
        "ENV" => env_change(config, rest),
        "LABEL" => {
            let labels: Vec<(String, Value)> = pairs(rest)
                .into_iter()
                .map(|(k, v)| (k, json!(v)))
                .collect();
            object_union(config, "Labels", labels);
        }
        "EXPOSE" | "VOLUME" => {
            let ports = word.eq_ignore_ascii_case("EXPOSE");
            let items: Vec<String> = serde_json::from_str(rest)
                .unwrap_or_else(|_| rest.split_whitespace().map(str::to_owned).collect());
            let keys = items.into_iter().map(|i| {
                let key = if ports && !i.contains('/') {
                    format!("{i}/tcp")
                } else {
                    i
                };
                (key, json!({}))
            });
            object_union(
                config,
                if ports { "ExposedPorts" } else { "Volumes" },
                keys.collect(),
            );
        }
        _ => {
            return Err(fault(
                ErrorCode::Invalid,
                format!("{word} is not a valid change command"),
            ));
        }
    }
    Ok(())
}

impl<F: Fs> Engine<F> {
    /// Commits a container; answers the new image's id (its config's digest).
    ///
    /// # Errors
    /// `not-found` for a container or image that is not here, `invalid` for a change Docker refuses, or what the
    /// agent refuses while the files are read.
    pub fn commit(self: &Arc<Self>, name: &str, spec: &CommitSpec) -> Result<Digest, Fault> {
        let id = self.resolve(name)?;
        let record = self.inspect(&id)?;
        let running = self.pid_of(&id) != 0;
        let pause = spec.pause && running && record.phase != crate::state::Phase::Paused;
        if pause {
            self.pause(&id, true)?;
        }
        let layer = self.layer_tar(&id);
        if pause {
            let _ = self.pause(&id, false);
        }
        let layer = layer?;
        self.commit_image(&record, &layer, spec)
    }

    /// The writable layer as a tar (also a classic build's RUN layer).
    pub(crate) fn layer_tar(self: &Arc<Self>, id: &str) -> Result<Vec<u8>, Fault> {
        // One hold for the whole reading: each file below takes its own, and between two of them a VM with no
        // warm window would stop and boot again.
        let _held = self.hold_vm()?;
        let mut changes = self.changes(id)?;
        changes.sort_by(|a, b| a.path.cmp(&b.path));
        let mut out = tar::Builder::new(Vec::new());
        out.mode(tar::HeaderMode::Complete);
        let mut whole: Vec<String> = Vec::new();
        for change in &changes {
            if whole
                .iter()
                .any(|w| change.path.starts_with(&format!("{w}/")))
            {
                continue;
            }
            let rel = change.path.trim_start_matches('/');
            let parent = Path::new(rel)
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default();
            if change.kind == ChangeKind::Deleted {
                let base = Path::new(rel)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(tar::EntryType::Regular);
                header.set_size(0);
                header.set_mode(0o644);
                out.append_data(
                    &mut header,
                    parent.join(format!(".wh.{base}")),
                    std::io::empty(),
                )
                .map_err(io)?;
                continue;
            }
            let (stat, stream) = self.archive_get(id, &change.path)?;
            let dir = stat.mode & 0o170_000 == 0o040_000;
            if dir && change.kind == ChangeKind::Added {
                whole.push(change.path.clone());
            }
            let only_itself = dir && change.kind == ChangeKind::Modified;
            copy_entries(stream, &parent, only_itself, &mut out)?;
        }
        out.into_inner().map_err(io)
    }

    /// The image made of the container's image and `layer`.
    fn commit_image(
        &self,
        record: &crate::state::ContainerRecord,
        layer: &[u8],
        spec: &CommitSpec,
    ) -> Result<Digest, Fault> {
        let base = self
            .lock()
            .store
            .images
            .iter()
            .find(|i| i.digest == record.image_digest)
            .cloned()
            .ok_or_else(|| {
                fault(
                    ErrorCode::NotFound,
                    format!("No such image: {}", record.image),
                )
            })?;
        // From the first blob to the image's record: nothing collects the blobs between.
        let held = self.writing();
        let layer_digest = self.blobs().put(layer).map_err(host)?;
        let config = self.committed_config(&base.config, record, &layer_digest, spec)?;
        let config_bytes =
            serde_json::to_vec(&config).map_err(|e| fault(ErrorCode::Internal, e.to_string()))?;
        let config_digest = self.blobs().put(&config_bytes).map_err(host)?;
        let mut manifest: Value = serde_json::from_slice(&self.blob(&base.digest)?)
            .map_err(|e| fault(ErrorCode::Internal, e.to_string()))?;
        let object = manifest
            .as_object_mut()
            .ok_or_else(|| fault(ErrorCode::Internal, "the manifest is not an object"))?;
        object.insert("config".into(), json!({ "mediaType": "application/vnd.oci.image.config.v1+json", "digest": config_digest.to_string(), "size": config_bytes.len() }));
        object.insert("mediaType".into(), json!(doze_oci::OCI_MANIFEST));
        if let Some(layers) = manifest.get_mut("layers").and_then(Value::as_array_mut) {
            layers.push(json!({ "mediaType": "application/vnd.oci.image.layer.v1.tar", "digest": layer_digest.to_string(), "size": layer.len() }));
        }
        let manifest_bytes =
            serde_json::to_vec(&manifest).map_err(|e| fault(ErrorCode::Internal, e.to_string()))?;
        let manifest_digest = self.blobs().put(&manifest_bytes).map_err(host)?;
        let name = spec
            .reference
            .clone()
            .unwrap_or_else(|| format!("{}@{manifest_digest}", crate::state::COMMITTED));
        self.adopt_written(&held, &name, &manifest_digest, (None, "committed"))?;
        Ok(config_digest)
    }

    /// The image config of a commit: the image's, the container's settings over it, the changes, one more layer and
    /// history entry.
    fn committed_config(
        &self,
        base: &Digest,
        record: &crate::state::ContainerRecord,
        layer_digest: &Digest,
        spec: &CommitSpec,
    ) -> Result<Value, Fault> {
        let mut config: Value = serde_json::from_slice(&self.blob(base)?)
            .map_err(|e| fault(ErrorCode::Internal, e.to_string()))?;
        let now = crate::util::rfc3339_ms(crate::util::now_ms());
        {
            let image = config
                .as_object_mut()
                .ok_or_else(|| fault(ErrorCode::Internal, "the image config is not an object"))?;
            let inner = image.entry("config").or_insert_with(|| json!({}));
            if let Some(inner) = inner.as_object_mut() {
                let given = record.docker.as_ref().and_then(Value::as_object);
                for key in [
                    "Cmd",
                    "Entrypoint",
                    "Env",
                    "WorkingDir",
                    "User",
                    "ExposedPorts",
                    "Labels",
                    "Volumes",
                    "StopSignal",
                ] {
                    if let Some(value) = given.and_then(|g| g.get(key)).filter(|v| !v.is_null()) {
                        inner.insert(key.to_owned(), value.clone());
                    }
                }
                for change in &spec.changes {
                    apply_change(inner, change)?;
                }
            }
            image.insert("created".into(), json!(now));
            if !spec.author.is_empty() {
                image.insert("author".into(), json!(spec.author));
            }
            if let Some(ids) = image
                .entry("rootfs")
                .or_insert_with(|| json!({"type": "layers", "diff_ids": []}))
                .get_mut("diff_ids")
                .and_then(Value::as_array_mut)
            {
                ids.push(json!(layer_digest.to_string()));
            }
            let history = image.entry("history").or_insert_with(|| json!([]));
            if let Some(history) = history.as_array_mut() {
                history.push(json!({ "created": now, "author": spec.author, "comment": spec.comment, "created_by": "docker commit" }));
            }
        }
        Ok(config)
    }
}

/// Copies the entries of an `archive-get` stream into `out`, under `parent`, with their extended attributes; with
/// `only_itself`, the first entry.
fn copy_entries(
    stream: impl Read,
    parent: &Path,
    only_itself: bool,
    out: &mut tar::Builder<Vec<u8>>,
) -> Result<(), Fault> {
    let mut archive = tar::Archive::new(stream);
    // Raw: the extended headers come as entries of their own, whose records are read here (`paxrecords`).
    let mut said = Said::default();
    for entry in archive.entries().map_err(io)?.raw(true) {
        let mut entry = entry.map_err(io)?;
        if entry.header().entry_type() == tar::EntryType::XHeader {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).map_err(io)?;
            said = Said(records(&bytes));
            continue;
        }
        let said = std::mem::take(&mut said);
        let path = match said.path(b"path") {
            Some(path) => parent.join(path),
            None => parent.join(entry.path().map_err(io)?),
        };
        let mut header = entry.header().clone();
        if let Some(uid) = said.number(b"uid") {
            header.set_uid(uid);
        }
        if let Some(gid) = said.number(b"gid") {
            header.set_gid(gid);
        }
        if said.number(b"size").is_some() {
            let why = format!(
                "{}: a file this large cannot be kept in an image",
                path.display()
            );
            return Err(fault(ErrorCode::Unsupported, why));
        }
        append_xattrs(out, &xattrs(&said.0)).map_err(io)?;
        match header.entry_type() {
            tar::EntryType::Symlink | tar::EntryType::Link => {
                let target = match said.path(b"linkpath") {
                    Some(target) => target,
                    None => entry
                        .link_name()
                        .map_err(io)?
                        .map(|t| t.into_owned())
                        .unwrap_or_default(),
                };
                // A hard link names a path in the same archive, which moved under `parent` with everything else.
                let target = if header.entry_type() == tar::EntryType::Link {
                    parent.join(target)
                } else {
                    target
                };
                out.append_link(&mut header, &path, &target).map_err(io)?;
            }
            _ => out
                .append_data(&mut header, &path, &mut entry)
                .map_err(io)?,
        }
        if only_itself {
            break;
        }
    }
    Ok(())
}

/// What an extended header said of the entry after it.
#[derive(Default)]
struct Said(Pairs);

impl Said {
    fn of(&self, name: &[u8]) -> Option<&[u8]> {
        let found = self.0.iter().rev().find(|(n, _)| n == name);
        found.map(|(_, value)| value.as_slice())
    }

    fn path(&self, name: &[u8]) -> Option<PathBuf> {
        let bytes = self.of(name)?;
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
    }

    fn number(&self, name: &[u8]) -> Option<u64> {
        std::str::from_utf8(self.of(name)?).ok()?.parse().ok()
    }
}
