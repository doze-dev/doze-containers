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
use super::image::{self, config_of, scratch_config};
use super::tree::Tree;
use super::words::process_word;
use crate::engine::Engine;
use crate::state::ImageRecord;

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

/// The platform arguments BuildKit defines (the classic builder of Moby leaves them empty; they are given here).
const PLATFORM_ARGS: &[&str] = &[
    "TARGETPLATFORM",
    "TARGETOS",
    "TARGETARCH",
    "TARGETVARIANT",
    "BUILDPLATFORM",
    "BUILDOS",
    "BUILDARCH",
    "BUILDVARIANT",
];

/// A stage being built.
#[derive(Debug, Clone)]
pub(crate) struct Stage {
    pub name: Option<String>,
    /// The image so far; `None` for a `FROM scratch` stage before its first step.
    pub image: Option<ImageRecord>,
    /// Its config document as it stands.
    pub config: Value,
    /// The arguments declared in the stage, with their values.
    pub args: Vec<(String, Option<String>)>,
    /// A CMD was given in this stage (an ENTRYPOINT after it keeps it).
    pub cmd_set: bool,
    pub platform: Platform,
}

impl Stage {
    pub(crate) fn id(&self) -> Option<&Digest> {
        self.image.as_ref().map(|i| &i.config)
    }

    fn runtime_list(&self, key: &str) -> Vec<String> {
        self.config
            .get("config")
            .and_then(|c| c.get(key))
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    }

    pub(crate) fn env(&self) -> Vec<String> {
        self.runtime_list("Env")
    }

    /// The shell of shell-form commands: SHELL's, or `/bin/sh -c`.
    pub(crate) fn shell(&self) -> Vec<String> {
        let shell = self.runtime_list("Shell");
        if shell.is_empty() {
            vec!["/bin/sh".to_owned(), "-c".to_owned()]
        } else {
            shell
        }
    }

