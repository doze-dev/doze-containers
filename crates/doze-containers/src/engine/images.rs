//! Images: pulled on the host, each layer converted to EROFS as it arrives, removed when nothing uses them.

use std::collections::BTreeMap;
use std::sync::Arc;

use doze_containers_proto::control::ImageView;
use doze_containers_proto::{ErrorCode, Fault};
use doze_dockerapi::body::RegistryAuth;
use doze_fs::fs::Fs;
use doze_oci::{Digest, Platform, Progress, Puller, Reference};

use super::convert::Converter;
use super::{Engine, fault, host};
use crate::cancel::Cancel;
use crate::remote::{Refusal, Session, Wire};
use crate::state::images::find;
use crate::state::{DockerEvent, ImageRecord, What};
use crate::util::now_ms;

mod absent;
mod adopt;
mod counted;
mod likely;
mod mirrors;
mod once;
mod pulls;
mod shared;
mod told;
mod turns;
mod writing;
pub(super) use once::Stopped;
pub(crate) use pulls::Pulls;
use pulls::Run;
pub(crate) use writing::Writing;

/// Where a layer of a pull is. Each front door says every step in its own words, and a new step does not
/// compile until each has words for it (as strings, an unknown one was shown as "Pull complete").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerStep {
    /// The store has it already: nothing is fetched.
    Cached,
    /// Its download began.
    Fetching,
    /// Its download ended and matched its digest.
    Fetched,
    /// It is being converted to the form a container mounts.
    Converting,
    /// It is ready.
    Done,
}

impl LayerStep {
    /// The step's word in the control protocol.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cached => "cached",
            Self::Fetching => "fetching",
            Self::Fetched => "fetched",
            Self::Converting => "converting",
            Self::Done => "done",
        }
    }
}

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
    /// A layer moved on.
    Layer {
        /// The layer's blob.
        digest: Digest,
        /// Where it is.
        state: LayerStep,
        /// How many of its bytes are here.
        done: u64,
        /// Its size.
        size: u64,
    },
}

/// The error of a pull of `image` as a fault: that there is no such image (`images/absent.rs`), a registry's refusal
/// in the session's words, a slip of the caller's as `invalid`. `resolved`: the registry had the image's manifest.
fn pull_fault(
    session: &Session<'_>,
    e: &doze_oci::Error,
    image: &Reference,
    resolved: bool,
) -> Failed {
    match e {
        doze_oci::Error::BadReference(_)
        | doze_oci::Error::BadPlatform(_)
        | doze_oci::Error::BadDigest(_) => fault(ErrorCode::Invalid, e.to_string()).into(),
        _ => {
            let (fault, refusal) = session.failure(e);
            let no = match (&refusal, e) {
                _ if resolved => None,
                (Some(refusal), _) => Some(absent::No::Refused(refusal)),
                (None, doze_oci::Error::Registry { status: 404, .. }) => Some(absent::No::Unknown),
                (None, _) => None,
            };
            match no.and_then(|no| absent::said(image, &no)) {
                Some((fault, a_login_helps)) => Failed {
                    fault,
                    refusal: refusal.filter(|_| a_login_helps),
                },
                None => Failed { fault, refusal },
            }
        }
    }
}

/// What a pull was asked for: the name as the client gave it, what it means, and the login for it.
struct Asked {
    reference: String,
    parsed: Reference,
    platform: Platform,
    login: RegistryAuth,
}

/// Why a pull failed, and the registry's refusal if that was why.
struct Failed {
    fault: Fault,
    refusal: Option<Refusal>,
}

/// Why one try at a pull stopped: the registry (or the way to it), told in its session's words, or the engine
/// itself.
enum Ended {
    Registry {
        error: doze_oci::Error,
        /// It had the image's manifest.
        resolved: bool,
    },
    Engine(Fault),
}

impl From<Fault> for Ended {
    fn from(fault: Fault) -> Self {
        Self::Engine(fault)
    }
}

