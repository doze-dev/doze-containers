//! `disk.reclaim` (`doze containers clean`): every image no container uses goes, and with `volumes` every volume
//! no container mounts; the answer says exactly what went, or with `dry_run` what would.

use std::collections::BTreeSet;
use std::sync::Arc;

use doze_containers_proto::Fault;
use doze_containers_proto::control::{DiskReclaimView, ImageGone, VolumeGone};
use doze_fs::fs::Fs;

use super::{Engine, host, volumes};
use crate::build::classic::is_intermediate;
use crate::state::ImageRecord;

/// Each image that goes with the bytes that go with it: the layers no image that stays holds, each counted with
/// the first image that goes and holds it (images share layers).
fn priced(gone: &[ImageRecord], kept: &[ImageRecord]) -> Vec<ImageGone> {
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
    /// `disk.reclaim {dry_run, volumes}`. Images go as one change of the state, under the same locks as `rmi`
    /// (no pull or create can start using one in between). Volumes go one by one, as `docker volume prune --all`.
    ///
    /// # Errors
    /// The state, the blob store or the agent refuses; what went before the refusal stays gone.
    pub fn reclaim_disk(
        self: &Arc<Self>,
        dry_run: bool,
        volumes: bool,
    ) -> Result<DiskReclaimView, Fault> {
        let images = {
            let _one = self
                .pulling
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut inner = self.lock();
            let used: BTreeSet<_> = inner
                .store
                .containers
                .values()
                .map(|c| c.image_digest.clone())
                .collect();
            let (gone, kept): (Vec<ImageRecord>, Vec<ImageRecord>) = inner
                .store
                .images
                .iter()
                .cloned()
                .partition(|i| !used.contains(&i.digest));
            let priced = priced(&gone, &kept);
            if !dry_run && !gone.is_empty() {
                inner.store.images = kept;
                inner.store.save_images().map_err(host)?;
                self.deleted(&mut inner, &gone, false)?;
                for image in &gone {
                    self.announce(&mut inner, "delete", &image.config.to_string());
                }
            }
            priced
        };
        let volumes = if volumes {
            let unused: Vec<VolumeGone> = {
                let inner = self.lock();
                inner
                    .store
                    .volumes
                    .values()
                    .filter(|v| volumes::users(&inner, &v.name).is_empty())
                    .filter(|v| !volumes::stacks_own(&v.labels))
                    .map(|v| VolumeGone {
                        name: v.name.clone(),
                        bytes: inner.volume_sizes.get(&v.name).copied().unwrap_or(0),
                        last_used_ms: inner.store.volume_used.get(&v.name).copied(),
                    })
                    .collect()
            };
            if !dry_run {
                for volume in &unused {
                    self.volume_remove(&volume.name)?;
                }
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
