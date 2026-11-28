//! From the merged document tree to the typed model. Every reader takes the node and its path, so an error
//! can say where it is and what was expected; every mapping reports the keys nobody read.

mod build;
mod deploy;
mod kept;
mod mounts;
mod obj;
mod service;
mod service_parts;
mod top;

use std::cell::RefCell;
use std::collections::BTreeMap;

use crate::error::{Error, ErrorKind, Warning, WarningKind};
use crate::node::{Kind, Node, Val};
use crate::period::{Period, parse_duration};
use crate::units::{ByteSize, parse_int};

pub(crate) use kept::model_names;
pub(crate) use obj::Obj;
pub(crate) use top::project;

/// What the readers share: the file labels for messages, the project name, and the warnings so far.
#[derive(Debug)]
pub(crate) struct Cx<'a> {
    pub(crate) files: &'a [String],
    pub(crate) project: &'a str,
    pub(crate) warnings: RefCell<Vec<Warning>>,
}

/// How a size may be written at one place in the file.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Sized {
    /// A number or a string. A fraction, an exponent or a date is accepted and dropped.
    Number,
    /// A whole number or a string. A whole number written as a float (`2.0`, `1e3`) is accepted and dropped.
    Whole,
    /// A string only.
    Text,
}

/// `path.key`, or just `key` at the top.
pub(crate) fn child(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

/// `path[index]`.
pub(crate) fn item(path: &str, index: usize) -> String {
    format!("{path}[{index}]")
}

impl Cx<'_> {
    pub(crate) fn label(&self, node: &Node) -> &str {
        self.files
            .get(usize::from(node.file))
            .map_or("", String::as_str)
    }

    /// "expected X, found Y".
    pub(crate) fn expected(&self, node: &Node, path: &str, what: &str) -> Error {
        let message = format!("expected {what}, found {}", node.describe());
        Error::new(self.label(node), path, ErrorKind::Shape, message).at_line(node.line)
    }

    pub(crate) fn invalid(&self, node: &Node, path: &str, message: impl Into<String>) -> Error {
        Error::new(self.label(node), path, ErrorKind::Value, message).at_line(node.line)
    }

    pub(crate) fn warn(&self, node: &Node, path: &str, kind: WarningKind) {
        let file = self.label(node).to_owned();
        self.warnings.borrow_mut().push(Warning {
            file,
            path: path.to_owned(),
            kind,
        });
    }

    /// A string. A number or a boolean is not one: Compose's schema refuses `user: 1000`.
    pub(crate) fn text(&self, node: &Node, path: &str) -> Result<String, Error> {
        match &node.val {
            Val::Scalar(s) if s.kind == Kind::Str => Ok(s.text.clone()),
            _ => Err(self.expected(node, path, "a string")),
        }
    }

    /// Any scalar but null, as text, where Compose takes a string, a number or a boolean alike
    /// (environment values, labels). A number reads as Go prints it; the YAML layer saw to that.
    pub(crate) fn scalar(&self, node: &Node, path: &str) -> Result<String, Error> {
        node.text()
            .map(str::to_owned)
            .ok_or_else(|| self.expected(node, path, "a string"))
    }

    /// A string or a number, not a boolean (driver options, logging options). Nothing reads as empty.
    pub(crate) fn option_value(&self, node: &Node, path: &str) -> Result<String, Error> {
        match &node.val {
            Val::Scalar(s) if s.kind != Kind::Bool => Ok(s.text.clone()),
            _ => Err(self.expected(node, path, "a string or a number")),
        }
    }

    /// The text of a scalar of one of the given kinds.
    fn of_kinds<'n>(node: &'n Node, kinds: &[Kind]) -> Option<&'n str> {
        match &node.val {
            Val::Scalar(s) if kinds.contains(&s.kind) => Some(&s.text),
            _ => None,
        }
    }

    /// The error for a value that could not be read as `what`: a wrong type when its kind is none of
    /// `kinds`, else a right type that says something invalid.
    pub(crate) fn unreadable(&self, node: &Node, path: &str, kinds: &[Kind], what: &str) -> Error {
        let mut error = self.expected(node, path, what);
        if Self::of_kinds(node, kinds).is_some() {
            error.kind = ErrorKind::Value;
        }
        error
    }

    /// `true` or `false`, or a string that says so: `true`, `yes`, `y`, `on` and their opposites, in any
    /// case. The words other than `true` and `false` are warned about, as Compose does.
    pub(crate) fn boolean(&self, node: &Node, path: &str) -> Result<bool, Error> {
        let kinds = [Kind::Bool, Kind::Str];
        let text = Self::of_kinds(node, &kinds).map(str::to_ascii_lowercase);
        let value = match text.as_deref() {
            Some("true" | "yes" | "y" | "on") => true,
            Some("false" | "no" | "n" | "off") => false,
            _ => return Err(self.unreadable(node, path, &kinds, "true or false")),
        };
        if !matches!(text.as_deref(), Some("true" | "false")) {
            let word = node.text().unwrap_or_default().to_owned();
            self.warn(node, path, WarningKind::LegacyBoolean(word));
        }
        Ok(value)
    }

    pub(crate) fn int(&self, node: &Node, path: &str) -> Result<i64, Error> {
        let kinds = [Kind::Int, Kind::Str];
        Self::of_kinds(node, &kinds)
            .and_then(|t| parse_int(t.trim()))
            .ok_or_else(|| self.unreadable(node, path, &kinds, "a whole number"))
    }

    pub(crate) fn uint(&self, node: &Node, path: &str) -> Result<u64, Error> {
        let kinds = [Kind::Int, Kind::Str];
        let what = "a whole number that is not negative";
        Self::of_kinds(node, &kinds)
            .and_then(|t| parse_int(t.trim()))
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(|| self.unreadable(node, path, &kinds, what))
    }

    /// Permission bits: a number (`0440` in YAML is octal), or a string read the same way (`"0440"`).
    pub(crate) fn mode(&self, node: &Node, path: &str) -> Result<u32, Error> {
        let kinds = [Kind::Int, Kind::Str];
        Self::of_kinds(node, &kinds)
            .and_then(|t| parse_int(t.trim()))
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| self.unreadable(node, path, &kinds, "file permission bits such as 0440"))
    }

    pub(crate) fn float(&self, node: &Node, path: &str) -> Result<f64, Error> {
        let kinds = [Kind::Int, Kind::Float, Kind::Str];
        Self::of_kinds(node, &kinds)
            .and_then(|t| t.trim().parse::<f64>().ok())
            .filter(|f| f.is_finite())
            .ok_or_else(|| self.unreadable(node, path, &kinds, "a number"))
    }

    /// A duration, always written as a string: Compose refuses a bare number.
    pub(crate) fn duration(&self, node: &Node, path: &str) -> Result<Period, Error> {
        let what = "a duration such as 30s or 1m30s";
        Self::of_kinds(node, &[Kind::Str])
            .and_then(parse_duration)
            .ok_or_else(|| self.unreadable(node, path, &[Kind::Str, Kind::Time], what))
    }

    /// A size. `None` means Compose accepts the value and then drops it; the caller warns.
    pub(crate) fn size(
        &self,
        node: &Node,
        path: &str,
        how: Sized,
    ) -> Result<Option<ByteSize>, Error> {
        let Val::Scalar(scalar) = &node.val else {
            return Err(self.expected(node, path, "a size such as 512m"));
        };
        let whole = scalar.text.parse::<f64>().is_ok_and(|f| f.fract() == 0.0);
        match (scalar.kind, how) {
            (Kind::Str, _) | (Kind::Int, Sized::Number | Sized::Whole) => {}
            (Kind::Float | Kind::Time, Sized::Number) => return Ok(None),
            (Kind::Float, Sized::Whole) if whole => return Ok(None),
            (_, Sized::Text) => {
                return Err(self.expected(node, path, "a size as a string, such as \"512m\""));
            }
            _ => return Err(self.expected(node, path, "a size such as 512m")),
        }
        let size = scalar.text.parse::<ByteSize>();
        size.map(Some)
            .map_err(|e| self.invalid(node, path, e.to_string()))
    }

    pub(crate) fn map<'n>(
        &self,
        node: &'n Node,
        path: &str,
    ) -> Result<&'n [(String, Node)], Error> {
        node.as_map()
            .ok_or_else(|| self.expected(node, path, "a mapping"))
    }

    pub(crate) fn seq<'n>(&self, node: &'n Node, path: &str) -> Result<&'n [Node], Error> {
        node.as_seq()
            .ok_or_else(|| self.expected(node, path, "a list"))
    }

    /// A list of scalars, as their texts.
    pub(crate) fn strings(&self, node: &Node, path: &str) -> Result<Vec<String>, Error> {
        let items = self.seq(node, path)?;
        items
            .iter()
            .enumerate()
            .map(|(i, n)| self.text(n, &item(path, i)))
            .collect()
    }

    /// A list of strings or numbers, as text (`expose`).
    pub(crate) fn scalars(&self, node: &Node, path: &str) -> Result<Vec<String>, Error> {
        let items = self.seq(node, path)?;
        let one = |(i, n): (usize, &Node)| {
            let at = item(path, i);
            let text = Self::of_kinds(n, &[Kind::Int, Kind::Float, Kind::Str]);
            text.map(str::to_owned)
                .ok_or_else(|| self.unreadable(n, &at, &[Kind::Time], "a string or a number"))
        };
        items.iter().enumerate().map(one).collect()
    }

    /// One string or a list of them.
    pub(crate) fn string_or_strings(&self, node: &Node, path: &str) -> Result<Vec<String>, Error> {
        match &node.val {
            Val::Scalar(s) if s.kind == Kind::Str => Ok(vec![s.text.clone()]),
            Val::Seq(_) => self.strings(node, path),
            _ => Err(self.expected(node, path, "a string or a list of strings")),
        }
    }

    /// A mapping of names to scalars, or a list of `NAME=value` and bare `NAME`. A missing value is `None`.
    pub(crate) fn key_values(
        &self,
        node: &Node,
        path: &str,
    ) -> Result<BTreeMap<String, Option<String>>, Error> {
        let mut out = BTreeMap::new();
        match &node.val {
            Val::Map(entries) => {
                for (k, v) in entries {
                    let value = if v.is_null() {
                        None
                    } else {
                        Some(self.scalar(v, &child(path, k))?)
                    };
                    out.insert(k.clone(), value);
                }
            }
            Val::Seq(items) => {
                for (i, n) in items.iter().enumerate() {
                    let text = self.text(n, &item(path, i))?;
                    match text.split_once('=') {
                        Some((k, v)) => out.insert(k.to_owned(), Some(v.to_owned())),
                        None => out.insert(text, None),
                    };
                }
            }
            Val::Scalar(_) => {
                return Err(self.expected(node, path, "a mapping or a list of NAME=value"));
            }
        }
        Ok(out)
    }

    /// A mapping of option names to strings or numbers (not booleans); nothing reads as an empty string.
    pub(crate) fn options(
        &self,
        node: &Node,
        path: &str,
    ) -> Result<BTreeMap<String, String>, Error> {
        let mut out = BTreeMap::new();
        for (k, v) in self.map(node, path)? {
            out.insert(k.clone(), self.option_value(v, &child(path, k))?);
        }
        Ok(out)
    }

    /// Like [`Cx::key_values`], with a missing value read as an empty string (labels).
    pub(crate) fn string_map(
        &self,
        node: &Node,
        path: &str,
    ) -> Result<BTreeMap<String, String>, Error> {
        let pairs = self.key_values(node, path)?;
        Ok(pairs
            .into_iter()
            .map(|(k, v)| (k, v.unwrap_or_default()))
            .collect())
    }
}
