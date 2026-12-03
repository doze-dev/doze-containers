//! RUN: a container of the step's image runs the command with the build's arguments in its environment; its
//! output is the build's (standard error in red, as Moby colours it); its writable layer, read as `docker commit`
//! reads it, is the step's layer (none when nothing changed, an empty layer in the history).
//!
//! Beyond Moby's classic builder, which refuses `--mount`: `type=cache` and `type=tmpfs` are a tmpfs for the step
//! (nothing of them in the layer), `type=secret` and `type=ssh` are left out (the legacy API carries no secrets;
//! `required=true` fails the step), `type=bind` is refused. `--network` takes `default`, `none` and `host`.

use std::io::Write;

use doze_containers_proto::control::Sleep;
use doze_dockerapi::stream::ProgressMessage;
use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, HealthOverride, Mount, NetworkMode};
use serde_json::json;

use super::builder::{BUILTIN_ARGS, Builder, Failure, Stage, Step, fail, from_fault};
use super::dockerfile::Form;
use crate::engine::CreateSpec;
use crate::engine::life::WaitFor;

/// One `--mount` of RUN, as the step uses it.
fn mount(text: &str) -> Step<Option<Mount>> {
    let mut fields = std::collections::BTreeMap::new();
    for part in text.split(',') {
        let (key, value) = part.split_once('=').unwrap_or((part, "true"));
        fields.insert(key.trim().to_ascii_lowercase(), value.trim().to_owned());
    }
    let kind = fields.get("type").map_or("bind", String::as_str);
    let target = fields
        .get("target")
        .or_else(|| fields.get("dst"))
        .or_else(|| fields.get("destination"))
        .cloned();
    let required = fields
        .get("required")
        .is_some_and(|r| r == "true" || r == "1");
    match kind {
        "cache" | "tmpfs" => {
            let Some(target) = target else {
                return fail(format!("mount type={kind} needs a target"));
            };
            Ok(Some(Mount::Tmpfs {
                target,
                size_bytes: 0,
                mode: 0,
                read_only: false,
            }))
        }
        "secret" | "ssh" if required => fail(format!(
            "RUN --mount=type={kind} is required here, and the legacy builder's API carries no {kind}s: build with buildx (`docker buildx build --{kind} ...`)"
        )),
        "secret" | "ssh" => Ok(None),
        other => fail(format!(
            "RUN --mount=type={other} is not run by Doze Containers' legacy builder: build with buildx (`docker buildx build`)"
        )),
    }
}

/// Moby's `prependEnvOnCmd`: the arguments a RUN saw, in front of its command, for the history and the cache.
fn saved_command(stage: &Stage, argv: &[String]) -> String {
    let declared = |key: &str| stage.args.iter().any(|(k, _)| k == key);
    let shown: Vec<String> = stage
        .arg_env()
        .into_iter()
        .filter(|e| {
            let key = e.split_once('=').map_or(e.as_str(), |(k, _)| k);
            declared(key) || !BUILTIN_ARGS.contains(&key)
        })
        .collect();
    if shown.is_empty() {
        return argv.join(" ");
    }
    format!("|{} {} {}", shown.len(), shown.join(" "), argv.join(" "))
}

/// The output of a RUN, as the log frames it, turned into the build's stream lines.
struct Output<'w> {
    out: &'w mut dyn Write,
    quiet: bool,
    pending: Vec<u8>,
}

impl Output<'_> {
    fn frames(&mut self) {
        loop {
            let Some(header) = self.pending.get(..8) else {
                return;
            };
            let stream = header.first().copied().unwrap_or(1);
            let size = header
                .get(4..8)
                .and_then(|b| <[u8; 4]>::try_from(b).ok())
                .map_or(0, u32::from_be_bytes) as usize;
            let Some(body) = self.pending.get(8..8 + size) else {
                return;
            };
            let text = String::from_utf8_lossy(body).into_owned();
            self.pending.drain(..8 + size);
            let text = if stream == 2 {
                format!("\u{1b}[91m{text}\u{1b}[0m")
            } else {
                text
            };
            if !self.quiet {
                let _ = self
                    .out
                    .write_all(&ProgressMessage::stream(&text).to_line());
                let _ = self.out.flush();
            }
        }
    }
}

