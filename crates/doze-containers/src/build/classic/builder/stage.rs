//! A stage: being built, and done.

use doze_oci::{Digest, Platform};
use serde_json::Value;

use crate::state::ImageRecord;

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

    pub(super) fn runtime_list(&self, key: &str) -> Vec<String> {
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
