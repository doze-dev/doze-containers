//! Each instruction's arguments, checked as Moby checks them: flags, name-value lists, `HEALTHCHECK`'s options,
//! COPY and ADD, FROM, and heredocs refused by name.

use super::lines::json_form;
use super::{Command, CopySpec, Form, Health, ParseError, error};
use crate::build::classic::gofmt;
use crate::build::classic::words::split_words;

/// Flags of BuildKit's Dockerfile frontend that the classic builder has nothing for.
pub(super) const BUILDKIT_ONLY: &[&str] = &[
    "checksum",
    "keep-git-dir",
    "parents",
    "exclude",
    "security",
    "unpack",
];

/// The flags an instruction accepts, parsed: `--name=value` or `--name`.
pub(super) struct Flags {
    given: Vec<(String, Option<String>)>,
}

impl Flags {
    pub(super) fn parse(
        words: &[String],
        allowed: &[&str],
        line: usize,
    ) -> Result<Self, ParseError> {
        let mut given = Vec::new();
        for word in words {
            let body = word.trim_start_matches('-');
            let (name, value) = match body.split_once('=') {
                Some((n, v)) => (n.to_owned(), Some(v.to_owned())),
                None => (body.to_owned(), None),
            };
            if BUILDKIT_ONLY.contains(&name.as_str()) {
                return Err(error(
                    line,
                    format!(
                        "the --{name} option requires BuildKit. Refer to https://docs.docker.com/go/buildkit/ to learn how to build images with BuildKit enabled"
                    ),
                ));
            }
            if !allowed.contains(&name.as_str()) {
                return Err(error(line, format!("Unknown flag: {name}")));
            }
            given.push((name, value));
        }
        Ok(Self { given })
    }

    pub(super) fn one(&self, name: &str) -> Option<String> {
        self.given
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone().unwrap_or_default())
    }

    pub(super) fn all(&self, name: &str) -> Vec<String> {
        self.given
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| v.clone().unwrap_or_default())
            .collect()
    }
}

pub(super) fn form(rest: &str, line: usize) -> Result<Form, ParseError> {
    Ok(match json_form(rest).map_err(|m| error(line, m))? {
        Some(items) => Form::Exec(items),
        None => Form::Shell(rest.to_owned()),
    })
}

/// `key=value ...`, or the old `key value` form where it is allowed.
pub(super) fn name_values(
    keyword: &str,
    rest: &str,
    escape: char,
    line: usize,
) -> Result<Vec<(String, String)>, ParseError> {
    let words = split_words(rest, escape);
    let Some(first) = words.first() else {
        return Err(error(
            line,
            format!("{keyword} requires at least one argument"),
        ));
    };
    if !first.contains('=') {
        let mut parts = rest.trim().splitn(2, char::is_whitespace);
        let key = parts.next().unwrap_or_default().to_owned();
        let value = parts.next().map(str::trim_start).unwrap_or_default();
        if value.is_empty() {
            return Err(error(line, format!("{keyword} must have two arguments")));
        }
        return Ok(vec![(key, value.to_owned())]);
    }
    words
        .iter()
        .map(|w| match w.split_once('=') {
            Some((k, v)) if !k.is_empty() => Ok((k.to_owned(), v.to_owned())),
            _ => Err(error(
                line,
                format!("Syntax error - can't find = in \"{w}\". Must be of the form: name=value"),
            )),
        })
        .collect()
}

