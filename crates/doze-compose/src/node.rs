//! The document tree between YAML and the typed model: values with the file and line they came from.

use serde_json::Value;

/// A custom tag Compose gives meaning to when files are merged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tag {
    None,
    /// `!reset`: remove what earlier files said at this key.
    Reset,
    /// `!override`: replace, instead of merging with, what earlier files said at this key.
    Override,
}

/// How a scalar was resolved. The text is kept as written either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Null,
    Bool,
    Int,
    Float,
    /// A timestamp written without quotes; the text is Go's rendering of it.
    Time,
    Str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Scalar {
    pub(crate) text: String,
    pub(crate) kind: Kind,
}

#[derive(Debug, Clone)]
pub(crate) enum Val {
    Scalar(Scalar),
    Seq(Vec<Node>),
    Map(Vec<(String, Node)>),
}

#[derive(Debug, Clone)]
pub(crate) struct Node {
    pub(crate) val: Val,
    pub(crate) tag: Tag,
    /// Index into the loader's list of file labels.
    pub(crate) file: u16,
    /// Line in that file, from 1; 0 when the node was made up by the loader.
    pub(crate) line: u32,
}

impl Node {
    pub(crate) fn new(val: Val, file: u16, line: u32) -> Self {
        Self {
            val,
            tag: Tag::None,
            file,
            line,
        }
    }

    /// A string scalar that takes its origin from `like`.
    pub(crate) fn string(text: impl Into<String>, like: &Node) -> Self {
        let scalar = Scalar {
            text: text.into(),
            kind: Kind::Str,
        };
        Self::new(Val::Scalar(scalar), like.file, like.line)
    }

    pub(crate) fn null(like: &Node) -> Self {
        let scalar = Scalar {
            text: String::new(),
            kind: Kind::Null,
        };
        Self::new(Val::Scalar(scalar), like.file, like.line)
    }

    pub(crate) fn boolean(value: bool, like: &Node) -> Self {
        let scalar = Scalar {
            text: value.to_string(),
            kind: Kind::Bool,
        };
        Self::new(Val::Scalar(scalar), like.file, like.line)
    }

    pub(crate) fn mapping(entries: Vec<(String, Node)>, like: &Node) -> Self {
        Self::new(Val::Map(entries), like.file, like.line)
    }

    pub(crate) fn sequence(items: Vec<Node>, like: &Node) -> Self {
        Self::new(Val::Seq(items), like.file, like.line)
    }

    pub(crate) fn is_null(&self) -> bool {
        matches!(&self.val, Val::Scalar(s) if s.kind == Kind::Null)
    }

    /// The text of a scalar that is not null.
    pub(crate) fn text(&self) -> Option<&str> {
        match &self.val {
            Val::Scalar(s) if s.kind != Kind::Null => Some(&s.text),
            _ => None,
        }
    }

    pub(crate) fn as_map(&self) -> Option<&[(String, Node)]> {
        match &self.val {
            Val::Map(m) => Some(m),
            _ => None,
        }
    }

    pub(crate) fn as_map_mut(&mut self) -> Option<&mut Vec<(String, Node)>> {
        match &mut self.val {
            Val::Map(m) => Some(m),
            _ => None,
        }
    }

    pub(crate) fn as_seq(&self) -> Option<&[Node]> {
        match &self.val {
            Val::Seq(s) => Some(s),
            _ => None,
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<&Node> {
        self.as_map()?
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    pub(crate) fn get_mut(&mut self, key: &str) -> Option<&mut Node> {
        self.as_map_mut()?
            .iter_mut()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    /// Removes and returns the value at `key` of a mapping.
    pub(crate) fn remove(&mut self, key: &str) -> Option<Node> {
        let map = self.as_map_mut()?;
        let at = map.iter().position(|(k, _)| k == key)?;
        Some(map.remove(at).1)
    }

    /// Sets `key` of a mapping, replacing what was there. Does nothing on other nodes.
    pub(crate) fn set(&mut self, key: &str, value: Node) {
        let Some(map) = self.as_map_mut() else { return };
        match map.iter_mut().find(|(k, _)| k == key) {
            Some((_, slot)) => *slot = value,
            None => map.push((key.to_owned(), value)),
        }
    }

    /// What this node is, for an error message.
    pub(crate) fn describe(&self) -> String {
        match &self.val {
            Val::Map(_) => "a mapping".to_owned(),
            Val::Seq(_) => "a list".to_owned(),
            Val::Scalar(s) => match s.kind {
                Kind::Null => "nothing".to_owned(),
                Kind::Bool => format!("the boolean {}", s.text),
                Kind::Int | Kind::Float => format!("the number {}", s.text),
                Kind::Time => format!("the timestamp {}", s.text),
                Kind::Str => format!("the string {:?}", clip(&s.text)),
            },
        }
    }

    /// Whether two nodes say the same thing, wherever they came from.
    pub(crate) fn same(&self, other: &Node) -> bool {
        match (&self.val, &other.val) {
            (Val::Scalar(a), Val::Scalar(b)) => a == b,
            (Val::Seq(a), Val::Seq(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.same(y))
            }
            (Val::Map(a), Val::Map(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(k, x)| other.get(k).is_some_and(|y| x.same(y)))
            }
            _ => false,
        }
    }

    /// The node as JSON, for the parts of the model that are kept but not typed.
    pub(crate) fn to_json(&self) -> Value {
        match &self.val {
            Val::Map(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), v.to_json())).collect()),
            Val::Seq(s) => Value::Array(s.iter().map(Node::to_json).collect()),
            Val::Scalar(s) => scalar_json(s),
        }
    }
}

fn scalar_json(s: &Scalar) -> Value {
    match s.kind {
        Kind::Null => Value::Null,
        Kind::Bool => Value::Bool(s.text.eq_ignore_ascii_case("true")),
        Kind::Int => crate::units::parse_int(&s.text)
            .map_or_else(|| Value::String(s.text.clone()), Value::from),
        Kind::Float => s
            .text
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map_or_else(|| Value::String(s.text.clone()), Value::Number),
        Kind::Str | Kind::Time => Value::String(s.text.clone()),
    }
}

/// At most 60 characters of `s`, for an error message.
pub(crate) fn clip(s: &str) -> String {
    if s.chars().count() <= 60 {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(57).collect();
    out.push_str("...");
    out
}
