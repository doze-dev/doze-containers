//! A Dockerfile reader of our own, as BuildKit's parser (which Moby's classic builder uses) reads one: parser
//! directives (`escape`, `syntax`, `check`), line continuations with the escape character, comments (also inside
//! a continued instruction), flags, JSON and shell forms, and each instruction's arguments checked as Moby checks
//! them. Words are kept as written: variables are expanded when the instruction runs (`words`).
//!
//! Heredocs (`RUN <<EOF`) are refused by name: Moby's classic builder swallows their body without running it.

use std::fmt;

use super::words::split_words;

mod args;
mod lines;

use args::{
    Flags, at_least_one, copy_spec, exactly_one, form, from, health, name_values, refuse_heredoc,
};
use lines::{directives, json_form, logical_lines, split_flags};

/// A Dockerfile that cannot be read: Moby's words, and the line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParseError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            f.write_str(&self.message)
        } else {
            write!(
                f,
                "dockerfile parse error on line {}: {}",
                self.line, self.message
            )
        }
    }
}

fn error(line: usize, message: impl Into<String>) -> ParseError {
    ParseError {
        line,
        message: message.into(),
    }
}

/// A command line in one of its two forms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Form {
    /// `["prog", "arg"]`: run as it is.
    Exec(Vec<String>),
    /// `prog arg`: given to the shell.
    Shell(String),
}

/// `HEALTHCHECK`'s options and test, as written.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Health {
    /// `["NONE"]`, `["CMD", ...]` or `["CMD-SHELL", "..."]`.
    pub test: Vec<String>,
    pub interval: i64,
    pub timeout: i64,
    pub start_period: i64,
    pub start_interval: i64,
    pub retries: i64,
}

/// What COPY and ADD say.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct CopySpec {
    pub sources: Vec<String>,
    pub dest: String,
    pub from: Option<String>,
    pub chown: Option<String>,
    pub chmod: Option<String>,
    /// Sources came as a JSON array.
    pub json: bool,
}

/// One instruction, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Command {
    From {
        image: String,
        name: Option<String>,
        platform: Option<String>,
    },
    /// Names, with their defaults as written.
    Arg(Vec<(String, Option<String>)>),
    Env(Vec<(String, String)>),
    Label(Vec<(String, String)>),
    Workdir(String),
    User(String),
    StopSignal(String),
    Maintainer(String),
    Run {
        form: Form,
        /// `--mount` values as written.
        mounts: Vec<String>,
        network: Option<String>,
    },
    Cmd(Form),
    Entrypoint(Form),
    Shell(Vec<String>),
    Expose(Vec<String>),
    Volume(Vec<String>),
    Copy(CopySpec),
    Add(CopySpec),
    Healthcheck(Health),
    /// The trigger as Moby keeps it: its keyword in capitals and the rest as written.
    Onbuild(String),
}

/// One instruction as it stands in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Instruction {
    /// The line it starts on, from 1.
    pub line: usize,
    /// What `Step N/M :` shows: the instruction with its continuations joined.
    pub original: String,
    pub command: Command,
}

/// A whole Dockerfile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Dockerfile {
    pub instructions: Vec<Instruction>,
    /// The escape character (`\` unless the `escape` directive says `` ` ``).
    pub escape: char,
    /// Lines the classic builder warns about (empty continuation lines).
    pub warnings: Vec<String>,
}

fn keyword_flags(keyword: &str) -> &'static [&'static str] {
    match keyword {
        "from" => &["platform"],
        "copy" => &["from", "chown", "chmod", "link"],
        "add" => &["chown", "chmod", "link"],
        "run" => &["mount", "network"],
        "healthcheck" => &[
            "interval",
            "timeout",
            "start-period",
            "start-interval",
            "retries",
        ],
        _ => &[],
    }
}

/// One logical line as an instruction.
fn command(keyword: &str, text: &str, escape: char, line: usize) -> Result<Command, ParseError> {
    let (flag_words, rest) = split_flags(text);
    let flags = Flags::parse(&flag_words, keyword_flags(keyword), line)?;
    let rest = rest.as_str();
    Ok(match keyword {
        "from" => from(&flags, rest, line)?,
        "arg" => Command::Arg(args(rest, escape, line)?),
        "env" => Command::Env(name_values("ENV", rest, escape, line)?),
        "label" => Command::Label(name_values("LABEL", rest, escape, line)?),
        "workdir" => Command::Workdir(exactly_one("WORKDIR", rest, line)?),
        "user" => Command::User(exactly_one("USER", rest, line)?),
        "stopsignal" => Command::StopSignal(exactly_one("STOPSIGNAL", rest, line)?),
        "maintainer" => Command::Maintainer(exactly_one("MAINTAINER", rest, line)?),
        "run" => {
            refuse_heredoc(rest, line)?;
            if rest.trim().is_empty() {
                return Err(error(line, "RUN requires at least one argument"));
            }
            Command::Run {
                form: form(rest, line)?,
                mounts: flags.all("mount"),
                network: flags.one("network"),
            }
        }
        "cmd" => Command::Cmd(form(rest, line)?),
        "entrypoint" => Command::Entrypoint(form(rest, line)?),
        "shell" => match json_form(rest).map_err(|m| error(line, m))? {
            Some(items) if !items.is_empty() => Command::Shell(items),
            _ => {
                return Err(error(
                    line,
                    "SHELL requires the arguments to be in JSON form",
                ));
            }
        },
        "expose" => Command::Expose(at_least_one(
            "EXPOSE",
            rest.split_whitespace().map(str::to_owned).collect(),
            line,
        )?),
        "volume" => {
            let items = match json_form(rest).map_err(|m| error(line, m))? {
                Some(items) => items,
                None => rest.split_whitespace().map(str::to_owned).collect(),
            };
            Command::Volume(at_least_one("VOLUME", items, line)?)
        }
        "copy" | "add" => {
            refuse_heredoc(rest, line)?;
            let name = keyword.to_ascii_uppercase();
            let spec = copy_spec(&name, &flags, rest, line)?;
            if keyword == "copy" {
                Command::Copy(spec)
            } else {
                Command::Add(spec)
            }
        }
        "healthcheck" => Command::Healthcheck(health(&flags, rest, line)?),
        "onbuild" => onbuild(text, escape, line)?,
        other => return Err(unknown(other, line)),
    })
}