    pub(crate) fn working_dir(&self) -> String {
        self.config
            .get("config")
            .and_then(|c| c.get("WorkingDir"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    }

    /// The declared arguments with a value that no ENV of the stage overrides, as `name=value`, sorted.
    pub(crate) fn arg_env(&self) -> Vec<String> {
        let env = self.env();
        let set = |name: &str| {
            env.iter()
                .any(|e| e.split_once('=').map_or(e.as_str(), |(k, _)| k) == name)
        };
        let mut out: Vec<String> = self
            .args
            .iter()
            .filter_map(|(k, v)| v.as_ref().map(|v| (k, v)))
            .filter(|(k, _)| !set(k))
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        out.sort();
        out.dedup_by(|a, b| a.split_once('=').map(|p| p.0) == b.split_once('=').map(|p| p.0));
        out
    }

    /// What `$name` is in an instruction of this stage: the image's environment, then the arguments.
    pub(crate) fn lookup(&self) -> impl Fn(&str) -> Option<String> + use<> {
        let mut vars: Vec<(String, String)> = Vec::new();
        for item in self.env().into_iter().chain(self.arg_env()) {
            if let Some((k, v)) = item.split_once('=') {
                vars.push((k.to_owned(), v.to_owned()));
            }
        }
        move |name: &str| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
    }
}

/// A stage that is done, for `FROM <stage>` and `COPY --from=<stage>`.
#[derive(Debug, Clone)]
pub(crate) struct Finished {
    pub name: Option<String>,
    pub image: Option<ImageRecord>,
    pub config: Value,
    pub platform: Platform,
}

/// One build.
pub(crate) struct Builder<'a, F: Fs> {
    pub engine: &'a Arc<Engine<F>>,
    pub out: &'a mut dyn Write,
    pub gone: &'a dyn Fn() -> bool,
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

/// A literal word for the lexer: what is given (a label of the query) is not expanded.
fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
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

    /// The meta arguments' lookup, for FROM.
    fn meta_lookup(&self) -> impl Fn(&str) -> Option<String> + use<F> {
        let vars: Vec<(String, String)> = self
            .meta
            .iter()
            .filter_map(|(k, v)| v.clone().map(|v| (k.clone(), v)))
            .collect();
        move |name: &str| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
    }

    /// The value an argument named in the stage takes: given, its default, the meta argument's.
    pub(crate) fn declare(&mut self, stage: &mut Stage, name: &str, default: Option<String>) {
        self.referenced.insert(name.to_owned());
        let given = self.request.build_args.get(name).cloned().flatten();
        let value = given
            .or(default)
            .or_else(|| self.meta.get(name).cloned().flatten());
        stage.args.retain(|(k, _)| k != name);
        stage.args.push((name.to_owned(), value));
    }

    fn platform_args(&mut self, target: &Platform) {
        let host = Platform::host_linux();
        let values = [
            target.to_string(),
            target.os.clone(),
            target.arch.clone(),
            target.variant.clone(),
            host.to_string(),
            host.os.clone(),
            host.arch.clone(),
            host.variant.clone(),
        ];
        for (name, value) in PLATFORM_ARGS.iter().zip(values) {
            self.meta.insert((*name).to_owned(), Some(value));
        }
    }

    fn meta_arg(&mut self, instruction: &Instruction) -> Step<()> {
        self.step_line(&instruction.original);
        let Command::Arg(args) = &instruction.command else {
            return fail("only ARG may come before the first FROM");
        };
        for (name, default) in args {
            let lookup = self.meta_lookup();
            let default = match default {
                Some(text) => {
                    Some(
                        process_word(text, &lookup, self.escape).map_err(|m| Failure {
                            message: m,
                            code: None,
                        })?,
                    )
                }
                None => None,
            };
            self.referenced.insert(name.clone());
            let given = self.request.build_args.get(name).cloned().flatten();
            self.meta.insert(name.clone(), given.or(default));
        }
        Ok(())
    }

    /// The image of a FROM or a `--from`: here already, or pulled (always with `pull`).
    pub(crate) fn base_image(&mut self, name: &str, platform: &Platform) -> Step<ImageRecord> {
        let reference: doze_oci::Reference = name.parse().map_err(|_| Failure {
            message: format!("invalid reference format: {name}"),
            code: None,
        })?;
        let full = reference.to_string();
        if !self.request.pull
            && let Ok(image) = self.engine.image(&full)
            && image.platform.arch == platform.arch
        {
            return Ok(image);
        }
        super::pull::pull(self, &reference, platform)
    }

    /// FROM: the stage's start.
    fn from(&mut self, instruction: &Instruction) -> Step<Stage> {
        let Command::From {
            image,
            name,
            platform,
        } = &instruction.command
        else {
            return fail("a stage begins with FROM");
        };
        self.step_line(&instruction.original);
        let lookup = self.meta_lookup();
        let word = |text: &str| {
            process_word(text, &lookup, self.escape).map_err(|m| Failure {
                message: m,
                code: None,
            })
        };
        let image_name = word(image)?;
        let platform = match platform {
            Some(text) => word(text)?.parse::<Platform>().map_err(|e| Failure {
                message: e.to_string(),
                code: None,
            })?,
            None => self
                .request
                .platform
                .clone()
                .unwrap_or_else(Platform::host_linux),
        };
        let mut stage = Stage {
            name: name.clone(),
            image: None,
            config: scratch_config(&platform),
            args: Vec::new(),
            cmd_set: false,
            platform: platform.clone(),
        };
        if image_name.eq_ignore_ascii_case("scratch") {
            self.arrow("");
            return Ok(stage);
        }
        // The id is shown after the base image's triggers ran, as Moby shows it.
        let named = image_name.to_ascii_lowercase();
        if let Some(done) = self
            .done
            .iter()
            .rev()
            .find(|d| d.name.as_deref() == Some(named.as_str()))
            .cloned()
        {
            stage.image = done.image;
            stage.config = done.config;
            stage.platform = done.platform;
        } else {
            let base = self.base_image(&image_name, &platform)?;
            stage.config = config_of(self.engine, &base).map_err(|f| from_fault(&f))?;
            stage.image = Some(base);
        }
        self.triggers(&mut stage)?;
        self.arrow(&stage.id().map(short).unwrap_or_default());
        Ok(stage)
    }

    /// The ONBUILD triggers of the image a stage starts from, run as its first steps.
    fn triggers(&mut self, stage: &mut Stage) -> Step<()> {
        let triggers: Vec<String> = stage.runtime_list("OnBuild");
        if triggers.is_empty() {
            return Ok(());
        }
        if let Some(runtime) = image::runtime(&mut stage.config) {
            runtime.remove("OnBuild");
        }
        let plural = if triggers.len() == 1 { "" } else { "s" };
        self.say(&format!(
            "# Executing {} build trigger{plural}",
            triggers.len()
        ));
        self.say("\n");
        for trigger in &triggers {
            let parsed =
                super::dockerfile::parse(&format!("{trigger}\n")).map_err(|e| Failure {
                    message: e.message,
                    code: None,
                })?;
            for instruction in &parsed.instructions {
                self.dispatch(stage, instruction)?;
            }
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

/// Splits the file into the arguments before the first FROM and the stages.
fn stages(file: &Dockerfile) -> Step<(Vec<Instruction>, Vec<Vec<Instruction>>)> {
    let mut meta = Vec::new();
    let mut stages: Vec<Vec<Instruction>> = Vec::new();
    for instruction in &file.instructions {
        match (&instruction.command, stages.last_mut()) {
            (Command::From { .. }, _) => stages.push(vec![instruction.clone()]),
            (_, Some(stage)) => stage.push(instruction.clone()),
            (Command::Arg(_), None) => meta.push(instruction.clone()),
            (_, None) => {
                return fail(format!(
                    "dockerfile parse error on line {}: no build stage in current context",
                    instruction.line
                ));
            }
        }
    }
    if stages.is_empty() {
        return fail("dockerfile parse error: no build stage in current context");
    }
    Ok((meta, stages))
}

/// The stages to build: up to the target, with the query's labels as LABEL steps at the end.
///
/// # Errors
/// Moby's words for a target that is not there.
pub(crate) fn plan(
    request: &Request,
    file: &Dockerfile,
) -> Step<(Vec<Instruction>, Vec<Vec<Instruction>>)> {
    let (meta, mut stages) = stages(file)?;
    if let Some(target) = request.target.as_deref().filter(|t| !t.is_empty()) {
        let at = stages.iter().position(|s| {
            matches!(s.first().map(|i| &i.command), Some(Command::From { name: Some(n), .. }) if n.eq_ignore_ascii_case(target))
        });
        match at {
            Some(at) => stages.truncate(at + 1),
            None => {
                return fail(format!(
                    "failed to reach build target {target} in Dockerfile"
                ));
            }
        }
    }
    if let Some(last) = stages.last_mut() {
        for (key, value) in &request.labels {
            last.push(Instruction {
                line: 0,
                original: format!("LABEL {key}={value}"),
                command: Command::Label(vec![(literal(key), literal(value))]),
            });
        }
    }
    Ok((meta, stages))
}
