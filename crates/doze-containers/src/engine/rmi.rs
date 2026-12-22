//! Images going: `docker rmi` (a name, an image, and what a classic build left under it) and `docker builder
//! prune` (the classic builder's cache).

use std::collections::{BTreeMap, HashSet};

use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_oci::{Digest, Reference};

use super::{Engine, Inner, fault, host};
use crate::build::classic::{is_intermediate, only_intermediate};
use crate::state::images::{Collect, find, same_id, settle};
use crate::state::{DockerEvent, ImageRecord, What};

/// What `docker builder prune` asked for: see [`Engine::prune_build_cache`].
#[derive(Debug, Clone, Default)]
pub struct BuildCachePrune {
    /// Every unused entry, not only the dangling ones.
    pub all: bool,
    /// Only entries made before this (milliseconds since the epoch).
    pub older_than_ms: Option<u64>,
    /// Only entries whose id starts with one of these.
    pub ids: Vec<String>,
    /// The most the cache may hold afterwards, in bytes.
    pub keep_bytes: Option<u64>,
}

fn in_use(name: &str, image: &ImageRecord, user: &str, force: bool) -> Fault {
    let short = |s: &str| s.get(..12).unwrap_or(s).to_owned();
    let (image, user) = (short(image.config.hex()), short(user));
    let message = if force {
        format!(
            "conflict: unable to delete {image} (cannot be forced) - image is being used by a container {user}"
        )
    } else {
        format!(
            "conflict: unable to remove repository reference \"{name}\" (must force) - container {user} is using its referenced image {image}"
        )
    };
    fault(ErrorCode::Conflict, message)
}

fn user_of<F: Fs>(inner: &Inner<F>, digest: &Digest) -> Option<String> {
    inner
        .store
        .containers
        .values()
        .find(|c| c.image_digest == *digest)
        .map(|c| c.id.clone())
}

/// The build's images under one just deleted (`parent`, a config digest), taken out of the store in turn while
/// each has no name, no container uses it and no other image was built on it.
fn pruned_parents<F: Fs>(inner: &mut Inner<F>, mut parent: Option<Digest>) -> Vec<ImageRecord> {
    let mut gone = Vec::new();
    while let Some(config) = parent.take() {
        let images = &inner.store.images;
        let Some(at) = images.iter().position(|i| i.config == config) else {
            break;
        };
        let Some(candidate) = images.get(at) else {
            break;
        };
        let named = candidate.references.iter().any(|r| !is_intermediate(r));
        let used = user_of(inner, &candidate.digest).is_some();
        let built_on = images.iter().any(|i| i.parent.as_ref() == Some(&config));
        if named || used || built_on {
            break;
        }
        let image = inner.store.images.remove(at);
        parent.clone_from(&image.parent);
        gone.push(image);
    }
    gone
}

/// The bytes of an image's layers that no other image of `images` has.
fn own_bytes(images: &[ImageRecord], image: &ImageRecord) -> u64 {
    image
        .layers
        .iter()
        .filter(|l| {
            !images
                .iter()
                .any(|i| i.digest != image.digest && i.layers.iter().any(|o| o.chain == l.chain))
        })
        .map(|l| l.blob_bytes.saturating_add(l.image_bytes))
        .sum()
}

/// The configs every named image was built from, all the way down.
fn under_named(images: &[ImageRecord]) -> HashSet<Digest> {
    let mut under = HashSet::new();
    for image in images.iter().filter(|i| !only_intermediate(i)) {
        let mut parent = image.parent.as_ref();
        while let Some(config) = parent.filter(|c| under.insert((*c).clone())) {
            parent = images
                .iter()
                .find(|i| i.config == *config)
                .and_then(|i| i.parent.as_ref());
        }
    }
    under
}

