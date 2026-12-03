//! A Dockerfile reader of our own, as BuildKit's parser (which Moby's classic builder uses) reads one: parser
//! directives (`escape`, `syntax`, `check`), line continuations with the escape character, comments (also inside
//! a continued instruction), flags, JSON and shell forms, and each instruction's arguments checked as Moby checks
//! them. Words are kept as written: variables are expanded when the instruction runs (`words`).
//!
//! Heredocs (`RUN <<EOF`) are refused by name: Moby's classic builder swallows their body without running it.

use std::fmt;

use super::words::split_words;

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

/// The parser directives at the top: the escape character.
fn directives(lines: &[&str]) -> Result<char, ParseError> {
    let mut escape = None;
    for (n, line) in lines.iter().enumerate() {
        let Some(body) = line.trim().strip_prefix('#') else {
            break;
        };
        let Some((key, value)) = body.split_once('=') else {
            break;
        };
        let key = key.trim();
        if key.is_empty()
            || !key.starts_with(|c: char| c.is_ascii_alphabetic())
            || !key.chars().all(|c| c.is_ascii_alphanumeric())
        {
            break;
        }
        match key.to_ascii_lowercase().as_str() {
            "escape" => {
                if escape.is_some() {
                    return Err(error(n + 1, "only one escape parser directive can be used"));
                }
                escape = Some(match value.trim() {
                    "\\" => '\\',
                    "`" => '`',
                    other => {
                        return Err(error(
                            n + 1,
                            format!("invalid escape token '{other}' does not match ` or \\"),
                        ));
                    }
                });
            }
            "syntax" | "check" => {}
            _ => break,
        }
    }
    Ok(escape.unwrap_or('\\'))
}

fn is_comment(line: &str) -> bool {
    line.trim_start().starts_with('#')
}

/// A line without its continuation character: the text and whether the instruction ends here.
fn continuation(line: &str, escape: char) -> (String, bool) {
    let trimmed = line.trim_end_matches([' ', '\t']);
    match trimmed.strip_suffix(escape) {
        Some(head) => (head.to_owned(), false),
        None => (line.to_owned(), true),
    }
}

/// The logical lines of a Dockerfile: (first line number, joined text, had an empty continuation line).
fn logical_lines(lines: &[&str], escape: char) -> Vec<(usize, String, bool)> {
    let mut out = Vec::new();
    let mut n = 0;
    while let Some(raw) = lines.get(n) {
        n += 1;
        let start = n;
        let first = raw.trim_start();
        if first.starts_with('#') {
            continue;
        }
        let (mut line, mut ended) = continuation(first, escape);
        if ended && line.trim().is_empty() {
            continue;
        }
        let mut empty_seen = false;
        while !ended {
            let Some(next) = lines.get(n) else {
                break;
            };
            n += 1;
            if is_comment(next) {
                continue;
            }
            if next.trim_start().is_empty() {
                empty_seen = true;
                continue;
            }
            let (more, end) = continuation(next, escape);
            line.push_str(&more);
            ended = end;
        }
        out.push((start, line, empty_seen));
    }
    out
}

/// BuildKit's `extractBuilderFlags`: the `--name=value` words at the start, unquoted, and the rest.
fn split_flags(text: &str) -> (Vec<String>, String) {
    let mut flags = Vec::new();
    let mut rest = text.trim_start();
    loop {
        if !rest.starts_with("--") {
            return (flags, rest.to_owned());
        }
        let mut word = String::new();
        let mut quote: Option<char> = None;
        let mut end = rest.len();
        let mut chars = rest.char_indices();
        while let Some((i, c)) = chars.next() {
            match quote {
                Some(q) if c == q => quote = None,
                Some(_) if c == '\\' => {
                    if let Some((_, next)) = chars.next() {
                        word.push(next);
                    }
                }
                Some(_) => word.push(c),
                None if c.is_whitespace() => {
                    end = i;
                    break;
                }
                None if c == '"' || c == '\'' => quote = Some(c),
                None if c == '\\' => {
                    if let Some((_, next)) = chars.next() {
                        word.push(next);
                    }
                }
                None => word.push(c),
            }
        }
        rest = rest.get(end..).unwrap_or_default().trim_start();
        if word == "--" {
            return (flags, rest.to_owned());
        }
        flags.push(word);
    }
}

/// A JSON array of strings; `Err` with Moby's words for an array of something else; `Ok(None)` for not JSON.
fn json_form(rest: &str) -> Result<Option<Vec<String>>, String> {
    let text = rest.trim_start();
    if !text.starts_with('[') {
        return Ok(None);
    }
    match serde_json::from_str::<Vec<serde_json::Value>>(text) {
        Err(_) => Ok(None),
        Ok(items) => items
            .into_iter()
            .map(|v| match v {
                serde_json::Value::String(s) => Ok(s),
                _ => Err(
                    "when using JSON array syntax, arrays must be comprised of strings only"
                        .to_owned(),
                ),
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
    }
}

/// Flags of BuildKit's Dockerfile frontend that the classic builder has nothing for.
const BUILDKIT_ONLY: &[&str] = &[
    "checksum",
    "keep-git-dir",
    "parents",
    "exclude",
    "security",
    "unpack",
];

/// The flags an instruction accepts, parsed: `--name=value` or `--name`.
struct Flags {
    given: Vec<(String, Option<String>)>,
}

impl Flags {
    fn parse(words: &[String], allowed: &[&str], line: usize) -> Result<Self, ParseError> {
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

    fn one(&self, name: &str) -> Option<String> {
        self.given
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone().unwrap_or_default())
    }

    fn all(&self, name: &str) -> Vec<String> {
        self.given
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| v.clone().unwrap_or_default())
            .collect()
    }
}

fn form(rest: &str, line: usize) -> Result<Form, ParseError> {
    Ok(match json_form(rest).map_err(|m| error(line, m))? {
        Some(items) => Form::Exec(items),
        None => Form::Shell(rest.to_owned()),
    })
}

/// `key=value ...`, or the old `key value` form where it is allowed.
fn name_values(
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

fn health(flags: &Flags, rest: &str, line: usize) -> Result<Health, ParseError> {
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
        let nanos = super::gofmt::parse_duration(&text).map_err(|m| error(line, m))?;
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

fn copy_spec(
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

fn from(flags: &Flags, rest: &str, line: usize) -> Result<Command, ParseError> {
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

fn exactly_one(keyword: &str, rest: &str, line: usize) -> Result<String, ParseError> {
    if rest.trim().is_empty() {
        return Err(error(
            line,
            format!("{keyword} requires exactly one argument"),
        ));
    }
    Ok(rest.trim().to_owned())
}

fn at_least_one(keyword: &str, items: Vec<String>, line: usize) -> Result<Vec<String>, ParseError> {
    if items.is_empty() {
        return Err(error(
            line,
            format!("{keyword} requires at least one argument"),
        ));
    }
    Ok(items)
}

/// Refuses a heredoc (`<<EOF`, `<<-EOF`, `<<"EOF"`) in RUN, COPY or ADD.
fn refuse_heredoc(rest: &str, line: usize) -> Result<(), ParseError> {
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
