//! The instructions that change only the image config (each a `#(nop)` step, as Moby commits them), and WORKDIR,
//! which also makes its directory.

use doze_fs::fs::Fs;
use serde_json::{Value, json};

use super::builder::{Builder, Failure, Stage, Step, fail};
use super::dockerfile::{Command, Form, Health};
use super::gofmt;
use super::words::{process_word, process_words};

/// A command line as the config holds it.
pub(crate) fn argv(stage: &Stage, form: &Form) -> Vec<String> {
    match form {
        Form::Exec(items) => items.clone(),
        Form::Shell(text) => {
            let mut argv = stage.shell();
            argv.push(text.clone());
            argv
        }
    }
}

/// The signals STOPSIGNAL takes: a name (with or without `SIG`), a number, `SIGRTMIN+n`.
fn valid_signal(text: &str) -> bool {
    const NAMES: &[&str] = &[
        "ABRT", "ALRM", "BUS", "CHLD", "CLD", "CONT", "FPE", "HUP", "ILL", "INT", "IO", "IOT",
        "KILL", "PIPE", "POLL", "PROF", "PWR", "QUIT", "SEGV", "STKFLT", "STOP", "SYS", "TERM",
        "TRAP", "TSTP", "TTIN", "TTOU", "URG", "USR1", "USR2", "VTALRM", "WINCH", "XCPU", "XFSZ",
        "RTMIN", "RTMAX",
    ];
    if text.parse::<u32>().is_ok_and(|n| (1..=64).contains(&n)) {
        return true;
    }
    let name = text.to_ascii_uppercase();
    let name = name.strip_prefix("SIG").unwrap_or(&name);
    let base = name.split(['+', '-']).next().unwrap_or_default();
    NAMES.contains(&base)
}

/// `EXPOSE`'s words as the config's keys: `80` is `80/tcp`, a range is each port.
fn ports(words: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for word in words {
        let (ports, proto) = word.split_once('/').unwrap_or((word, "tcp"));
        let proto = proto.to_ascii_lowercase();
        if !matches!(proto.as_str(), "tcp" | "udp" | "sctp") {
            return Err(format!("invalid proto: {proto}"));
        }
        let (lo, hi) = ports.split_once('-').unwrap_or((ports, ports));
        let bad = || format!("invalid containerPort: {ports}");
        let lo: u16 = lo.parse().map_err(|_| bad())?;
        let hi: u16 = hi.parse().map_err(|_| bad())?;
        if hi < lo {
            return Err(format!(
                "invalid range specified for container port: {ports}"
            ));
        }
        out.extend((lo..=hi).map(|p| format!("{p}/{proto}")));
    }
    Ok(out)
}

fn healthcheck(h: &Health) -> (Value, String) {
    let mut value = serde_json::Map::new();
    value.insert("Test".into(), json!(h.test));
    for (key, n) in [
        ("Interval", h.interval),
        ("Timeout", h.timeout),
        ("StartPeriod", h.start_period),
        ("StartInterval", h.start_interval),
        ("Retries", h.retries),
    ] {
        if n != 0 {
            value.insert(key.into(), json!(n));
        }
    }
    let value = Value::Object(value);
    let comment = format!(
        "HEALTHCHECK &{{Test:{} Interval:{} Timeout:{} StartPeriod:{} StartInterval:{} Retries:{}}}",
        gofmt::list(&h.test),
        gofmt::duration(h.interval),
        gofmt::duration(h.timeout),
        gofmt::duration(h.start_period),
        gofmt::duration(h.start_interval),
        h.retries
    );
    (value, comment)
}

