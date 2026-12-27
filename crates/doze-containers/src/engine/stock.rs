//! The stock (images, volumes, the disk) as control events. The engine is the one owner of what it holds: after any
//! change to it (an image pulled, built, loaded, tagged, committed or removed; a volume made, removed or measured; a
//! container made or removed, which changes what is in use) it compares what it holds with what it last told and
//! sends the difference as `image`, `image-removed`, `volume`, `volume-removed` and `disk`. Every writer reaches
//! here, the Docker API's and the control protocol's alike, so no client has to read the lists again but on a new
//! connection. Nothing here runs on a timer.

use std::collections::{BTreeMap, BTreeSet};

use doze_containers_proto::control::{
    DiskReclaimView, DiskView, ImageView, VolumeGone, VolumeView,
};
use doze_containers_proto::labels;
use doze_fs::fs::Fs;

use super::{Engine, Inner};
use crate::state::{DockerEvent, ImageRecord, What};

/// What the engine last told of its stock.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Told {
    images: BTreeMap<String, ImageView>,
    volumes: BTreeMap<String, VolumeView>,
    /// The totals with `logs_bytes` left at 0 (logs grow by the second and are not told), and the dry run.
    disk: (DiskView, DiskReclaimView),
}

impl Told {
    /// The stock as it is now.
    pub(crate) fn of<F: Fs>(inner: &Inner<F>) -> Self {
        Self {
            images: inner
                .store
                .images
                .iter()
                .map(|i| (i.digest.to_string(), image_view(inner, i)))
                .collect(),
            volumes: volume_views(inner)
                .into_iter()
                .map(|v| (v.name.clone(), v))
                .collect(),
            disk: (disk(inner, 0), dry_run(inner)),
        }
    }
}

/// Whether a happening may have changed the stock: an image or a volume came, went or was named again, or a
/// container that may use them was made or removed.
pub(crate) fn touches(docker: Option<&DockerEvent>) -> bool {
    docker.is_some_and(|d| match d.kind.as_str() {
        "image" | "volume" => true,
        "container" => matches!(d.action.as_str(), "create" | "destroy"),
        _ => false,
    })
}

/// An image as the control protocol shows it: what it shares with others told apart from what is its own, and the
/// containers that use it (stopped ones included: [`dry_run`]'s rule).
pub(crate) fn image_view<F: Fs>(inner: &Inner<F>, image: &ImageRecord) -> ImageView {
    let elsewhere = |chain: &str| {
        inner
            .store
            .images
            .iter()
            .any(|i| i.digest != image.digest && i.layers.iter().any(|l| l.chain == chain))
    };
    let (mut unique_bytes, mut shared_bytes) = (0u64, 0u64);
    for layer in &image.layers {
        let bytes = layer.blob_bytes + layer.image_bytes;
        if elsewhere(&layer.chain) {
            shared_bytes += bytes;
        } else {
            unique_bytes += bytes;
        }
    }
    let used_by = inner
        .store
        .containers
        .values()
        .filter(|c| c.image_digest == image.digest)
        .map(|c| c.id.clone())
        .collect();
    ImageView {
        digest: image.digest.clone(),
        references: image.references.clone(),
        platform: image.platform.clone(),
        unique_bytes,
        shared_bytes,
        pulled_ms: image.pulled_ms,
        origin: image.origin.clone(),
        used_by: Some(used_by),
    }
}

/// Every volume a client may see (not the engine's own), with who mounts it and what it held when last measured.
pub(crate) fn volume_views<F: Fs>(inner: &Inner<F>) -> Vec<VolumeView> {
    inner
        .store
        .volumes
        .values()
        .filter(|v| !labels::is_managed(&v.labels))
        .map(|v| VolumeView {
            name: v.name.clone(),
            bytes: inner.volume_sizes.get(&v.name).copied().unwrap_or(0),
            used_by: super::volumes::users(inner, &v.name),
            anonymous: v.anonymous,
            labels: v.labels.clone(),
        })
        .collect()
}

/// The images no container uses (stopped ones included), and the rest: what a clean-up removes and keeps.
pub(crate) fn unused_images<F: Fs>(inner: &Inner<F>) -> (Vec<ImageRecord>, Vec<ImageRecord>) {
    let used: BTreeSet<_> = inner
        .store
        .containers
        .values()
        .map(|c| c.image_digest.clone())
        .collect();
    inner
        .store
        .images
        .iter()
        .cloned()
        .partition(|i| !used.contains(&i.digest))
}

