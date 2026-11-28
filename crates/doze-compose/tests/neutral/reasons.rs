//! Why a file was refused, and what was warned about, brought to one small vocabulary for both sides.

use doze_compose::{Error, ErrorKind, Warning, WarningKind};

/// The kind of reason a Compose file is refused for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    /// Not YAML, a key written twice, or a key that is not a string.
    Yaml,
    /// A value of the wrong type: a number where a string is wanted, a list where a mapping is wanted.
    Type,
    /// A value of the right type that says something invalid, is missing, or clashes with another.
    Value,
    /// A key that is not known.
    UnknownKey,
    /// A malformed `${...}`, or a required variable that is not set.
    Interpolation,
    /// A reference to a service, network, volume, secret, config or model that is not defined.
    Undefined,
    /// A loop in `depends_on`, `extends` or `include`.
    Cycle,
    /// A file that is not there or cannot be read as what it should be.
    File,
    /// No usable project name.
    ProjectName,
    /// Nothing in the project.
    Empty,
}

/// A reason and, when the message names one, the path it is about.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub(crate) reason: Reason,
    pub(crate) path: Option<String>,
    /// Compose's message does not tell a wrong type from a wrong value (its schema says "must be a string"
    /// for a number out of range too), so either is taken as the same reason.
    pub(crate) type_or_value: bool,
}

/// Compose writes a path as `services.web.ports.0`, `services[web].ports[0]`, `services.web.ports.[0]` or
/// `services.web.ports.[]`; this crate writes `services.web.ports[0]`. An unknown index becomes `[*]`.
fn normal_path(path: &str) -> String {
    let mut out = String::new();
    let flat = path
        .replace(".[", "[")
        .replace("[]", "[*]")
        .replace('[', ".")
        .replace(']', "");
    for part in flat.split('.').filter(|part| !part.is_empty()) {
        if part == "*" || part.bytes().all(|b| b.is_ascii_digit()) {
            out.push_str(&format!("[{part}]"));
        } else {
            if !out.is_empty() {
                out.push('.');
            }
            out.push_str(part);
        }
    }
    out
}

/// The first word-like run after `marker` in `text`, read as a path.
fn path_after(text: &str, marker: &str) -> Option<String> {
    let rest = text.split_once(marker)?.1;
    let end = rest.find([' ', ':', '\'']).unwrap_or(rest.len());
    let path = rest.get(..end)?.trim_end_matches('.');
    (!path.is_empty()).then(|| normal_path(path))
}

