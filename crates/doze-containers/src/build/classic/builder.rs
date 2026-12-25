//! The build itself: stages in order up to the target, each instruction a step, Moby's progress lines.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::sync::Arc;

use doze_dockerapi::stream::ProgressMessage;
use doze_fs::fs::Fs;
use doze_oci::{Digest, Platform};
use serde_json::{Value, json};

use super::cache::{self, Cache};
use super::dockerfile::{Command, Dockerfile, Instruction};
use super::image::{self, config_of};
use super::tree::Tree;
use crate::engine::Engine;
use crate::state::ImageRecord;

mod from;
mod stage;

pub(crate) use from::plan;
pub(crate) use stage::{Finished, Stage};

/// What a client asked for, from `POST /build`'s query.
#[derive(Debug, Clone, Default)]
pub(crate) struct Request {
    pub tags: Vec<String>,
    pub labels: BTreeMap<String, String>,
    pub build_args: BTreeMap<String, Option<String>>,
    pub quiet: bool,
    pub no_cache: bool,
    pub pull: bool,
    pub rm: bool,
    pub force_rm: bool,
    pub target: Option<String>,
    pub platform: Option<Platform>,
    pub network_mode: Option<String>,
    /// The logins the client sent for this build's base images (`X-Registry-Config`), by registry host. Used
    /// for the pulls of this build and gone with it.
    pub logins: BTreeMap<String, doze_dockerapi::body::RegistryAuth>,
}

/// A step that failed: Moby's message, and the exit code of a RUN that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    pub message: String,
    pub code: Option<i64>,
}

pub(crate) type Step<T> = Result<T, Failure>;

pub(crate) fn fail<T>(message: impl Into<String>) -> Step<T> {
    Err(Failure {
        message: message.into(),
        code: None,
    })
}

pub(crate) fn from_fault(fault: &doze_containers_proto::Fault) -> Failure {
    Failure {
        message: fault.message.clone(),
        code: None,
    }
}

/// Build arguments every Dockerfile may use without declaring them (Moby's `builtinAllowedBuildArgs`).
pub(crate) const BUILTIN_ARGS: &[&str] = &[
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "FTP_PROXY",
    "ftp_proxy",
    "NO_PROXY",
    "no_proxy",
    "ALL_PROXY",
    "all_proxy",
];

/// One build.
pub(crate) struct Builder<'a, F: Fs> {
    pub engine: &'a Arc<Engine<F>>,
    pub out: &'a mut dyn Write,
    pub gone: &'a dyn Fn() -> bool,
    /// The client's connection: a pull ends when it closes.
    pub client: Option<&'a std::os::unix::net::UnixStream>,
    pub request: &'a Request,
    pub context: Tree,
    pub escape: char,
    pub cache: Cache,
    pub step: usize,
    pub total: usize,
    pub done: Vec<Finished>,
    /// The values of the arguments declared before the first FROM.
    pub meta: BTreeMap<String, Option<String>>,
    /// Arguments a stage declared: given ones that are not are warned about.
    pub referenced: BTreeSet<String>,
}

impl<F: Fs> std::fmt::Debug for Builder<'_, F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Builder")
            .field("step", &self.step)
            .finish_non_exhaustive()
    }
}

/// The first twelve hex digits of an id.
pub(crate) fn short(digest: &Digest) -> String {
    digest.hex().get(..12).unwrap_or_default().to_owned()
}