/// Puts `key=value` into the list `Env`, replacing the same key, as Moby does.
fn set_env(runtime: &mut serde_json::Map<String, Value>, pairs: &[(String, String)]) {
    let mut env: Vec<String> = runtime
        .get("Env")
        .and_then(|e| serde_json::from_value(e.clone()).ok())
        .unwrap_or_default();
    for (key, value) in pairs {
        let item = format!("{key}={value}");
        match env
            .iter_mut()
            .find(|e| e.split_once('=').map_or(e.as_str(), |(k, _)| k) == key)
        {
            Some(slot) => *slot = item,
            None => env.push(item),
        }
    }
    runtime.insert("Env".into(), json!(env));
}

fn add_keys(runtime: &mut serde_json::Map<String, Value>, field: &str, keys: &[String]) {
    let set = runtime.entry(field).or_insert_with(|| json!({}));
    if !set.is_object() {
        *set = json!({});
    }
    if let Some(map) = set.as_object_mut() {
        for key in keys {
            map.insert(key.clone(), json!({}));
        }
    }
}

fn lexed(result: Result<String, String>) -> Step<String> {
    result.map_err(|message| Failure {
        message,
        code: None,
    })
}

impl<F: Fs> Builder<'_, F> {
    /// The `key=value` pairs of ENV or LABEL, each expanded with what was set before the instruction.
    fn pairs(&self, stage: &Stage, pairs: &[(String, String)]) -> Step<Vec<(String, String)>> {
        let lookup = stage.lookup();
        pairs
            .iter()
            .map(|(k, v)| {
                Ok((
                    lexed(process_word(k, &lookup, self.escape))?,
                    lexed(process_word(v, &lookup, self.escape))?,
                ))
            })
            .collect()
    }

    fn word(&self, stage: &Stage, text: &str) -> Step<String> {
        lexed(process_word(text, &stage.lookup(), self.escape))
    }

    /// A step that only changes the config.
    pub(crate) fn config_step(&mut self, stage: &mut Stage, command: &Command) -> Step<()> {
        match command {
            Command::Arg(args) => self.arg(stage, args),
            Command::Env(pairs) => {
                let pairs = self.pairs(stage, pairs)?;
                let comment = std::iter::once("ENV".to_owned())
                    .chain(pairs.iter().map(|(k, v)| format!("{k}={v}")))
                    .collect::<Vec<_>>()
                    .join(" ");
                self.metadata(stage, &comment, |r| set_env(r, &pairs))
            }
            Command::Label(pairs) => {
                let pairs = self.pairs(stage, pairs)?;
                let comment = std::iter::once("LABEL".to_owned())
                    .chain(pairs.iter().map(|(k, v)| format!("{k}={v}")))
                    .collect::<Vec<_>>()
                    .join(" ");
                let labels: Vec<(String, Value)> =
                    pairs.into_iter().map(|(k, v)| (k, json!(v))).collect();
                self.metadata(stage, &comment, |r| {
                    let set = r.entry("Labels").or_insert_with(|| json!({}));
                    if !set.is_object() {
                        *set = json!({});
                    }
                    if let Some(map) = set.as_object_mut() {
                        map.extend(labels);
                    }
                })
            }
            Command::User(text) => {
                let user = self.word(stage, text)?;
                self.metadata(stage, &format!("USER {user}"), |r| {
                    drop(r.insert("User".into(), json!(user)))
                })
            }
            Command::StopSignal(text) => {
                let signal = self.word(stage, text)?;
                if !valid_signal(&signal) {
                    return fail(format!("Invalid signal: {signal}"));
                }
                self.metadata(stage, &format!("STOPSIGNAL {signal}"), |r| {
                    drop(r.insert("StopSignal".into(), json!(signal)));
                })
            }
            Command::Maintainer(text) => self.maintainer(stage, text),
            other => self.command_step(stage, other),
        }
    }

    fn maintainer(&mut self, stage: &mut Stage, text: &str) -> Step<()> {
        let comment = format!("MAINTAINER {text}");
        let mut with_author = stage.config.clone();
        if let Some(object) = with_author.as_object_mut() {
            object.insert("author".into(), json!(text));
        }
        let config = std::mem::replace(&mut stage.config, with_author);
        let done = self.metadata(stage, &comment, |_| {});
        if done.is_err() {
            stage.config = config;
        }
        done
    }

    fn command_step(&mut self, stage: &mut Stage, command: &Command) -> Step<()> {
        match command {
            Command::Cmd(form) => {
                let argv = argv(stage, form);
                stage.cmd_set = true;
                let comment = format!("CMD {}", gofmt::quote_list(&argv));
                self.metadata(stage, &comment, |r| {
                    drop(r.insert("Cmd".into(), json!(argv)))
                })
            }
            Command::Entrypoint(form) => {
                let argv = argv(stage, form);
                let keep_cmd = stage.cmd_set;
                let comment = format!("ENTRYPOINT {}", gofmt::quote_list(&argv));
                self.metadata(stage, &comment, |r| {
                    r.insert("Entrypoint".into(), json!(argv));
                    if !keep_cmd {
                        r.insert("Cmd".into(), Value::Null);
                    }
                })
            }
            Command::Shell(shell) => {
                let comment = format!("SHELL {}", gofmt::list(shell));
                let shell = shell.clone();
                self.metadata(stage, &comment, |r| {
                    drop(r.insert("Shell".into(), json!(shell)))
                })
            }
            Command::Expose(words) => self.expose(stage, words),
            Command::Volume(items) => self.volume(stage, items),
            Command::Healthcheck(h) => {
                let (value, comment) = healthcheck(h);
                self.metadata(stage, &comment, |r| {
                    drop(r.insert("Healthcheck".into(), value))
                })
            }
            Command::Onbuild(trigger) => {
                let trigger = trigger.clone();
                self.metadata(stage, &format!("ONBUILD {trigger}"), |r| {
                    let list = r.entry("OnBuild").or_insert_with(|| json!([]));
                    if !list.is_array() {
                        *list = json!([]);
                    }
                    if let Some(list) = list.as_array_mut() {
                        list.push(json!(trigger));
                    }
                })
            }
            _ => fail("this instruction is not one the classic builder runs"),
        }
    }

    fn arg(&mut self, stage: &mut Stage, args: &[(String, Option<String>)]) -> Step<()> {
        let mut shown = Vec::new();
        for (name, default) in args {
            let default = match default {
                Some(text) => Some(self.word(stage, text)?),
                None => None,
            };
            shown.push(match &default {
                Some(value) => format!("{name}={value}"),
                None => name.clone(),
            });
            self.declare(stage, name, default);
        }
        self.metadata(stage, &format!("ARG {}", shown.join(" ")), |_| {})
    }

    fn expose(&mut self, stage: &mut Stage, words: &[String]) -> Step<()> {
        let lookup = stage.lookup();
        let mut expanded = Vec::new();
        for word in words {
            expanded.extend(
                process_words(word, &lookup, self.escape).map_err(|message| Failure {
                    message,
                    code: None,
                })?,
            );
        }
        let keys = ports(&expanded).map_err(|message| Failure {
            message,
            code: None,
        })?;
        let comment = format!("EXPOSE {}", expanded.join(" "));
        self.metadata(stage, &comment, |r| add_keys(r, "ExposedPorts", &keys))
    }

    fn volume(&mut self, stage: &mut Stage, items: &[String]) -> Step<()> {
        let mut volumes = Vec::new();
        for item in items {
            let volume = self.word(stage, item)?;
            if volume.trim().is_empty() {
                return fail("VOLUME specified can not be an empty string");
            }
            volumes.push(volume);
        }
        let comment = format!("VOLUME {}", gofmt::list(&volumes));
        self.metadata(stage, &comment, |r| add_keys(r, "Volumes", &volumes))
    }

    /// WORKDIR: the directory (and the ones on the way) made, root's and 0755, when the image has none there.
    pub(crate) fn workdir(&mut self, stage: &mut Stage, text: &str) -> Step<()> {
        let asked = self.word(stage, text)?;
        let current = stage.working_dir();
        let dir = if asked.starts_with('/') {
            super::ignore::clean(&asked)
        } else {
            super::ignore::clean(&format!("/{}/{asked}", current.trim_start_matches('/')))
        };
        let created_by = format!("{} #(nop) WORKDIR {dir}", stage.shell().join(" "));
        let key = super::cache::key(stage.id(), &created_by, "");
        if let Some((image, config)) = self.cached(&key) {
            self.use_cache(stage, image, config);
            return Ok(());
        }
        let fake = crate::util::random_hex(6).unwrap_or_default();
        self.arrow(&format!("Running in {fake}"));
        let tree = self.tree_of(stage)?;
        let rel = dir.trim_start_matches('/');
        let real = tree.resolve(rel.as_bytes(), true);
        let layer = if tree.is_dir(&real) {
            None
        } else {
            let mut planned = std::collections::BTreeMap::new();
            planned.insert(
                real.clone(),
                super::tree::Node {
                    kind: super::tree::Kind::Dir,
                    mode: 0o755,
                    uid: 0,
                    gid: 0,
                    mtime: super::now_secs(),
                    size: 0,
                    layer: 0,
                    xattrs: Vec::new(),
                    data: None,
                },
            );
            let placement = super::copy::Placement {
                target: &tree,
                dest: "/",
                identity: Some(super::copy::Identity::default()),
                chmod: None,
                now: super::now_secs(),
            };
            super::copy::fill_parents(&placement, &mut planned).map_err(|message| Failure {
                message,
                code: None,
            })?;
            Some(super::copy::tar(&planned).map_err(|message| Failure {
                message,
                code: None,
            })?)
        };
        let mut config = stage.config.clone();
        if let Some(runtime) = super::image::runtime(&mut config) {
            runtime.insert("WorkingDir".into(), json!(dir));
        }
        self.commit(stage, config, layer.as_deref(), &created_by, &key)?;
        if self.request.rm {
            self.arrow(&format!("Removed intermediate container {fake}"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn exposed_ports_and_signals() {
        assert_eq!(
            ports(&["80".into(), "53/udp".into(), "8000-8002".into()]).unwrap(),
            vec!["80/tcp", "53/udp", "8000/tcp", "8001/tcp", "8002/tcp"]
        );
        assert!(ports(&["http".into()]).is_err());
        assert!(
            valid_signal("SIGTERM")
                && valid_signal("term")
                && valid_signal("9")
                && valid_signal("SIGRTMIN+3")
        );
        assert!(!valid_signal("SIGNOPE") && !valid_signal("99"));
    }

    #[test]
    fn the_healthcheck_history_line_is_gos() {
        let h = Health {
            test: vec!["CMD-SHELL".into(), "true".into()],
            interval: 5_000_000_000,
            timeout: 2_000_000_000,
            ..Health::default()
        };
        let (value, comment) = healthcheck(&h);
        assert_eq!(
            comment,
            "HEALTHCHECK &{Test:[CMD-SHELL true] Interval:5s Timeout:2s StartPeriod:0s StartInterval:0s Retries:0}"
        );
        assert_eq!(
            value,
            json!({ "Test": ["CMD-SHELL", "true"], "Interval": 5_000_000_000_i64, "Timeout": 2_000_000_000_i64 })
        );
    }

    #[test]
    fn env_replaces_in_place() {
        let mut runtime = serde_json::Map::new();
        runtime.insert("Env".into(), json!(["PATH=/bin", "A=1"]));
        set_env(
            &mut runtime,
            &[
                ("PATH".into(), "/opt:/bin".into()),
                ("B".into(), "2".into()),
            ],
        );
        assert_eq!(runtime["Env"], json!(["PATH=/opt:/bin", "A=1", "B=2"]));
    }
}