/// Where in Compose's message the path is, when it names one.
#[derive(Clone, Copy)]
enum Place {
    Nowhere,
    /// After these words.
    After(&'static str),
    /// The first word of the message.
    First,
}

/// Messages recognised by words they contain, in the order they are tried.
const RULES: &[(&[&str], Reason, Place)] = &[
    (
        &["additional properties"],
        Reason::UnknownKey,
        Place::Nowhere,
    ),
    (
        &["invalid interpolation format for"],
        Reason::Interpolation,
        Place::After("invalid interpolation format for "),
    ),
    (
        &["required variable"],
        Reason::Interpolation,
        Place::After("error while interpolating "),
    ),
    (
        &["failed to cast to expected type"],
        Reason::Value,
        Place::After("error while interpolating "),
    ),
    (&["undefined"], Reason::Undefined, Place::Nowhere),
    (&["cycle detected"], Reason::Cycle, Place::Nowhere),
    (&["Circular reference"], Reason::Cycle, Place::Nowhere),
    (
        &["cannot extend service", "not found"],
        Reason::Undefined,
        Place::Nowhere,
    ),
    (&["extends.", "is required"], Reason::Type, Place::Nowhere),
    (&["failed to read", "line "], Reason::Value, Place::Nowhere),
    (&["contains whitespaces"], Reason::Value, Place::Nowhere),
    (&["no such file or directory"], Reason::File, Place::Nowhere),
    (&["not found"], Reason::File, Place::Nowhere),
    (&["project name"], Reason::ProjectName, Place::Nowhere),
    (&["empty compose file"], Reason::Empty, Place::Nowhere),
    (&["non-string key"], Reason::Yaml, Place::Nowhere),
    (&["mapping key"], Reason::Yaml, Place::Nowhere),
    (
        &["decoding failed", "expected type"],
        Reason::Type,
        Place::After("error(s):  '"),
    ),
    (
        &["decoding failed", "unexpected value type"],
        Reason::Type,
        Place::After("error(s):  '"),
    ),
    (
        &["decoding failed"],
        Reason::Value,
        Place::After("error(s):  '"),
    ),
    // Messages of the schema that are about what a value says, not about its type.
    (&["greater than"], Reason::Value, Place::First),
    (&["value must be"], Reason::Value, Place::First),
    (&["does not match pattern"], Reason::Value, Place::First),
    (&["missing property"], Reason::Value, Place::First),
    (&["are equal"], Reason::Value, Place::First),
    (&[" must be a "], Reason::Type, Place::First),
    (&["cannot construct"], Reason::Type, Place::Nowhere),
    (&["yaml:"], Reason::Yaml, Place::Nowhere),
    (&["unexpected type"], Reason::Type, Place::First),
    (&["invalid type"], Reason::Type, Place::First),
    (
        &["panic: interface conversion"],
        Reason::Type,
        Place::Nowhere,
    ),
    (&["`include` must be a list"], Reason::Type, Place::Nowhere),
];

/// What Compose's error message says, in this vocabulary. A message no rule knows is about a value.
pub(crate) fn theirs(message: &str) -> Refusal {
    let text = message.replace('\n', " ");
    let text = text
        .split_once("validating /proj/compose.yaml: ")
        .map_or(text.as_str(), |(_, rest)| rest);
    let type_or_value =
        text.contains("oom_score_adj must be") || text.contains("cpu_percent must be");
    let first = text.split(' ').next().unwrap_or("").trim_end_matches(':');
    let leading = (first.contains('.') || ["services", "name", "version"].contains(&first))
        .then(|| normal_path(first));
    let rule = RULES
        .iter()
        .find(|(needles, _, _)| needles.iter().all(|needle| text.contains(needle)));
    let Some((_, reason, place)) = rule else {
        return Refusal {
            reason: Reason::Value,
            path: leading,
            type_or_value,
        };
    };
    let path = match place {
        Place::Nowhere => None,
        Place::After(marker) => path_after(text, marker),
        Place::First => leading,
    };
    Refusal {
        reason: *reason,
        path,
        type_or_value,
    }
}

/// What this crate's error says, in the same vocabulary.
pub(crate) fn ours(error: &Error) -> Refusal {
    let reason = match error.kind {
        ErrorKind::Yaml => Reason::Yaml,
        ErrorKind::Shape if error.message == "empty compose file" => Reason::Empty,
        ErrorKind::Shape | ErrorKind::Merge => Reason::Type,
        ErrorKind::Value => Reason::Value,
        ErrorKind::Interpolation => Reason::Interpolation,
        ErrorKind::File => Reason::File,
        ErrorKind::Reference => Reason::Undefined,
        ErrorKind::Cycle => Reason::Cycle,
        ErrorKind::ProjectName => Reason::ProjectName,
    };
    let path = (!error.path.is_empty()).then(|| error.path.clone());
    Refusal {
        reason,
        path,
        type_or_value: false,
    }
}

/// Whether two paths name the same place. `[*]` stands for any index; and one side may be less exact than the
/// other, naming a parent of the place (`ports` for `ports[0]`) or leaving the front off (`healthcheck.test`).
pub(crate) fn same_path(theirs: &str, ours: &str) -> bool {
    let parts = |path: &str| -> Vec<String> {
        path.replace('[', ".[")
            .split('.')
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let (a, b) = (parts(theirs), parts(ours));
    let same = |x: &[String], y: &[String]| {
        x.len() == y.len()
            && x.iter()
                .zip(y)
                .all(|(p, q)| p == q || p == "[*]" || q == "[*]")
    };
    let (short, long) = if a.len() <= b.len() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    let n = short.len();
    same(short, long.get(..n).unwrap_or_default())
        || same(short, long.get(long.len() - n..).unwrap_or_default())
}

/// What a warning is about, without its wording.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum About {
    /// A variable that is not set and was read as empty.
    Unset(String),
    /// The `version` key.
    ObsoleteVersion,
    /// A word like `yes` or `on` read as a boolean.
    LegacyBoolean(String),
    /// Something deprecated; the text names it.
    Deprecated(String),
    /// Anything else Compose warns about; the text is its message.
    Other(String),
}

/// What Compose warned about.
pub(crate) fn their_warnings(messages: &[String]) -> Vec<About> {
    let mut out: Vec<About> = messages
        .iter()
        .map(|message| {
            if let Some(rest) = message.strip_prefix("The \"")
                && let Some((name, _)) = rest.split_once("\" variable is not set")
            {
                About::Unset(name.to_owned())
            } else if message.contains("`version` is obsolete") {
                About::ObsoleteVersion
            } else if let Some((word, _)) =
                message.split_once(" for boolean is not supported by YAML 1.2")
            {
                About::LegacyBoolean(word.trim_matches('"').to_owned())
            } else if message.contains("external.name is deprecated") {
                About::Deprecated("external.name".to_owned())
            } else {
                About::Other(message.clone())
            }
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// What this crate warned about, of the things Compose warns about too. Unknown keys, ignored options and
/// dropped values have no counterpart there (Compose refuses the first and is silent on the others).
pub(crate) fn our_warnings(warnings: &[Warning]) -> Vec<About> {
    let mut out: Vec<About> = warnings
        .iter()
        .filter_map(|warning| match &warning.kind {
            WarningKind::UnsetVariable(name) => Some(About::Unset(name.clone())),
            WarningKind::ObsoleteVersion => Some(About::ObsoleteVersion),
            WarningKind::LegacyBoolean(word) => Some(About::LegacyBoolean(word.clone())),
            WarningKind::Deprecated(what) => Some(About::Deprecated(what.clone())),
            _ => None,
        })
        .collect();
    out.sort();
    out.dedup();
    out
}