impl<F: Fs> Builder<'_, F> {
    /// Sends a progress message; a client that has gone is noticed by `gone`.
    pub(crate) fn send(&mut self, message: &ProgressMessage) {
        let _ = self.out.write_all(&message.to_line());
        let _ = self.out.flush();
    }

    /// Build output, as `{"stream": ...}`, unless the client asked for quiet.
    pub(crate) fn say(&mut self, text: &str) {
        if !self.request.quiet {
            self.send(&ProgressMessage::stream(text));
        }
    }

    pub(crate) fn arrow(&mut self, text: &str) {
        self.say(&format!(" ---> {text}\n"));
    }

    fn step_line(&mut self, original: &str) {
        self.step += 1;
        let line = format!("Step {}/{} : {original}", self.step, self.total);
        self.say(&line);
        self.say("\n");
    }

    /// Whether the client has left: the build stops.
    pub(crate) fn check_gone(&self) -> Step<()> {
        if (self.gone)() {
            return fail("the client went away: the build was cancelled");
        }
        Ok(())
    }

    /// A step's image from the cache, if the cache has it and it is still here.
    pub(crate) fn cached(&self, key: &str) -> Option<(ImageRecord, Value)> {
        if self.request.no_cache {
            return None;
        }
        let id = self.cache.get(key)?;
        let image = self
            .engine
            .image(id)
            .ok()
            .filter(|i| i.config.to_string() == id)?;
        let config = config_of(self.engine, &image).ok()?;
        Some((image, config))
    }

    /// Takes a cached step: Moby's two lines.
    pub(crate) fn use_cache(&mut self, stage: &mut Stage, image: ImageRecord, config: Value) {
        self.arrow("Using cache");
        stage.image = Some(image);
        stage.config = config;
    }

    /// Commits a step's image and notes it in the cache.
    pub(crate) fn commit(
        &mut self,
        stage: &mut Stage,
        config: Value,
        layer: Option<&[u8]>,
        created_by: &str,
        key: &str,
    ) -> Step<()> {
        let parent_tree = stage
            .image
            .as_ref()
            .and_then(|i| super::tree::remembered(&i.config));
        let (record, config) =
            image::commit(self.engine, stage.image.as_ref(), config, layer, created_by)
                .map_err(|f| from_fault(&f))?;
        if let Some(layer) = layer {
            let index = record.layers.len().saturating_sub(1);
            super::tree::extend(
                parent_tree.as_deref(),
                stage.image.is_none(),
                layer,
                index,
                &record.config,
            );
        } else if let Some(tree) =
            parent_tree.or_else(|| stage.image.is_none().then(|| Arc::new(Tree::default())))
        {
            super::tree::remember(&record.config, tree);
        }
        self.cache.put(&self.engine.fs, key, &record.config);
        stage.image = Some(record);
        stage.config = config;
        Ok(())
    }

    /// A step that changes only the config (Moby's `#(nop)` commit): `change` edits the `config` object.
    pub(crate) fn metadata(
        &mut self,
        stage: &mut Stage,
        comment: &str,
        change: impl FnOnce(&mut serde_json::Map<String, Value>),
    ) -> Step<()> {
        let created_by = format!("{} #(nop)  {comment}", stage.shell().join(" "));
        let key = cache::key(stage.id(), &created_by, "");
        if let Some((image, config)) = self.cached(&key) {
            self.use_cache(stage, image, config);
            return Ok(());
        }
        let fake = crate::util::random_hex(6).unwrap_or_default();
        self.arrow(&format!("Running in {fake}"));
        let mut config = stage.config.clone();
        match image::runtime(&mut config) {
            Some(runtime) => change(runtime),
            None => return fail("the image config is not an object"),
        }
        self.commit(stage, config, None, &created_by, &key)?;
        if self.request.rm {
            self.arrow(&format!("Removed intermediate container {fake}"));
        }
        Ok(())
    }

    /// One instruction of a stage.
    pub(crate) fn dispatch(&mut self, stage: &mut Stage, instruction: &Instruction) -> Step<()> {
        self.check_gone()?;
        match &instruction.command {
            Command::Run {
                form,
                mounts,
                network,
            } => self.run(stage, form, mounts, network.as_deref()),
            Command::Copy(spec) => self.copy(stage, spec, false),
            Command::Add(spec) => self.copy(stage, spec, true),
            Command::Workdir(dir) => self.workdir(stage, dir),
            Command::From { .. } => fail("FROM begins a stage"),
            other => self.config_step(stage, other),
        }
    }

    fn finish_stage(&mut self, stage: Stage) {
        if let Some(id) = stage.id() {
            self.send_aux(id);
        }
        self.done.push(Finished {
            name: stage.name,
            image: stage.image,
            config: stage.config,
            platform: stage.platform,
        });
    }

    fn send_aux(&mut self, id: &Digest) {
        if !self.request.quiet {
            self.send(&ProgressMessage::aux(json!({ "ID": id.to_string() })));
        }
    }

    /// Runs the whole build; answers the image made.
    ///
    /// # Errors
    /// The step that failed.
    pub(crate) fn build(&mut self, file: &Dockerfile) -> Step<Digest> {
        let (meta, stages) = plan(self.request, file)?;
        self.total = meta.len() + stages.iter().map(Vec::len).sum::<usize>();
        let target = self
            .request
            .platform
            .clone()
            .unwrap_or_else(Platform::host_linux);
        self.platform_args(&target);
        for warning in &file.warnings {
            let text = format!(
                "[WARNING]: Empty continuation line found in:\n    {warning}\n[WARNING]: Empty continuation lines will become errors in a future release.\n"
            );
            self.say(&text);
        }
        for instruction in &meta {
            self.meta_arg(instruction)?;
        }
        for instructions in &stages {
            let Some((from, rest)) = instructions.split_first() else {
                continue;
            };
            let mut stage = self.from(from)?;
            for instruction in rest {
                self.step_line(&instruction.original);
                self.dispatch(&mut stage, instruction)?;
                let id = stage.id().map(short).unwrap_or_default();
                self.arrow(&id);
            }
            self.finish_stage(stage);
        }
        let last = self.done.last().and_then(|d| d.image.clone());
        let Some(image) = last else {
            return fail("No image was generated. Is your Dockerfile empty?");
        };
        Ok(image.config)
    }

    /// The end of a good build: the warning for unused arguments, the result's id and its names.
    pub(crate) fn conclude(&mut self, id: &Digest) -> Step<()> {
        let unused: Vec<String> = self
            .request
            .build_args
            .keys()
            .filter(|k| !self.referenced.contains(*k) && !BUILTIN_ARGS.contains(&k.as_str()))
            .cloned()
            .collect();
        if !unused.is_empty() {
            self.say(&format!(
                "[Warning] One or more build-args [{}] were not consumed\n",
                unused.join(" ")
            ));
        }
        self.say(&format!("Successfully built {}\n", short(id)));
        for tag in &self.request.tags {
            let parsed: doze_oci::Reference = tag.parse().map_err(|_| Failure {
                message: format!("invalid reference format: {tag}"),
                code: None,
            })?;
            self.engine
                .tag(&id.to_string(), &parsed.to_string())
                .map_err(|f| from_fault(&f))?;
            let familiar = parsed.familiar();
            let shown = if parsed.tag().is_some() || familiar.contains('@') {
                familiar
            } else {
                format!("{familiar}:latest")
            };
            self.say(&format!("Successfully tagged {shown}\n"));
        }
        if self.request.quiet {
            self.send(&ProgressMessage::stream(&format!("{id}\n")));
        }
        Ok(())
    }
}
