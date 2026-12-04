//! The start of each stage: the arguments before the first FROM, the platform's arguments, FROM and its base
//! image, ONBUILD triggers; and the plan of the stages to build.

/// The platform arguments BuildKit defines (the classic builder of Moby leaves them empty; they are given here).
use doze_fs::fs::Fs;
use doze_oci::Platform;

use super::{Builder, Failure, Request, Stage, Step, fail, from_fault, short};
use crate::build::classic::dockerfile::{Command, Dockerfile, Instruction};
use crate::build::classic::image::{self, config_of, scratch_config};
use crate::build::classic::words::process_word;
use crate::state::ImageRecord;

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

/// A literal word for the lexer: what is given (a label of the query) is not expanded.
fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

impl<F: Fs> Builder<'_, F> {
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

    pub(super) fn platform_args(&mut self, target: &Platform) {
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

    pub(super) fn meta_arg(&mut self, instruction: &Instruction) -> Step<()> {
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
        crate::build::classic::pull::pull(self, &reference, platform)
    }

    /// FROM: the stage's start.
    pub(super) fn from(&mut self, instruction: &Instruction) -> Step<Stage> {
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
            let parsed = crate::build::classic::dockerfile::parse(&format!("{trigger}\n"))
                .map_err(|e| Failure {
                    message: e.message,
                    code: None,
                })?;
            for instruction in &parsed.instructions {
                self.dispatch(stage, instruction)?;
            }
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
