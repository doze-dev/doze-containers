//! A step's image: the parent's config with the step's changes, one history entry more, and the step's layer (an
//! uncompressed tar, whose digest is its diff id) when it made one; written to the blob store and made runnable
//! as any loaded image is. Each is named `doze-build-cache@<manifest>` so that it is kept for the cache and hidden
//! from `docker images` (shown with `-a`), as Moby keeps its intermediate images.

use std::sync::Arc;

use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use serde_json::{Value, json};

use crate::engine::{Engine, fault, host};
use crate::state::ImageRecord;

/// The repository intermediate images are named in.
pub const INTERMEDIATE: &str = "doze-build-cache";

/// Whether a full reference names an intermediate image of a build.
#[must_use]
pub fn is_intermediate(reference: &str) -> bool {
    reference
        .split('@')
        .next()
        .is_some_and(|r| r == INTERMEDIATE || r.ends_with(&format!("/library/{INTERMEDIATE}")))
}

/// Whether an image is known only as an intermediate of a build.
#[must_use]
pub fn only_intermediate(image: &ImageRecord) -> bool {
    !image.references.is_empty() && image.references.iter().all(|r| is_intermediate(r))
}

fn internal(e: impl std::fmt::Display) -> Fault {
    fault(ErrorCode::Internal, e.to_string())
}

/// The config of a `FROM scratch` stage: nothing but the default `PATH`, as Moby gives it.
pub(crate) fn scratch_config(platform: &doze_oci::Platform) -> Value {
    let mut config = json!({
        "architecture": platform.arch,
        "os": platform.os,
        "config": { "Env": ["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"] },
        "rootfs": { "type": "layers", "diff_ids": [] },
        "history": [],
    });
    if !platform.variant.is_empty()
        && let Some(object) = config.as_object_mut()
    {
        object.insert("variant".into(), json!(platform.variant));
    }
    config
}

/// An image's config document.
///
/// # Errors
/// The blob is not there or not JSON.
pub(crate) fn config_of<F: Fs>(engine: &Engine<F>, image: &ImageRecord) -> Result<Value, Fault> {
    serde_json::from_slice(&engine.blob(&image.config)?).map_err(internal)
}

/// The `config` object of an image config, made if it is not one; `None` if the document is not an object.
pub(crate) fn runtime(config: &mut Value) -> Option<&mut serde_json::Map<String, Value>> {
    let entry = config
        .as_object_mut()?
        .entry("config")
        .or_insert_with(|| json!({}));
    if !entry.is_object() {
        *entry = json!({});
    }
    entry.as_object_mut()
}

/// Writes one step's image: `config` (already changed by the step) gets its time, the history entry and the
/// layer; the manifest is the parent's layers and this one.
///
/// # Errors
/// The blob store or the conversion of the layer refuses.
pub(crate) fn commit<F: Fs>(
    engine: &Arc<Engine<F>>,
    parent: Option<&ImageRecord>,
    mut config: Value,
    layer: Option<&[u8]>,
    created_by: &str,
) -> Result<(ImageRecord, Value), Fault> {
    let now = crate::util::rfc3339_nanos(crate::util::now_nanos());
    // From the first blob to the image's record: nothing collects the blobs between.
    let held = engine.writing();
    let layer_digest = match layer {
        Some(bytes) => Some(engine.blobs().put(bytes).map_err(host)?),
        None => None,
    };
    {
        let object = config
            .as_object_mut()
            .ok_or_else(|| internal("the image config is not an object"))?;
        object.insert("created".into(), json!(now));
        let mut entry = serde_json::Map::new();
        entry.insert("created".into(), json!(now));
        entry.insert("created_by".into(), json!(created_by));
        if layer.is_none() {
            entry.insert("empty_layer".into(), json!(true));
        }
        let entry = Value::Object(entry);
        match object.get_mut("history").and_then(Value::as_array_mut) {
            Some(history) => history.push(entry),
            None => drop(object.insert("history".into(), json!([entry]))),
        }
        if let Some(digest) = &layer_digest {
            let rootfs = object
                .entry("rootfs")
                .or_insert_with(|| json!({ "type": "layers", "diff_ids": [] }));
            match rootfs.get_mut("diff_ids").and_then(Value::as_array_mut) {
                Some(ids) => ids.push(json!(digest.to_string())),
                None => {
                    if let Some(rootfs) = rootfs.as_object_mut() {
                        rootfs.insert("diff_ids".into(), json!([digest.to_string()]));
                    }
                }
            }
        }
    }
    let config_bytes = serde_json::to_vec(&config).map_err(internal)?;
    let config_digest = engine.blobs().put(&config_bytes).map_err(host)?;
    let mut layers: Vec<Value> = match parent {
        Some(image) => serde_json::from_slice::<Value>(&engine.blob(&image.digest)?)
            .map_err(internal)?
            .get("layers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        None => Vec::new(),
    };
    if let (Some(digest), Some(bytes)) = (&layer_digest, layer) {
        layers.push(json!({ "mediaType": "application/vnd.oci.image.layer.v1.tar", "digest": digest.to_string(), "size": bytes.len() }));
    }
    let manifest = json!({
        "schemaVersion": 2,
        "mediaType": doze_oci::OCI_MANIFEST,
        "config": { "mediaType": "application/vnd.oci.image.config.v1+json", "digest": config_digest.to_string(), "size": config_bytes.len() },
        "layers": layers,
    });
    let manifest_bytes = serde_json::to_vec(&manifest).map_err(internal)?;
    let manifest_digest = engine.blobs().put(&manifest_bytes).map_err(host)?;
    let record = engine.adopt_written(
        &held,
        &format!("{INTERMEDIATE}@{manifest_digest}"),
        &manifest_digest,
        (parent.map(|p| p.config.clone()), "built"),
    )?;
    Ok((record, config))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intermediate_names() {
        assert!(is_intermediate(
            "docker.io/library/doze-build-cache@sha256:00"
        ));
        assert!(is_intermediate("doze-build-cache@sha256:00"));
        assert!(!is_intermediate("docker.io/library/app:1"));
        assert!(!is_intermediate(
            "docker.io/library/doze-build-cache-x@sha256:00"
        ));
    }

    #[test]
    fn a_scratch_config_has_the_default_path() {
        let config = scratch_config(&doze_oci::Platform::new("linux", "arm64", ""));
        assert_eq!(
            config["config"]["Env"][0],
            "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
        );
        assert_eq!(config["architecture"], "arm64");
    }
}
