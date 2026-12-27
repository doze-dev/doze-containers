//! `disk.reclaim` (`doze containers clean`): every image no container uses goes, and with `volumes` every volume
//! no container mounts; the answer says exactly what went, or with `dry_run` what would.

use std::collections::BTreeSet;
use std::sync::Arc;

use doze_containers_proto::Fault;
use doze_containers_proto::control::{DiskReclaimView, ImageGone};
use doze_fs::fs::Fs;

use super::{Engine, host};
use crate::build::classic::is_intermediate;
use crate::state::ImageRecord;

/// Each image that goes with the bytes that go with it: the layers no image that stays holds, each counted with
/// the first image that goes and holds it (images share layers).
pub(super) fn priced(gone: &[ImageRecord], kept: &[ImageRecord]) -> Vec<ImageGone> {
    let held: BTreeSet<&str> = kept
        .iter()
        .flat_map(|i| i.layers.iter().map(|l| l.chain.as_str()))
        .collect();
    let mut counted = BTreeSet::new();
    gone.iter()
        .map(|image| ImageGone {
            digest: image.digest.clone(),
            references: image
                .references
                .iter()
                .filter(|r| !is_intermediate(r))
                .cloned()
                .collect(),
            bytes: image
                .layers
                .iter()
                .filter(|l| !held.contains(l.chain.as_str()) && counted.insert(l.chain.clone()))
                .map(|l| l.blob_bytes.saturating_add(l.image_bytes))
                .sum(),
        })
        .collect()
}

impl<F: Fs> Engine<F> {
    /// `disk.reclaim {dry_run, volumes}`. Images go as one change of the state, under the engine's lock, as
    /// `rmi` takes it (no create can start using one in between). Volumes go one by one, as `docker volume prune --all`.
    /// Neither waits for a pull: what a pull under way may use stays until it ends (`images/writing.rs`).
    ///
    /// # Errors
    /// The state, the blob store or the agent refuses; what went before the refusal stays gone.
    pub fn reclaim_disk(
        self: &Arc<Self>,
        dry_run: bool,
        volumes: bool,
    ) -> Result<DiskReclaimView, Fault> {
        let images = {
            let mut inner = self.lock();
            let (gone, kept) = super::stock::unused_images(&inner);
            let priced = priced(&gone, &kept);
            if !dry_run && !gone.is_empty() {
                inner.store.images = kept;
                inner.store.save_images().map_err(host)?;
                self.deleted(&mut inner, &gone, false)?;
                for image in &gone {
                    self.announce(&mut inner, "delete", &image.config.to_string());
                }
            } else if !dry_run {
                // What no image names may be there all the same: a pull that did not end, an engine killed first.
                self.collect_or_owe(&mut inner)?;
            }
            priced
        };
        let volumes = if volumes {
            let mut unused = super::stock::unused_volumes(&self.lock());
            if !dry_run {
                let gone = self.remove_unused(unused.iter().map(|v| v.name.clone()).collect())?;
                unused.retain(|v| gone.contains(&v.name));
            }
            unused
        } else {
            Vec::new()
        };
        let bytes = images
            .iter()
            .map(|i| i.bytes)
            .chain(volumes.iter().map(|v| v.bytes))
            .sum();
        Ok(DiskReclaimView {
            dry_run,
            images,
            volumes,
            bytes,
        })
    }
}