impl Write for Output<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.pending.extend_from_slice(buf);
        self.frames();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<F: Fs> Builder<'_, F> {
    fn request_for(
        &self,
        stage: &Stage,
        argv: Vec<String>,
        mounts: &[String],
        network: Option<&str>,
    ) -> Step<ContainerRequest> {
        let mut env = stage.arg_env();
        for name in BUILTIN_ARGS {
            if let Some(Some(value)) = self.request.build_args.get(*name)
                && !env.iter().any(|e| e.starts_with(&format!("{name}=")))
            {
                env.push(format!("{name}={value}"));
            }
        }
        let mut request = ContainerRequest {
            command: Some(argv),
            entrypoint: Some(vec![String::new()]),
            env,
            healthcheck: Some(HealthOverride {
                test: vec!["NONE".to_owned()],
                ..HealthOverride::default()
            }),
            network_mode: NetworkMode::parse(
                network
                    .or(self.request.network_mode.as_deref())
                    .unwrap_or("default"),
            ),
            ..ContainerRequest::default()
        };
        if stage.platform.arch != doze_oci::Platform::host_linux().arch {
            request.platform = Some(stage.platform.clone());
        }
        for text in mounts {
            if let Some(m) = mount(text)? {
                request.mounts.push(m);
            }
        }
        Ok(request)
    }

    /// RUN.
    pub(crate) fn run(
        &mut self,
        stage: &mut Stage,
        form: &Form,
        mounts: &[String],
        network: Option<&str>,
    ) -> Step<()> {
        let argv = super::steps::argv(stage, form);
        let saved = saved_command(stage, &argv);
        let extra = format!("mounts={mounts:?};network={network:?}");
        let key = super::cache::key(stage.id(), &saved, &extra);
        if let Some((image, config)) = self.cached(&key) {
            self.use_cache(stage, image, config);
            return Ok(());
        }
        let Some(image) = stage.image.clone().filter(|i| !i.layers.is_empty()) else {
            return fail(format!(
                "The command '{}' cannot run: the stage has no files to run it in (FROM scratch)",
                argv.join(" ")
            ));
        };
        let request = self.request_for(stage, argv.clone(), mounts, network)?;
        let spec = CreateSpec {
            image: image.digest.to_string(),
            request,
            sleep: Sleep::Never,
            docker: Some(json!({ "Image": image.config.to_string(), "Cmd": argv })),
            ..CreateSpec::default()
        };
        let record = self.engine.create(spec).map_err(|f| from_fault(&f))?;
        let id = record.id.clone();
        self.arrow(&format!("Running in {}", id.get(..12).unwrap_or(&id)));
        let code = self.run_container(&id);
        let code = match code {
            Ok(code) => code,
            Err(failure) => {
                let _ = self.engine.remove(&id, true, true);
                return Err(failure);
            }
        };
        if code != 0 {
            if self.request.force_rm {
                let _ = self.engine.remove(&id, true, true);
            }
            return Err(Failure {
                message: format!(
                    "The command '{}' returned a non-zero code: {code}",
                    argv.join(" ")
                ),
                code: Some(i64::from(code)),
            });
        }
        let layer = self.engine.layer_tar(&id).map_err(|f| from_fault(&f));
        let layer = match layer {
            Ok(layer) => layer,
            Err(failure) => {
                let _ = self.engine.remove(&id, true, true);
                return Err(failure);
            }
        };
        let layer = Some(layer).filter(|l| l.iter().any(|b| *b != 0));
        let config = stage.config.clone();
        self.commit(stage, config, layer.as_deref(), &saved, &key)?;
        if self.request.rm || self.request.force_rm {
            let _ = self.engine.remove(&id, true, true);
            self.arrow(&format!(
                "Removed intermediate container {}",
                id.get(..12).unwrap_or(&id)
            ));
        }
        Ok(())
    }

    /// Starts the container, sends its output as it comes, and answers its exit code. A client that leaves
    /// kills it.
    fn run_container(&mut self, id: &str) -> Step<i32> {
        // Attached before the start, as `docker run` attaches: nothing the process writes is missed.
        let output_of = self.engine.hub_of(id).subscribe();
        self.engine.start(id).map_err(|f| {
            let mut failure = from_fault(&f);
            failure.code = f.exit_code.map(i64::from);
            failure
        })?;
        let gone = self.gone;
        let mut output = Output {
            out: &mut *self.out,
            quiet: self.request.quiet,
            pending: Vec::new(),
        };
        loop {
            match output_of.recv_timeout(std::time::Duration::from_millis(250)) {
                Ok(chunk) => {
                    let _ = output.write_all(&chunk);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if gone() {
                        let _ = self.engine.kill(id, "SIGKILL");
                        return fail("the client went away: the build was cancelled");
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        self.engine
            .wait(id, WaitFor::NotRunning, &|| gone())
            .map_err(|f| from_fault(&f))
    }
}

impl std::fmt::Debug for Output<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Output")
            .field("pending", &self.pending.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn mounts_beyond_moby() {
        assert!(
            matches!(mount("type=cache,target=/var/cache/apk").unwrap(), Some(Mount::Tmpfs { target, .. }) if target == "/var/cache/apk")
        );
        assert!(matches!(
            mount("type=tmpfs,dst=/t").unwrap(),
            Some(Mount::Tmpfs { .. })
        ));
        assert!(mount("type=secret,id=tok").unwrap().is_none());
        assert!(mount("type=secret,id=tok,required=true").is_err());
        assert!(mount("type=bind,source=x,target=/x").is_err());
        assert!(mount("target=/x").is_err(), "bind is the default type");
    }
}