pub(super) fn health(flags: &Flags, rest: &str, line: usize) -> Result<Health, ParseError> {
    let mut words = rest.trim().splitn(2, char::is_whitespace);
    let kind = words.next().unwrap_or_default().to_ascii_uppercase();
    let after = words.next().unwrap_or_default().trim();
    if kind == "NONE" {
        if !after.is_empty() || !flags.given.is_empty() {
            return Err(error(line, "HEALTHCHECK NONE takes no arguments"));
        }
        return Ok(Health {
            test: vec!["NONE".into()],
            ..Health::default()
        });
    }
    if kind != "CMD" {
        return Err(error(
            line,
            format!("Unknown type \"{kind}\" in HEALTHCHECK (try CMD)"),
        ));
    }
    if after.is_empty() {
        return Err(error(line, "Missing command after HEALTHCHECK CMD"));
    }
    let test = match form(after, line)? {
        Form::Exec(items) => std::iter::once("CMD".to_owned()).chain(items).collect(),
        Form::Shell(text) => vec!["CMD-SHELL".to_owned(), text],
    };
    let time = |name: &str| -> Result<i64, ParseError> {
        let Some(text) = flags.one(name) else {
            return Ok(0);
        };
        let nanos = gofmt::parse_duration(&text).map_err(|m| error(line, m))?;
        if nanos != 0 && nanos < 1_000_000 {
            return Err(error(
                line,
                format!("Interval \"{name}\" cannot be less than 1ms"),
            ));
        }
        Ok(nanos)
    };
    let retries = match flags.one("retries") {
        None => 0,
        Some(text) => text.parse::<i64>().map_err(|_| {
            error(
                line,
                format!("strconv.ParseInt: parsing \"{text}\": invalid syntax"),
            )
        })?,
    };
    if retries < 0 {
        return Err(error(line, "--retries cannot be negative"));
    }
    Ok(Health {
        test,
        interval: time("interval")?,
        timeout: time("timeout")?,
        start_period: time("start-period")?,
        start_interval: time("start-interval")?,
        retries,
    })
}

pub(super) fn copy_spec(
    keyword: &str,
    flags: &Flags,
    rest: &str,
    line: usize,
) -> Result<CopySpec, ParseError> {
    let (items, json) = match json_form(rest).map_err(|m| error(line, m))? {
        Some(items) => (items, true),
        None => (rest.split_whitespace().map(str::to_owned).collect(), false),
    };
    if items.len() < 2 {
        return Err(error(
            line,
            format!(
                "{keyword} requires at least two arguments, but only one was provided. Destination could not be determined."
            ),
        ));
    }
    let mut sources = items;
    let dest = sources.pop().unwrap_or_default();
    Ok(CopySpec {
        sources,
        dest,
        from: flags.one("from"),
        chown: flags.one("chown").filter(|c| !c.is_empty()),
        chmod: flags.one("chmod").filter(|c| !c.is_empty()),
        json,
    })
}

/// A stage name as BuildKit allows it.
fn valid_stage_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
}

pub(super) fn from(flags: &Flags, rest: &str, line: usize) -> Result<Command, ParseError> {
    let words: Vec<&str> = rest.split_whitespace().collect();
    let (image, name) = match words.as_slice() {
        [image] => ((*image).to_owned(), None),
        [image, kw, name] if kw.eq_ignore_ascii_case("as") => {
            let name = name.to_ascii_lowercase();
            if !valid_stage_name(&name) {
                return Err(error(
                    line,
                    format!(
                        "invalid name for build stage: \"{name}\", name can't start with a number or contain symbols"
                    ),
                ));
            }
            ((*image).to_owned(), Some(name))
        }
        _ => return Err(error(line, "FROM requires either one or three arguments")),
    };
    Ok(Command::From {
        image,
        name,
        platform: flags.one("platform").filter(|p| !p.is_empty()),
    })
}

pub(super) fn exactly_one(keyword: &str, rest: &str, line: usize) -> Result<String, ParseError> {
    if rest.trim().is_empty() {
        return Err(error(
            line,
            format!("{keyword} requires exactly one argument"),
        ));
    }
    Ok(rest.trim().to_owned())
}

pub(super) fn at_least_one(
    keyword: &str,
    items: Vec<String>,
    line: usize,
) -> Result<Vec<String>, ParseError> {
    if items.is_empty() {
        return Err(error(
            line,
            format!("{keyword} requires at least one argument"),
        ));
    }
    Ok(items)
}

/// Refuses a heredoc (`<<EOF`, `<<-EOF`, `<<"EOF"`) in RUN, COPY or ADD.
pub(super) fn refuse_heredoc(rest: &str, line: usize) -> Result<(), ParseError> {
    let mut at = rest;
    while let Some(i) = at.find("<<") {
        let after = at.get(i + 2..).unwrap_or_default();
        let after = after.strip_prefix('-').unwrap_or(after);
        if after.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '"' || c == '\'')
        {
            return Err(error(
                line,
                "heredocs (<<EOF) are not run by Doze Containers' legacy builder (Moby's skips their body): \
                 build with buildx (`docker buildx build`)",
            ));
        }
        at = after;
    }
    Ok(())
}