/// The volumes a clean-up with `volumes` removes: those no container mounts, less a doze stack's and the engine's
/// own.
pub(crate) fn unused_volumes<F: Fs>(inner: &Inner<F>) -> Vec<VolumeGone> {
    inner
        .store
        .volumes
        .values()
        .filter(|v| super::volumes::users(inner, &v.name).is_empty())
        .filter(|v| !labels::stacks_own(&v.labels) && !labels::is_managed(&v.labels))
        .map(|v| VolumeGone {
            name: v.name.clone(),
            bytes: inner.volume_sizes.get(&v.name).copied().unwrap_or(0),
            last_used_ms: inner.store.volume_used.get(&v.name).copied(),
        })
        .collect()
}

/// What `disk.reclaim {dry_run, volumes: true}` answers now: its `images` alone are a clean-up without volumes.
pub(crate) fn dry_run<F: Fs>(inner: &Inner<F>) -> DiskReclaimView {
    let (gone, kept) = unused_images(inner);
    let images = super::clean::priced(&gone, &kept);
    let volumes = unused_volumes(inner);
    let bytes = images
        .iter()
        .map(|i| i.bytes)
        .chain(volumes.iter().map(|v| v.bytes))
        .sum();
    DiskReclaimView {
        dry_run: true,
        images,
        volumes,
        bytes,
    }
}

/// What the engine holds on disk, with `logs_bytes` as given (the logs are counted outside the engine's lock).
pub(crate) fn disk<F: Fs>(inner: &Inner<F>, logs_bytes: u64) -> DiskView {
    let mut seen = BTreeSet::new();
    let images_bytes = inner
        .store
        .images
        .iter()
        .flat_map(|i| i.layers.iter())
        .filter(|l| seen.insert(l.chain.as_str()))
        .map(|l| l.blob_bytes + l.image_bytes)
        .sum();
    DiskView {
        images_bytes,
        containers_bytes: inner.containers_bytes,
        volumes_bytes: inner.volumes_bytes,
        build_cache_bytes: inner.build_cache_bytes,
        logs_bytes,
        // What removing every unused image would give back: the layers no used image shares, each counted once.
        reclaimable_bytes: dry_run(inner).images.iter().map(|i| i.bytes).sum(),
    }
}

impl<F: Fs> Engine<F> {
    /// The number the next event will get.
    #[must_use]
    pub fn next_seq(&self) -> u64 {
        self.lock().store.events.next_seq()
    }

    /// `volume.list`: every volume a client may see, with what it held when last measured.
    #[must_use]
    pub fn volume_list(&self) -> Vec<VolumeView> {
        volume_views(&self.lock())
    }

    /// The disk's totals now.
    #[must_use]
    pub fn disk(&self) -> DiskView {
        let logs_bytes = self.logs.bytes();
        disk(&self.lock(), logs_bytes)
    }

    /// Tells what changed in the stock since it was last told: each image and volume that came or changed, each
    /// that went, and the disk when its totals or the dry run moved. Called with the lock held, after a change.
    pub(crate) fn retell(&self, inner: &mut Inner<F>) {
        let now = Told::of(inner);
        if inner.told == now {
            return;
        }
        let before = std::mem::replace(&mut inner.told, now.clone());
        let mut said = Vec::new();
        for (digest, view) in &now.images {
            if before.images.get(digest) != Some(view) {
                said.push(What::Image(view.clone()));
            }
        }
        for (digest, view) in &before.images {
            if !now.images.contains_key(digest) {
                said.push(What::ImageRemoved {
                    digest: view.digest.clone(),
                });
            }
        }
        for (name, view) in &now.volumes {
            if before.volumes.get(name) != Some(view) {
                said.push(What::Volume(view.clone()));
            }
        }
        for name in before.volumes.keys() {
            if !now.volumes.contains_key(name) {
                said.push(What::VolumeRemoved { name: name.clone() });
            }
        }
        if before.disk != now.disk {
            let (mut disk, reclaimable) = now.disk;
            disk.logs_bytes = self.logs.bytes();
            said.push(What::Disk { disk, reclaimable });
        }
        for what in said {
            self.emit(inner, what, None);
        }
    }
}