/// What a builder prune deletes: each image's manifest digest and the bytes only it holds.
fn prunable<F: Fs>(inner: &Inner<F>, prune: &BuildCachePrune) -> Vec<(Digest, u64)> {
    let images = &inner.store.images;
    let used: Vec<&Digest> = inner
        .store
        .containers
        .values()
        .map(|c| &c.image_digest)
        .collect();
    let under = under_named(images);
    let wanted_id = |image: &ImageRecord| {
        prune.ids.is_empty()
            || prune.ids.iter().any(|id| {
                image
                    .config
                    .hex()
                    .starts_with(id.trim_start_matches("sha256:"))
            })
    };
    let mut candidates: Vec<(Digest, u64, u64)> = images
        .iter()
        .filter(|i| only_intermediate(i) && !used.contains(&&i.digest))
        .filter(|i| prune.all || !under.contains(&i.config))
        .filter(|i| prune.older_than_ms.is_none_or(|until| i.pulled_ms < until))
        .filter(|i| wanted_id(i))
        .map(|i| (i.digest.clone(), i.pulled_ms, own_bytes(images, i)))
        .collect();
    if let Some(keep) = prune.keep_bytes {
        // The oldest go first, while what the cache holds is over what may be kept.
        candidates.sort_by_key(|(_, at, _)| *at);
        let mut held: u64 = images
            .iter()
            .filter(|i| only_intermediate(i))
            .map(|i| own_bytes(images, i))
            .sum();
        candidates.retain(|(_, _, bytes)| {
            let over = held > keep;
            if over {
                held = held.saturating_sub(*bytes);
            }
            over
        });
    }
    candidates
        .into_iter()
        .map(|(d, _, bytes)| (d, bytes))
        .collect()
}

impl<F: Fs> Engine<F> {
    /// `image.remove`: a name is taken away; with its last name (or by its digest) the image goes, and what only
    /// it used is deleted. Answers what happened, as Docker lists it: `Untagged: ...`, `Deleted: ...`.
    ///
    /// # Errors
    /// `not-found`; `conflict` if a container uses the image.
    pub fn remove_image(&self, name: &str, force: bool) -> Result<Vec<(bool, String)>, Fault> {
        self.remove_image_pruning(name, force, true)
    }

    /// [`Engine::remove_image`], with `prune` as Moby's (its `noprune` turned round): an image a classic build
    /// made takes with it the build's images under it that nothing else needs: each parent in turn while it has
    /// no name, no container uses it and no other image was built on it. The names a build gives its steps
    /// (`doze-build-cache@...`) are not names a client sees: an image keeps them, and loses them with its last
    /// real one. The build cache's entries for what was deleted go too.
    ///
    /// # Errors
    /// As [`Engine::remove_image`].
    pub fn remove_image_pruning(
        &self,
        name: &str,
        force: bool,
        prune: bool,
    ) -> Result<Vec<(bool, String)>, Fault> {
        let _one = self
            .pulling
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut inner = self.lock();
        let image = find(&inner.store.images, name)
            .cloned()
            .ok_or_else(|| fault(ErrorCode::NotFound, format!("No such image: {name}")))?;
        let full = name
            .parse::<Reference>()
            .map(|r| r.to_string())
            .unwrap_or_default();
        let by_name = image.references.iter().any(|r| *r == full || r == name)
            || image.digest.to_string() == name;
        let others: Vec<Digest> = same_id(&inner.store.images, &image)
            .into_iter()
            .map(|i| i.digest.clone())
            .collect();
        if !by_name && !others.is_empty() {
            drop(inner);
            drop(_one);
            return self.remove_shared_id(&image, others, force, prune);
        }
        let visible: Vec<String> = image
            .references
            .iter()
            .filter(|r| !is_intermediate(r))
            .cloned()
            .collect();
        let last = !image.references.contains(&full) || visible.len() <= 1;
        if let (true, Some(user)) = (last, user_of(&inner, &image.digest)) {
            return Err(in_use(name, &image, &user, force));
        }
        let mut happened = Vec::new();
        let Some(at) = inner
            .store
            .images
            .iter()
            .position(|i| i.digest == image.digest)
        else {
            return Ok(happened);
        };
        let mut deleted = Vec::new();
        if last {
            let gone = inner.store.images.remove(at);
            happened.extend(visible.iter().map(|r| (false, r.clone())));
            let parent = gone.parent.clone().filter(|_| prune);
            deleted.push(gone);
            deleted.extend(pruned_parents(&mut inner, parent));
            happened.extend(deleted.iter().map(|i| (true, i.config.to_string())));
        } else if let Some(kept) = inner.store.images.get_mut(at) {
            kept.references.retain(|r| *r != full);
            happened.push((false, full.clone()));
        }
        inner.store.save_images().map_err(host)?;
        self.deleted(&mut inner, &deleted, false)?;
        for (deleted, what) in &happened {
            self.announce(&mut inner, if *deleted { "delete" } else { "untag" }, what);
        }
        Ok(happened)
    }