impl Ended {
    /// Whether this machine stopped the pull, not the registry or the way to it: the engine's own refusal (a
    /// layer's conversion, the store), or the disk's. A read from the registry that failed is an I/O error too,
    /// so the disk's are told by their kind.
    fn is_ours(&self) -> bool {
        use std::io::ErrorKind as Kind;
        match self {
            Self::Engine(_) => true,
            Self::Registry {
                error: doze_oci::Error::Io(e),
                ..
            } => matches!(
                e.kind(),
                Kind::StorageFull
                    | Kind::QuotaExceeded
                    | Kind::PermissionDenied
                    | Kind::ReadOnlyFilesystem
                    | Kind::NotFound
                    | Kind::AlreadyExists
                    | Kind::FileTooLarge
            ),
            Self::Registry { .. } => false,
        }
    }

    fn said(self, session: &Session<'_>, image: &Reference) -> Failed {
        match self {
            Self::Registry { error, resolved } => pull_fault(session, &error, image, resolved),
            Self::Engine(fault) => fault.into(),
        }
    }
}

impl From<Fault> for Failed {
    fn from(fault: Fault) -> Self {
        Self {
            fault,
            refusal: None,
        }
    }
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
        self.pull_as(reference, platform, &RegistryAuth::Anonymous, progress)
    }

    /// [`Engine::pull`] with the login the client sent for this one pull (`X-Registry-Auth`). It is used for the
    /// pull and forgotten with it: nothing of it is kept, logged or told.
    ///
    /// # Errors
    /// As [`Engine::pull`]; a registry's refusal says which it was: no login, a wrong one, one without access,
    /// or a limit.
    pub fn pull_as(
        &self,
        reference: &str,
        platform: Option<Platform>,
        login: &RegistryAuth,
        progress: &mut dyn FnMut(PullEvent),
    ) -> Result<ImageRecord, Fault> {
        self.pull_until(reference, platform, login, &Cancel::default(), progress)
    }

    /// [`Engine::pull_as`] for a client that may leave: `quit` ends its wait at once, and the pull too unless
    /// another client asked for the same image (`images/pulls.rs`).
    ///
    /// # Errors
    /// As [`Engine::pull_as`], and `cancelled`.
    pub(crate) fn pull_until(
        &self,
        reference: &str,
        platform: Option<Platform>,
        login: &RegistryAuth,
        quit: &Cancel,
        progress: &mut dyn FnMut(PullEvent),
    ) -> Result<ImageRecord, Fault> {
        let platform = platform.unwrap_or_else(Platform::host_linux);
        let parsed = match reference.parse::<Reference>() {
            Ok(parsed) => parsed,
            Err(_) => return Err(fault(ErrorCode::Invalid, "invalid reference format")),
        };
        if let Some(held) = self.held_without_asking(&parsed, &platform) {
            self.pull_worked(reference);
            return Ok(held);
        }
        let (run, new) = self.pulls.join(&format!("{parsed} {platform}"), login);
        if new {
            let asked = Asked {
                reference: reference.to_owned(),
                parsed,
                platform,
                login: login.clone(),
            };
            self.begin_pull(&run, asked);
        }
        self.pulls.follow(&run, quit, progress)
    }

    /// Starts the thread that makes `run`'s pull. It lets the engine go before it says the end: who waited for
    /// the pull may be who closes the engine.
    fn begin_pull(&self, run: &Arc<Run>, asked: Asked) {
        let (pulls, mine) = (Arc::clone(&self.pulls), Arc::clone(run));
        let engine = self.me.upgrade();
        let spawned = std::thread::Builder::new()
            .name("pull".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                let pulled = match engine {
                    Some(engine) => engine.pull_told(&mine, &asked),
                    None => Err(Run::ended()),
                };
                pulls.end(&mine, pulled);
            });
        if let Err(e) = spawned {
            self.pulls.end(run, Err(host(e)));
        }
    }

    /// One pull, told to everyone: its followers, the events, and the notices.
    fn pull_told(&self, run: &Arc<Run>, asked: &Asked) -> Result<ImageRecord, Fault> {
        let reference = &asked.reference;
        let mut follow = |step| run.step(step);
        let mut told = told::Told::new(self, reference, &mut follow);
        let pulled = self.pull_once(asked, run, &mut |step| told.step(step));
        if run.is_stopped() && pulled.is_err() {
            return Err(Run::ended());
        }
        if let Ok(image) = &pulled {
            told.ready(image);
        }
        // A pull that failed is said to whoever watches, not only to the client that asked; one that worked takes
        // that back (`engine/needs.rs`).
        match &pulled {
            Ok(_) => self.pull_worked(reference),
            Err(why) => self.pull_failed(reference, &why.fault, why.refusal.as_ref()),
        }
        pulled.map_err(|why| why.fault)
    }

    /// The way out to registries: the daemon's, or the one the engine was opened with.
    pub(crate) fn wire(&self) -> &dyn Wire {
        match self.wire.get() {
            Some(wire) => &**wire,
            None => &self.transport,
        }
    }

    /// The daemon's way out to registries.
    pub fn set_wire(&self, wire: Box<dyn Wire>) {
        wire.outward(Arc::clone(&self.outbound) as Arc<dyn crate::proxy::Outward>);
        let _ = self.wire.set(wire);
    }

    fn pull_once(
        &self,
        asked: &Asked,
        run: &Arc<Run>,
        progress: &mut dyn FnMut(PullEvent),
    ) -> Result<ImageRecord, Failed> {
        let Asked {
            reference, parsed, ..
        } = asked;
        let turn = self.pulls.turns.wait(parsed.endpoint_host(), &run.stopped);
        let Some(_turn) = turn else {
            return Err(Run::ended().into());
        };
        // From before the first blob to the image's record nothing is collected.
        let _held = self.writing();
        // Another pull of it may have ended since it was asked for.
        if let Some(held) = self.held_without_asking(parsed, &asked.platform) {
            return Ok(held);
        }
        // Docker Hub's images: each mirror in turn, then Docker Hub (`images/mirrors.rs`).
        let mirrors = if mirrors::of_hub(parsed) {
            self.kept().mirrors
        } else {
            Vec::new()
        };
        for mirror in &mirrors {
            if run.is_stopped() {
                return Err(Run::ended().into());
            }
            let mirrored = mirrors::Mirrored::new(self.wire(), mirror);
            let host = mirrored.host().to_owned();
            if !self.mirror_has(&mirrored, mirror, reference, parsed) {
                continue;
            }
            match self.pull_through(&mirrored, asked, run, progress) {
                Ok(image) => {
                    eprintln!("pull {reference}: from the mirror {host}");
                    return Ok(image);
                }
                // What failed here (the disk, a layer's conversion) would fail from the next mirror and from
                // Docker Hub too: it is the pull's failure, and nothing more is asked.
                Err(why) if why.is_ours() => return Err(why.said(&mirrored.session, parsed)),
                Err(why) => {
                    let why = why.said(&mirrored.session, parsed);
                    eprintln!(
                        "pull {reference}: the mirror {host} is passed over: {}",
                        why.fault.message
                    );
                }
            }
        }
        let session = Session::new(self.wire(), parsed.endpoint_host(), asked.login.clone());
        self.pull_through(&session, asked, run, progress)
            .map_err(|why| why.said(&session, parsed))
    }

    /// Whether `mirror` is to be pulled from: it answers that it has the manifest. One that did not answer a
    /// moment ago is not asked; one that does not answer now is remembered.
    #[allow(clippy::print_stderr)] // WHY: a mirror that is passed over is said in the daemon's log
    fn mirror_has(
        &self,
        mirrored: &mirrors::Mirrored<'_>,
        mirror: &str,
        reference: &str,
        parsed: &Reference,
    ) -> bool {
        let host = mirrored.host();
        let silent = |inner: &super::Inner<F>| {
            let since = inner.silent_mirrors.get(mirror);
            since.is_some_and(|at| at.elapsed() < mirrors::SILENT_FOR)
        };
        if silent(&self.lock()) {
            eprintln!(
                "pull {reference}: the mirror {host} did not answer a moment ago and is not asked"
            );
            return false;
        }
        match mirrored.has(parsed) {
            Ok(()) => true,
            Err(passed) => {
                eprintln!(
                    "pull {reference}: the mirror {host} is passed over: {}",
                    passed.why
                );
                if passed.silent {
                    let mut inner = self.lock();
                    inner
                        .silent_mirrors
                        .retain(|_, at| at.elapsed() < mirrors::SILENT_FOR);
                    inner
                        .silent_mirrors
                        .insert(mirror.to_owned(), std::time::Instant::now());
                }
                false
            }
        }
    }

    /// One pull through `via` (a session with the registry, or with a mirror of it): what the store lacks is
    /// fetched, each layer converted as it arrives, and the image recorded.
    fn pull_through<T: doze_oci::Transport + Sync>(
        &self,
        via: &T,
        asked: &Asked,
        run: &Arc<Run>,
        progress: &mut dyn FnMut(PullEvent),
    ) -> Result<ImageRecord, Ended> {
        let streams = self.streams();
        let owner = &run.stopped;
        let shared = shared::Shared::new(
            via,
            self.blobs(),
            &self.pulls.downloads,
            &streams,
            (run, self.teller(&asked.reference)),
        );
        let mut converter = self.converter(owner);
        converter.streams = Some(&streams);
        let began = std::time::Instant::now();
        // The puller names a layer it has by its digest alone.
        let size = |digest: &Digest| self.blobs().size(digest).ok().flatten().unwrap_or(0);
        let mut resolved = false;
        let mut puller = Puller::new(&shared, self.blobs())
            .with_tap(&shared)
            .stop_when(owner);
        let pulled = puller.pull_parallel(
            &asked.parsed,
            &asked.platform,
            self.config.pull_workers,
            &mut |step| match step {
                Progress::Resolved { layers, bytes } => {
                    resolved = true;
                    progress(PullEvent::Resolved { layers, bytes })
                }
                Progress::Cached(digest) => {
                    let size = size(&digest);
                    progress(PullEvent::Layer {
                        digest: digest.clone(),
                        state: LayerStep::Cached,
                        done: size,
                        size,
                    });
                    converter.layer(&digest, progress);
                }
                Progress::Fetching(digest, bytes) => progress(PullEvent::Layer {
                    digest,
                    state: LayerStep::Fetching,
                    done: 0,
                    size: bytes,
                }),
                Progress::Fetched(digest) => {
                    let size = size(&digest);
                    progress(PullEvent::Layer {
                        digest: digest.clone(),
                        state: LayerStep::Fetched,
                        done: size,
                        size,
                    });
                    let converting = std::time::Instant::now();
                    converter.layer(&digest, progress);
                    if crate::util::tracing() {
                        crate::util::trace(
                            format_args!(
                                "pull fetched and converted {}",
                                digest.hex().get(..12).unwrap_or_default()
                            ),
                            converting,
                        );
                    }
                }
            },
        );
        let pulled = pulled.map_err(|error| Ended::Registry { error, resolved })?;
        let Asked {
            reference, parsed, ..
        } = asked;
        self.log_pull(reference, began, &converter);
        if let Some(why) = converter.failed {
            return Err(why.into());
        }
        let image = self.pulled(reference, parsed, pulled, converter.done, (None, None))?;
        // Asked at its registry just now: the next pull within the minute need not ask again. Written here
        // alone: an image that came by a load, a build or a commit was never asked for, and a pull of its name
        // must ask.
        let mut inner = self.lock();
        inner.asked.retain(|_, at| at.elapsed() < MANIFEST_FRESH);
        inner
            .asked
            .insert(parsed.to_string(), std::time::Instant::now());
        drop(inner);
        Ok(image)
    }

    /// What tells a pull's count of `reference` to who listens to events now (`images/counted.rs`).
    fn teller(&self, reference: &str) -> counted::Tell {
        let (engine, reference) = (self.me.clone(), reference.to_owned());
        Arc::new(move |step| {
            if let Some(engine) = engine.upgrade() {
                engine.tell_now(What::Pull(step.progress(Some(reference.clone()))));
            }
        })
    }

    fn log_pull(&self, reference: &str, began: std::time::Instant, converter: &Converter<'_, F>) {
        eprintln!(
            "pull {reference}: {:.1} s in all, {:.1} s of it converting after a download ({} workers, {} layer(s) converted as they downloaded)",
            began.elapsed().as_secs_f64(),
            converter.spent.as_secs_f64(),
            self.config.pull_workers,
            converter.streamed
        );
    }

    /// What converts a pull's largest layer while it downloads.
    fn streams(&self) -> super::convert::Streams<F> {
        super::convert::Streams::new(
            self.fs.clone(),
            self.config.layers(),
            self.config.stream_min_bytes,
        )
    }

    /// A converter that knows which layers were converted before.
    pub(super) fn converter(&self, owner: &Stopped) -> Converter<'_, F> {
        Converter {
            engine: self,
            layers_dir: self.config.layers(),
            owner: Arc::clone(owner),
            done: Vec::new(),
            dirs: None,
            failed: None,
            spent: std::time::Duration::ZERO,
            streams: None,
            streamed: 0,
        }
    }

    /// A pull has everything: the layers converted are checked against the config, and the image is recorded.
    /// `parent` is a build step's; `origin` how an image that was not pulled came (`loaded`, `built`, ...).
    pub(super) fn pulled(
        &self,
        reference: &str,
        parsed: &Reference,
        pulled: doze_oci::Pulled,
        layers: Vec<crate::state::LayerRecord>,
        (parent, origin): (Option<Digest>, Option<&'static str>),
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
            parent,
            origin: origin.map(str::to_owned),
        };
        // Docker's event for an image a `docker load` brought is `load`, not `pull`.
        let action = if origin == Some("loaded") {
            "load"
        } else {
            "pull"
        };
        self.keep_image(record, &parsed.to_string(), action)
    }

    /// A pull that needs no registry: the reference pins a digest and that image is here (content cannot have
    /// changed), or the same reference was resolved at its registry less than a minute ago (a script that pulls
    /// in a loop is not a reason to be rate-limited).
    /// Only an image of the platform asked for is a reason not to ask (`--platform` moves the name).
    fn held_without_asking(
        &self,
        reference: &Reference,
        platform: &Platform,
    ) -> Option<ImageRecord> {
        let inner = self.lock();
        let held = find(&inner.store.images, &reference.to_string())?.clone();
        let pinned = reference
            .digest()
            .is_some_and(|d| *d == held.digest || *d == held.top);
        let fresh = inner
            .asked
            .get(&reference.to_string())
            .is_some_and(|at| at.elapsed() < MANIFEST_FRESH);
        ((pinned || fresh) && held.platform.arch == platform.arch).then_some(held)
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
                // How it came is the latest way it came: a build whose result reached the engine's registry
                // first is said to be built.
                known.origin.clone_from(&record.origin);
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

    /// An image's config, read from the blob store.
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

    /// An image as the control protocol shows it (`stock::image_view`).
    #[must_use]
    pub fn image_view(&self, image: &ImageRecord) -> ImageView {
        super::stock::image_view(&self.lock(), image)
    }
}