fn args(
    rest: &str,
    escape: char,
    line: usize,
) -> Result<Vec<(String, Option<String>)>, ParseError> {
    let words = split_words(rest, escape);
    if words.is_empty() {
        return Err(error(line, "ARG requires at least one argument"));
    }
    Ok(words
        .into_iter()
        .map(|w| match w.split_once('=') {
            Some((k, v)) => (k.to_owned(), Some(v.to_owned())),
            None => (w, None),
        })
        .collect())
}

fn onbuild(text: &str, escape: char, line: usize) -> Result<Command, ParseError> {
    let trigger = text.trim();
    if trigger.is_empty() {
        return Err(error(line, "ONBUILD requires at least one argument"));
    }
    let (word, rest) = trigger
        .split_once(char::is_whitespace)
        .unwrap_or((trigger, ""));
    let inner = word.to_ascii_lowercase();
    match inner.as_str() {
        "onbuild" => {
            return Err(error(
                line,
                "Chaining ONBUILD via `ONBUILD ONBUILD` isn't allowed",
            ));
        }
        "from" | "maintainer" => {
            return Err(error(
                line,
                format!(
                    "{} isn't allowed as an ONBUILD trigger",
                    inner.to_ascii_uppercase()
                ),
            ));
        }
        _ => {}
    }
    command(&inner, rest, escape, line)?;
    Ok(Command::Onbuild(format!(
        "{} {}",
        inner.to_ascii_uppercase(),
        rest.trim_start()
    )))
}

const KEYWORDS: &[&str] = &[
    "add",
    "arg",
    "cmd",
    "copy",
    "entrypoint",
    "env",
    "expose",
    "from",
    "healthcheck",
    "label",
    "maintainer",
    "onbuild",
    "run",
    "shell",
    "stopsignal",
    "user",
    "volume",
    "workdir",
];

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut previous = row.first().copied().unwrap_or(0);
        if let Some(first) = row.first_mut() {
            *first = i + 1;
        }
        for (j, cb) in b.iter().enumerate() {
            let substitute = previous + usize::from(ca != *cb);
            let left = row.get(j).copied().unwrap_or(0) + 1;
            let up = row.get(j + 1).copied().unwrap_or(0) + 1;
            previous = row.get(j + 1).copied().unwrap_or(0);
            if let Some(cell) = row.get_mut(j + 1) {
                *cell = substitute.min(left).min(up);
            }
        }
    }
    row.last().copied().unwrap_or(0)
}

fn unknown(keyword: &str, line: usize) -> ParseError {
    let upper = keyword.to_ascii_uppercase();
    let near = KEYWORDS
        .iter()
        .map(|k| (distance(keyword, k), k))
        .filter(|(d, _)| *d <= 2)
        .min();
    match near {
        Some((_, k)) => error(
            line,
            format!(
                "unknown instruction: {upper} (did you mean {}?)",
                k.to_ascii_uppercase()
            ),
        ),
        None => error(line, format!("unknown instruction: {upper}")),
    }
}

/// Reads a Dockerfile.
///
/// # Errors
/// Moby's words for what it refuses, with the line.
pub(crate) fn parse(text: &str) -> Result<Dockerfile, ParseError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<&str> = text.lines().collect();
    let escape = directives(&lines)?;
    let mut instructions = Vec::new();
    let mut warnings = Vec::new();
    for (line, joined, empty_seen) in logical_lines(&lines, escape) {
        let trimmed = joined.trim();
        let (word, rest) = trimmed
            .split_once(char::is_whitespace)
            .unwrap_or((trimmed, ""));
        let command = command(&word.to_ascii_lowercase(), rest, escape, line)?;
        if empty_seen {
            warnings.push(trimmed.to_owned());
        }
        instructions.push(Instruction {
            line,
            original: trimmed.to_owned(),
            command,
        });
    }
    if instructions.is_empty() {
        return Err(error(0, "the Dockerfile cannot be empty"));
    }
    Ok(Dockerfile {
        instructions,
        escape,
        warnings,
    })
}

#[cfg(test)]
mod tests;
