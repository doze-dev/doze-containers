//! Images that reach the store without a pull: pushed to the engine's registry, loaded, or made by a build
//! step. Their layers are converted and they are recorded; nothing is fetched.

use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_oci::{Digest, Platform, Reference};

use crate::engine::{Engine, fault};
use crate::state::ImageRecord;
use crate::util::now_ms;

/// The hold of a writer of blobs ([`Engine::writing`]).
pub(crate) struct Writing<'a>(#[allow(dead_code)] std::sync::MutexGuard<'a, ()>);

impl<F: Fs> Engine<F> {
    /// An image whose documents and layers are all in the store already (it was pushed to the engine's registry,
    /// or loaded) is made runnable: its layers are converted and it is recorded under `reference`. Nothing is
    /// fetched. `origin` is how it came (`loaded`, `committed`, `pushed`), as `ImageView::origin` says it.
    ///
    /// # Errors
    /// `not-found` if something of it is not in the store; `registry` if it is not an image for this platform.
    pub fn adopt_image(
        &self,
        reference: &str,
        top: &Digest,
        origin: &'static str,
    ) -> Result<ImageRecord, Fault> {
        self.adopt_came(reference, top, None, origin)
    }

    fn adopt_came(
        &self,
        reference: &str,
        top: &Digest,
        parent: Option<Digest>,
        origin: &'static str,
    ) -> Result<ImageRecord, Fault> {
        let held = self.writing();
        self.adopt_written(&held, reference, top, (parent, origin))
    }

    /// The fence between whoever writes an image's blobs and the collector of blobs no image names. A blob is
    /// written before any image names it, and an image removed meanwhile (`docker rmi`, a prune) collects every
    /// blob no image names: a load, a commit or a build step that wrote its blobs first then failed "not found"
    /// with no word on why. A writer holds this from before its first blob until its image is recorded
    /// ([`Engine::adopt_written`]); the collector runs under the same lock, as a pull does.
    pub(crate) fn writing(&self) -> Writing<'_> {
        Writing(
            self.pulling
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    /// [`Engine::adopt_image`] by a writer that holds the fence since before its first blob; `came` is the
    /// image it was made from, if a build step, and how it came.
    ///
    /// # Errors
    /// As [`Engine::adopt_image`].
    pub(crate) fn adopt_written(
        &self,
        _held: &Writing<'_>,
        reference: &str,
        top: &Digest,
        (parent, origin): (Option<Digest>, &'static str),
    ) -> Result<ImageRecord, Fault> {
        use doze_oci::{ImageConfig, Manifest};
        let parsed: Reference = reference
            .parse()
            .map_err(|_| fault(ErrorCode::Invalid, "invalid reference format"))?;
        let read = |digest: &Digest| {
            self.blobs()
                .read(digest, doze_oci::MAX_MANIFEST_BYTES)
                .map_err(|e| fault(ErrorCode::NotFound, e.to_string()))
        };
        let registry = |e: doze_oci::Error| fault(ErrorCode::Registry, e.to_string());
        let (manifest_digest, manifest) =
            match Manifest::parse(&read(top)?, None).map_err(registry)? {
                Manifest::Image(manifest) => (top.clone(), manifest),
                Manifest::Index(index) => {
                    // An index with one image (a build for another platform, `--platform linux/amd64` on
                    // arm64, and its attestations) is that image: it runs here through Rosetta or QEMU.
                    let images: Vec<_> = index
                        .manifests
                        .iter()
                        .filter(|d| !d.is_attestation() && d.platform.is_some())
                        .collect();
                    let only = || {
                        (images.len() == 1)
                            .then(|| images.first().copied())
                            .flatten()
                    };
                    let chosen = index
                        .select(&Platform::host_linux())
                        .or_else(only)
                        .ok_or_else(|| {
                            fault(
                                ErrorCode::Registry,
                                "no image for this platform in the index",
                            )
                        })?;
                    match Manifest::parse(&read(&chosen.digest)?, None).map_err(registry)? {
                        Manifest::Image(manifest) => (chosen.digest.clone(), manifest),
                        Manifest::Index(_) => {
                            return Err(fault(ErrorCode::Registry, "an index inside an index"));
                        }
                    }
                }
            };
        let config = ImageConfig::parse(&read(&manifest.config.digest)?).map_err(registry)?;
        let mut converter = self.converter()?;
        for layer in &manifest.layers {
            converter.layer(&layer.digest, &mut |_| {});
        }
        if let Some(why) = converter.failed {
            return Err(why);
        }
        let pulled = doze_oci::Pulled {
            top: top.clone(),
            manifest_digest,
            manifest,
            config,
        };
        self.pulled(
            reference,
            &parsed,
            pulled,
            converter.done,
            (parent, Some(origin)),
        )
    }

    /// The registry is about to be asked whether a repository has a blob: if it is a blob of one of the engine's
    /// images, the repository is given it, so that a push of an image the engine has sends no layer.
    pub fn offer_blob(&self, name: &str, digest: &str) {
        let Ok(digest) = digest.parse::<Digest>() else {
            return;
        };
        let held = self
            .lock()
            .store
            .images
            .iter()
            .any(|i| i.config == digest || i.layers.iter().any(|l| l.blob == digest));
        if !held
            || !matches!(self.blobs().size(&digest), Ok(Some(_)))
            || self.registry.create_repository(name).is_err()
        {
            return;
        }
        // The registry's own link file (`doze-oci-registry`'s layout notes): `repos/<sha256 of the name>/blobs/<algorithm>.<hex>`.
        let repo = Digest::of(name.as_bytes());
        let link = self
            .config
            .store()
            .join("repos")
            .join(repo.hex())
            .join("blobs")
            .join(format!("{}.{}", digest.algorithm().name(), digest.hex()));
        if self.fs.stat(&link).is_err() {
            let text = format!("{{\"linkedMs\":{}}}", now_ms());
            let _ = doze_fs::fs::write_durably(&self.fs, &link, text.as_bytes());
        }
    }

    /// The digests the registry's repositories link, as blobs or as manifests: what garbage collection must keep
    /// beside what the engine's own images name.
    pub(crate) fn registry_links(
        fs: &F,
        store: &std::path::Path,
    ) -> std::collections::BTreeSet<String> {
        let mut linked = std::collections::BTreeSet::new();
        let repos = store.join("repos");
        for repo in fs.list_dir(&repos).unwrap_or_default() {
            for kind in ["blobs", "manifests"] {
                for link in fs
                    .list_dir(&repos.join(&repo.name).join(kind))
                    .unwrap_or_default()
                {
                    if !link.name.ends_with(".tmp") {
                        linked.insert(link.name.replacen('.', ":", 1));
                    }
                }
            }
        }
        linked
    }
}
