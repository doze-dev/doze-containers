//! A base image the engine does not have, pulled during the build with the progress lines `docker pull` shows.

use doze_dockerapi::stream::ProgressMessage;
use doze_fs::fs::Fs;
use doze_oci::{Platform, Reference};

use super::builder::{Builder, Failure, Step};
use crate::engine::PullEvent;
use crate::state::ImageRecord;

fn line(event: &PullEvent) -> Option<ProgressMessage> {
    let PullEvent::Layer {
        digest,
        state,
        bytes,
    } = event
    else {
        return None;
    };
    let id = digest.hex().get(..12).unwrap_or_default().to_owned();
    let total = i64::try_from(*bytes).unwrap_or(0);
    Some(match *state {
        "cached" => ProgressMessage::layer_status(&id, "Already exists"),
        "fetching" => ProgressMessage::layer_progress(&id, "Downloading", 0, total),
        "fetched" => ProgressMessage::layer_status(&id, "Download complete"),
        "converting" => ProgressMessage::layer_progress(&id, "Extracting", 0, total),
        _ => ProgressMessage::layer_status(&id, "Pull complete"),
    })
}

/// Pulls `reference` for `platform`, telling the client as `docker pull` would.
pub(crate) fn pull<F: Fs>(
    builder: &mut Builder<'_, F>,
    reference: &Reference,
    platform: &Platform,
) -> Step<ImageRecord> {
    let quiet = builder.request.quiet;
    let tag = reference
        .tag()
        .map_or_else(|| reference.manifest_id(), str::to_owned);
    let mut first = ProgressMessage::status(&format!("Pulling from {}", reference.repository()));
    first.id = tag;
    if !quiet {
        builder.send(&first);
    }
    let engine = std::sync::Arc::clone(builder.engine);
    let had = engine.image(&reference.to_string()).ok().map(|i| i.digest);
    // the login the client sent for this base image's registry, if it sent one
    let login = builder
        .request
        .logins
        .get(reference.endpoint_host())
        .cloned()
        .unwrap_or(doze_dockerapi::body::RegistryAuth::Anonymous);
    let pulled = engine.pull_as(
        &reference.to_string(),
        Some(platform.clone()),
        &login,
        &mut |event| {
            if let (Some(message), false) = (line(&event), quiet) {
                builder.send(&message);
            }
        },
    );
    let image = pulled.map_err(|f| Failure {
        message: crate::docker::said(&f),
        code: None,
    })?;
    if !quiet {
        builder.send(&ProgressMessage::status(&format!("Digest: {}", image.top)));
        let word = if had.as_ref() == Some(&image.digest) {
            "Image is up to date for"
        } else {
            "Downloaded newer image for"
        };
        builder.send(&ProgressMessage::status(&format!(
            "Status: {word} {}",
            reference.familiar()
        )));
    }
    Ok(image)
}
