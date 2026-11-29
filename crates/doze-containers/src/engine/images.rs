//! Images: pulled on the host, each layer converted to EROFS as it arrives, removed when nothing uses them.

use std::collections::BTreeMap;
use std::sync::Arc;

use doze_containers_proto::control::ImageView;
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::{Fs, read_file};
use doze_oci::{
    Digest, HttpRequest, HttpResponse, Platform, Progress, Puller, Reference, Transport,
};

use super::convert::Converter;
use super::{Engine, fault, host};
use crate::state::images::{find, settle};
use crate::state::{DockerEvent, ImageRecord, What};
use crate::util::now_ms;

/// How long a tag resolved at its registry is taken as still resolved.
const MANIFEST_FRESH: std::time::Duration = std::time::Duration::from_secs(60);

/// A step of a pull.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullEvent {
    /// The manifest is known.
    Resolved {
        /// Layers in the image.
        layers: usize,
        /// Bytes to fetch in all.
        bytes: u64,
    },
    /// A layer moved on: `cached`, `fetching`, `fetched`, `converting` or `done`.
    Layer {
        /// The layer's blob.
        digest: Digest,
        /// Where it is.
        state: &'static str,
        /// Its size, when the step knows it.
        bytes: u64,
    },
}

struct Via<'a>(&'a (dyn Transport + Send + Sync));

impl Transport for Via<'_> {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, doze_oci::Error> {
        self.0.send(request)
    }
}

/// Docker's refusal to remove an image a container uses.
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

fn pull_fault(e: &doze_oci::Error) -> Fault {
    let code = match e {
        doze_oci::Error::BadReference(_)
        | doze_oci::Error::BadPlatform(_)
        | doze_oci::Error::BadDigest(_) => ErrorCode::Invalid,
        _ => ErrorCode::Registry,
    };
    fault(code, e.to_string())
}

impl<F: Fs> Engine<F> {
    /// `image.pull`: fetches what the store lacks, converts each layer as it arrives, and records the image. On
    /// the host only: the VM is not woken. A pull that failed part-way starts again from the blobs and the
    /// conversions that were finished.
    ///
    /// # Errors
    /// `invalid` for a reference that is not one, `registry` for anything the registry or the image is at fault
    /// for, `host` for the disk.
    pub fn pull(
        &self,
        reference: &str,
        platform: Option<Platform>,
        progress: &mut dyn FnMut(PullEvent),
    ) -> Result<ImageRecord, Fault> {
        let parsed: Reference = reference
            .parse()
            .map_err(|_| fault(ErrorCode::Invalid, "invalid reference format"))?;
        let platform = platform.unwrap_or_else(Platform::host_linux);
        let _one = self
            .pulling
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Only an image of the platform asked for is a reason not to ask (`--platform` moves the name).
        if let Some(held) = self
            .held_without_asking(&parsed)
            .filter(|h| h.platform.arch == platform.arch)
        {
            return Ok(held);
        }
        let mut converter = self.converter()?;
        let began = std::time::Instant::now();
        let via = Via(&*self.transport);
        let pulled = Puller::new(&via, self.blobs()).pull_parallel(
            &parsed,
            &platform,
            self.config.pull_workers,
            &mut |step| match step {
                Progress::Resolved { layers, bytes } => {
                    progress(PullEvent::Resolved { layers, bytes })
                }
                Progress::Cached(digest) => {
                    progress(PullEvent::Layer {
                        digest: digest.clone(),
                        state: "cached",
                        bytes: 0,
                    });
                    converter.layer(&digest, progress);
                }
                Progress::Fetching(digest, bytes) => progress(PullEvent::Layer {
                    digest,
                    state: "fetching",
                    bytes,
                }),
                Progress::Fetched(digest) => {
                    progress(PullEvent::Layer {
                        digest: digest.clone(),
                        state: "fetched",
                        bytes: 0,
                    });
                    converter.layer(&digest, progress);
                }
            },
        );
        let pulled = pulled.map_err(|e| pull_fault(&e))?;
        eprintln!(
            "pull {reference}: {:.1} s in all, {:.1} s of it converting ({} workers)",
            began.elapsed().as_secs_f64(),
            converter.spent.as_secs_f64(),
            self.config.pull_workers
        );
        if let Some(why) = converter.failed {
            return Err(why);
        }
        self.pulled(reference, &parsed, pulled, converter.done)
    }

