//! Environments: the project's (process environment over `.env`) and a container's (`environment` over
//! `env_file`).

use std::collections::BTreeMap;

use crate::dotenv::{parse_dotenv, parse_dotenv_reporting};
use crate::error::{Error, ErrorKind, Warning, WarningKind};
use crate::load::Files;
use crate::model::Service;

/// The project environment: the variables of the `.env` file, with the process environment on top.
///
/// Values in the file may refer to the process environment and to earlier lines of the file.
///
/// # Errors
/// An [`Error`] with the line of the `.env` file that could not be read. Its file label is `.env`.
pub fn project_environment(
    process: &BTreeMap<String, String>,
    dotenv: Option<&str>,
) -> Result<BTreeMap<String, String>, Error> {
    project_environment_reporting(process, dotenv).map(|(env, _)| env)
}

/// [`project_environment`], also giving a warning for each variable the `.env` file refers to that is not
/// set (it reads as empty), as Compose prints them.
///
/// # Errors
/// As [`project_environment`].
pub fn project_environment_reporting(
    process: &BTreeMap<String, String>,
    dotenv: Option<&str>,
) -> Result<(BTreeMap<String, String>, Vec<Warning>), Error> {
    let mut env = BTreeMap::new();
    let mut unset = Vec::new();
    if let Some(text) = dotenv {
        let lookup = |name: &str| process.get(name).cloned();
        let pairs = parse_dotenv_reporting(text, &lookup, &mut unset)
            .map_err(|e| dotenv_error(".env", &e))?;
        env.extend(pairs);
    }
    env.extend(process.iter().map(|(k, v)| (k.clone(), v.clone())));
    Ok((env, unset_warnings(".env", unset)))
}

fn unset_warnings(file: &str, unset: Vec<String>) -> Vec<Warning> {
    let warning = |name| Warning {
        file: file.to_owned(),
        path: String::new(),
        kind: WarningKind::UnsetVariable(name),
    };
    unset.into_iter().map(warning).collect()
}

fn dotenv_error(file: &str, e: &crate::dotenv::DotenvError) -> Error {
    Error::new(file, "", ErrorKind::Value, e.message.clone())
        .at_line(u32::try_from(e.line).unwrap_or(0))
}

/// The environment a container of `service` gets from the Compose file (the image's own variables come under it).
///
/// By Compose's precedence: the `env_file` files in order, later ones over earlier ones; then `environment`
/// over all of them. A name in `environment` with no value takes the project environment's value; when the
/// project environment does not have it, the variable is not passed at all, even if an `env_file` sets it.
/// Values in an `env_file` are interpolated from the project environment first, then from `environment`.
/// A file with `format: raw` is read like `docker run --env-file`: plain `NAME=value` lines taken as written.
///
/// # Errors
/// An [`Error`] when a required `env_file` is missing or a file cannot be read as an environment file.
pub fn container_environment(
    service: &Service,
    project_env: &BTreeMap<String, String>,
    files: &dyn Files,
) -> Result<BTreeMap<String, String>, Error> {
    let resolved: BTreeMap<&str, Option<String>> = service
        .environment
        .iter()
        .map(|(name, value)| {
            (
                name.as_str(),
                value.clone().or_else(|| project_env.get(name).cloned()),
            )
        })
        .collect();
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    for (i, env_file) in service.env_file.iter().enumerate() {
        let path = format!("services.{}.env_file[{i}]", service.name);
        let Some(bytes) = files.read(&env_file.path) else {
            if env_file.required {
                let message = format!("the env file {} was not found", env_file.path);
                return Err(Error::new("", &path, ErrorKind::File, message));
            }
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let lookup = |name: &str| {
            project_env
                .get(name)
                .cloned()
                .or_else(|| resolved.get(name).cloned().flatten())
        };
        if env_file.format.as_deref() == Some("raw") {
            let pairs = raw_lines(&text, &lookup)
                .map_err(|message| Error::new(&env_file.path, &path, ErrorKind::Value, message))?;
            env.extend(pairs);
            continue;
        }
        let pairs = parse_dotenv(&text, &lookup).map_err(|e| dotenv_error(&env_file.path, &e))?;
        env.extend(pairs);
    }
    for (name, value) in resolved {
        match value {
            Some(value) => env.insert(name.to_owned(), value),
            None => env.remove(name),
        };
    }
    Ok(env)
}

/// Reads every service's `label_file` files into its labels. Later files win over earlier ones, and the
/// labels written in the Compose file win over all of them. A `${VAR}` in a label file reads as empty, with
/// a warning: Compose gives label files no environment to look in.
pub(crate) fn label_files(
    project: &mut crate::model::Project,
    files: &dyn Files,
    file: &str,
    warnings: &mut Vec<Warning>,
) -> Result<(), Error> {
    for service in project.services.values_mut() {
        let mut labels = BTreeMap::new();
        for (i, label_file) in service.label_file.iter().enumerate() {
            let path = format!("services.{}.label_file[{i}]", service.name);
            let Some(bytes) = files.read(label_file) else {
                let message = format!("the label file {label_file} was not found");
                return Err(Error::new(file, &path, ErrorKind::File, message));
            };
            let text = String::from_utf8_lossy(&bytes);
            let mut unset = Vec::new();
            let pairs = parse_dotenv_reporting(&text, &|_| None, &mut unset)
                .map_err(|e| dotenv_error(label_file, &e))?;
            warnings.extend(unset_warnings(label_file, unset));
            labels.extend(pairs);
        }
        labels.extend(std::mem::take(&mut service.labels));
        service.labels = labels;
    }
    Ok(())
}

/// The format of `docker run --env-file`: `NAME=value` taken as written (no quotes, no interpolation, nothing
/// trimmed after the `=`), `#` comments, and a bare `NAME` taken from `lookup` when it has it.
fn raw_lines(
    text: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for line in text.lines() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = match line.split_once('=') {
            Some((key, value)) => (key, Some(value)),
            None => (line, None),
        };
        if key.is_empty() {
            return Err(format!("no variable name on line {line:?}"));
        }
        if key.contains([' ', '\t', '\n', '\u{b}', '\u{c}', '\r']) {
            return Err(format!("variable {key:?} contains whitespace"));
        }
        if let Some(value) = value.map(str::to_owned).or_else(|| lookup(key)) {
            out.push((key.to_owned(), value));
        }
    }
    Ok(out)
}