    /// An image id that names records from several repositories (one config pulled from each): Docker refuses
    /// without force, and with it deletes the image under each of them.
    fn remove_shared_id(
        &self,
        image: &ImageRecord,
        others: Vec<Digest>,
        force: bool,
        prune: bool,
    ) -> Result<Vec<(bool, String)>, Fault> {
        if !force {
            return Err(fault(
                ErrorCode::Conflict,
                format!(
                    "conflict: unable to delete {} (must be forced) - image is referenced in multiple repositories",
                    image.config.hex().get(..12).unwrap_or(image.config.hex())
                ),
            ));
        }
        let mut happened = Vec::new();
        for digest in std::iter::once(image.digest.clone()).chain(others) {
            happened.extend(self.remove_image_pruning(&digest.to_string(), force, prune)?);
        }
        Ok(happened)
    }

    /// `docker builder prune`: the classic builder's cache, the images it named only `doze-build-cache@...` that
    /// no container uses. Without `all` only the dangling ones go: those no named image was built on (a build whose
    /// image was deleted or named again, a failed build). With `all` every one goes, and so does every entry of the
    /// cache (the next build runs each step again; the images a build named stay). `older_than_ms`: only those
    /// made before it; `ids`: only those whose id starts with one of them; `keep_bytes`: the oldest first, until
    /// what is left of the cache is at most that. Answers the ids deleted and the bytes their layers freed.
    ///
    /// # Errors
    /// The state or the blob store refuses.
    pub fn prune_build_cache(&self, prune: &BuildCachePrune) -> Result<(Vec<String>, u64), Fault> {
        let _one = self
            .pulling
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut inner = self.lock();
        let doomed = prunable(&inner, prune);
        let freed: u64 = doomed.iter().map(|(_, bytes)| *bytes).sum();
        let (gone, kept): (Vec<ImageRecord>, Vec<ImageRecord>) =
            std::mem::take(&mut inner.store.images)
                .into_iter()
                .partition(|i| doomed.iter().any(|(d, _)| *d == i.digest));
        inner.store.images = kept;
        // All of the cache, with nothing narrowing it: the named images a build made are its entries no longer
        // (they keep their names), and the cache forgets every step.
        let whole = prune.all
            && prune.older_than_ms.is_none()
            && prune.ids.is_empty()
            && prune.keep_bytes.is_none();
        if whole {
            for image in &mut inner.store.images {
                if !only_intermediate(image) {
                    image.references.retain(|r| !is_intermediate(r));
                }
            }
        } else if gone.is_empty() {
            return Ok((Vec::new(), 0));
        }
        inner.store.save_images().map_err(host)?;
        self.deleted(&mut inner, &gone, whole)?;
        for image in &gone {
            self.announce(&mut inner, "delete", &image.config.to_string());
        }
        let ids = gone.iter().map(|i| i.config.hex().to_owned()).collect();
        Ok((ids, freed))
    }

    /// After images left the store: what only they used goes, and so do the build cache's entries for them (all
    /// of its entries, with `whole_cache`).
    pub(super) fn deleted(
        &self,
        inner: &mut Inner<F>,
        gone: &[ImageRecord],
        whole_cache: bool,
    ) -> Result<(), Fault> {
        if whole_cache {
            crate::build::classic::forget_all_cached(&self.fs, &self.config.state());
        }
        if gone.is_empty() {
            return Ok(());
        }
        for image in gone {
            inner.configs.remove(&image.config.to_string());
        }
        // A load that is still reading its archive has written blobs that no image names yet: they stay, and
        // the load collects what is owed when it ends (`Engine::load`).
        if inner.loads_reading > 0 {
            inner.blobs_owed = true;
            settle(
                &mut inner.store,
                self.blobs(),
                &self.config.layers(),
                Collect::Layers,
            )
            .map_err(host)?;
        } else {
            self.collect(inner)?;
        }
        let configs: Vec<String> = gone.iter().map(|i| i.config.to_string()).collect();
        crate::build::classic::forget_cached(&self.fs, &self.config.state(), &configs);
        Ok(())
    }

    /// Throws away every converted layer and every blob that nothing names.
    pub(super) fn collect(&self, inner: &mut Inner<F>) -> Result<(), Fault> {
        let links = Self::registry_links(&self.fs, &self.config.store());
        let all = Collect::All(&links);
        settle(&mut inner.store, self.blobs(), &self.config.layers(), all).map_err(host)?;
        Ok(())
    }

    pub(super) fn announce(&self, inner: &mut Inner<F>, action: &str, what: &str) {
        let attributes = BTreeMap::from([("name".to_owned(), what.to_owned())]);
        let docker = DockerEvent {
            kind: "image".into(),
            action: action.into(),
            id: what.to_owned(),
            attributes,
        };
        self.emit(inner, What::Other, Some(docker));
    }
}