    /// A converter that knows which layers were converted before.
    fn converter(&self) -> Result<Converter<'_, F>, Fault> {
        let known = read_file(&self.fs, &self.config.state().join("diffids.json")).map_err(host)?;
        Ok(Converter {
            engine: self,
            layers_dir: self.config.layers(),
            diff_ids: known
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default(),
            done: Vec::new(),
            dirs: None,
            failed: None,
            spent: std::time::Duration::ZERO,
        })
    }

    /// An image whose documents and layers are all in the store already (it was pushed to the engine's registry,
    /// or loaded) is made runnable: its layers are converted and it is recorded under `reference`. Nothing is
    /// fetched.
    ///
    /// # Errors
    /// `not-found` if something of it is not in the store; `registry` if it is not an image for this platform.
    pub fn adopt_image(&self, reference: &str, top: &Digest) -> Result<ImageRecord, Fault> {
        use doze_oci::{ImageConfig, Manifest};
        let parsed: Reference = reference
            .parse()
            .map_err(|_| fault(ErrorCode::Invalid, "invalid reference format"))?;
        let _one = self
            .pulling
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
                    let chosen = index.select(&Platform::host_linux()).ok_or_else(|| {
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
        self.pulled(reference, &parsed, pulled, converter.done)
    }

    /// A manifest was pushed to the engine's registry: the image is made runnable under the name it was pushed
    /// as. A manifest that is not a runnable image here (another platform, an artifact) stays in the registry.
    pub fn pushed(&self, host: &str, name: &str, reference: &str, digest: &str) {
        let Ok(top) = digest.parse::<Digest>() else {
            return;
        };
        let full = if reference.contains(':') {
            format!("{host}/{name}@{reference}")
        } else {
            format!("{host}/{name}:{reference}")
        };
        let _ = self.adopt_image(&full, &top);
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
        // The registry's own link file (`doze-registry`'s layout notes): `repos/<sha256 of the name>/blobs/<algorithm>.<hex>`.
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

    /// A pull has everything: the layers converted are checked against the config, and the image is recorded.
    fn pulled(
        &self,
        reference: &str,
        parsed: &Reference,
        pulled: doze_oci::Pulled,
        layers: Vec<crate::state::LayerRecord>,
    ) -> Result<ImageRecord, Fault> {
        let converted: Vec<&Digest> = layers.iter().map(|l| &l.diff_id).collect();
        if converted != pulled.config.rootfs.diff_ids.iter().collect::<Vec<_>>() {
            return Err(fault(
                ErrorCode::Registry,
                format!("the layers of {reference} are not the ones its config names"),
            ));
        }
        let record = ImageRecord {
            digest: pulled.manifest_digest,
            top: pulled.top,
            config: pulled.manifest.config.digest.clone(),
            platform: pulled.config.platform(),
            references: vec![parsed.to_string()],
            layers,
            pulled_ms: now_ms(),
        };
        self.lock()
            .asked
            .insert(parsed.to_string(), std::time::Instant::now());
        self.keep_image(record, &parsed.to_string(), "pull")
    }

    /// A pull that needs no registry: the reference pins a digest and that image is here (content cannot have
    /// changed), or the same reference was resolved at its registry less than a minute ago (a script that pulls
    /// in a loop is not a reason to be rate-limited).
    fn held_without_asking(&self, reference: &Reference) -> Option<ImageRecord> {
        let inner = self.lock();
        let held = find(&inner.store.images, &reference.to_string())?.clone();
        let pinned = reference
            .digest()
            .is_some_and(|d| *d == held.digest || *d == held.top);
        let fresh = inner
            .asked
            .get(&reference.to_string())
            .is_some_and(|at| at.elapsed() < MANIFEST_FRESH);
        (pinned || fresh).then_some(held)
    }

    /// Records an image under a name: the name moves to it from whatever held it.
    fn keep_image(
        &self,
        record: ImageRecord,
        name: &str,
        action: &str,
    ) -> Result<ImageRecord, Fault> {
        let mut inner = self.lock();
        for image in &mut inner.store.images {
            image.references.retain(|r| r != name);
        }
        let kept = match inner
            .store
            .images
            .iter_mut()
            .find(|i| i.digest == record.digest)
        {
            Some(known) => {
                known.references.push(name.to_owned());
                known.clone()
            }
            None => {
                inner.store.images.push(record.clone());
                record
            }
        };
        inner.store.save_images().map_err(host)?;
        let attributes = BTreeMap::from([("name".to_owned(), name.to_owned())]);
        let docker = DockerEvent {
            kind: "image".into(),
            action: action.into(),
            id: name.to_owned(),
            attributes,
        };
        self.emit(&mut inner, What::Other, Some(docker));
        Ok(kept)
    }

    /// One image by any of its names.
    ///
    /// # Errors
    /// `not-found`.
    pub fn image(&self, name: &str) -> Result<ImageRecord, Fault> {
        find(&self.lock().store.images, name)
            .cloned()
            .ok_or_else(|| fault(ErrorCode::NotFound, format!("No such image: {name}")))
    }

    /// An image's config, by any of its names.
    ///
    /// # Errors
    /// `not-found`, or the blob store refuses.
    pub fn config_of(&self, image: &ImageRecord) -> Result<Arc<doze_oci::ImageConfig>, Fault> {
        self.image_config(image)
    }

    /// Every image.
    #[must_use]
    pub fn images(&self) -> Vec<ImageRecord> {
        self.lock().store.images.clone()
    }

    /// `docker tag`: another name for an image.
    ///
    /// # Errors
    /// `not-found`, or `invalid` for a name that is not a reference.
    pub fn tag(&self, source: &str, name: &str) -> Result<(), Fault> {
        let image = self.image(source)?;
        let parsed: Reference = name
            .parse()
            .map_err(|_| fault(ErrorCode::Invalid, "invalid reference format"))?;
        self.keep_image(image, &parsed.to_string(), "tag")
            .map(|_| ())
    }

    /// `image.remove`: a name is taken away; with its last name (or by its digest) the image goes, and what only
    /// it used is deleted. Answers what happened, as Docker lists it: `Untagged: ...`, `Deleted: ...`.
    ///
    /// # Errors
    /// `not-found`; `conflict` if a container uses the image.
    pub fn remove_image(&self, name: &str, force: bool) -> Result<Vec<(bool, String)>, Fault> {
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
        let last = !image.references.contains(&full) || image.references.len() <= 1;
        let user = inner
            .store
            .containers
            .values()
            .find(|c| c.image_digest == image.digest)
            .map(|c| c.id.clone());
        if let (true, Some(user)) = (last, user) {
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
        if last {
            let gone = inner.store.images.remove(at);
            happened.extend(gone.references.iter().map(|r| (false, r.clone())));
            happened.push((true, gone.config.to_string()));
        } else if let Some(kept) = inner.store.images.get_mut(at) {
            kept.references.retain(|r| *r != full);
            happened.push((false, full.clone()));
        }
        inner.store.save_images().map_err(host)?;
        if last {
            inner.configs.remove(&image.config.to_string());
            settle(
                &mut inner.store,
                self.blobs(),
                &self.config.layers(),
                Some(&Self::registry_links(&self.fs, &self.config.store())),
            )
            .map_err(host)?;
        }
        for (deleted, what) in &happened {
            let action = if *deleted { "delete" } else { "untag" };
            let attributes = BTreeMap::from([("name".to_owned(), what.clone())]);
            let docker = DockerEvent {
                kind: "image".into(),
                action: action.into(),
                id: what.clone(),
                attributes,
            };
            self.emit(&mut inner, What::Other, Some(docker));
        }
        Ok(happened)
    }

    /// An image as the control protocol shows it, with what it shares with others told apart from what is its
    /// own.
    #[must_use]
    pub fn image_view(&self, image: &ImageRecord) -> ImageView {
        let inner = self.lock();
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
                shared_bytes += bytes
            } else {
                unique_bytes += bytes
            }
        }
        ImageView {
            digest: image.digest.clone(),
            references: image.references.clone(),
            platform: image.platform.clone(),
            unique_bytes,
            shared_bytes,
            pulled_ms: image.pulled_ms,
        }
    }
}
