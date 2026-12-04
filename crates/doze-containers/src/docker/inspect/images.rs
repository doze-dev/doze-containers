//! Images as Docker's JSON shows them.

use doze_fs::fs::Fs;
use doze_oci::Reference;
use serde_json::{Value, json};

use crate::engine::Engine;
use crate::state::ImageRecord;
use crate::util::rfc3339_ms;

/// The image a classic build made this one from, as Moby shows it; empty for any other image.
fn parent_of(image: &ImageRecord) -> String {
    image
        .parent
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default()
}

/// An image's names as Docker lists them: tags (`alpine:3.20`) and digests (`alpine@sha256:...`).
pub(crate) fn names(image: &ImageRecord) -> (Vec<String>, Vec<String>) {
    let mut tags = Vec::new();
    let mut digests = Vec::new();
    for name in &image.references {
        // An intermediate image of a classic build has no name a client sees (Moby's `<none>`).
        if crate::build::classic::is_intermediate(name) {
            continue;
        }
        let Ok(reference) = name.parse::<Reference>() else {
            continue;
        };
        let familiar = reference.familiar();
        let repository = familiar.split('@').next().unwrap_or_default();
        let repository = match repository.rsplit_once(':') {
            Some((head, tail)) if !tail.contains('/') => head,
            _ => repository,
        };
        if let Some(tag) = reference.tag() {
            tags.push(format!("{repository}:{tag}"));
        } else if reference.digest().is_none() {
            tags.push(format!("{repository}:latest"));
        }
        let pinned = format!("{repository}@{}", image.top);
        if !digests.contains(&pinned) {
            digests.push(pinned);
        }
    }
    (tags, digests)
}

fn size(image: &ImageRecord) -> u64 {
    image.layers.iter().map(|l| l.image_bytes).sum()
}

/// `GET /images/json`'s entry for one image.
pub(crate) fn image_summary<F: Fs>(engine: &Engine<F>, image: &ImageRecord) -> Value {
    let (tags, digests) = names(image);
    let config = engine.config_of(image).ok();
    let containers = engine
        .list()
        .iter()
        .filter(|c| c.image_digest == image.digest)
        .count();
    json!({
        "Id": image.config.to_string(), "ParentId": parent_of(image), "RepoTags": tags, "RepoDigests": digests,
        "Created": image.pulled_ms / 1000, "Size": size(image), "SharedSize": -1,
        "Labels": config.map(|c| c.config.labels.clone()), "Containers": containers,
    })
}

/// `GET /images/{name}/json`.
pub(crate) fn image<F: Fs>(engine: &Engine<F>, image: &ImageRecord) -> Value {
    let (tags, digests) = names(image);
    let config = engine.config_of(image).ok();
    let (created, architecture, os, runtime, layers) =
        config.as_ref().map_or_else(Default::default, |c| {
            (
                c.created.clone().unwrap_or_default(),
                c.architecture.clone(),
                c.os.clone(),
                json!(c.config),
                json!(c.rootfs.diff_ids),
            )
        });
    // What `docker commit -a -m` wrote: the config's author, and the comment of its last history entry.
    let raw: Value = engine
        .blob(&image.config)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let author = raw
        .get("author")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let comment = raw
        .get("history")
        .and_then(Value::as_array)
        .and_then(|h| h.last())
        .and_then(|h| h.get("comment"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    json!({
        "Id": image.config.to_string(), "RepoTags": tags, "RepoDigests": digests, "Parent": parent_of(image), "Comment": comment,
        "Created": created, "DockerVersion": "", "Author": author, "Architecture": architecture, "Os": os, "Size": size(image),
        "GraphDriver": { "Data": null, "Name": "erofs" }, "RootFS": { "Type": "layers", "Layers": layers },
        "Metadata": { "LastTagTime": rfc3339_ms(image.pulled_ms) }, "Config": runtime,
    })
}
