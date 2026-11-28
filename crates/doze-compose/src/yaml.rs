//! YAML text into a [`Node`] tree, through the event interface of `yaml-rust2` so that tags and lines survive.
//!
//! Anchors, aliases and merge keys (`<<`) are resolved here. The input is bounded: its size, its depth and the
//! number of nodes after aliases are expanded, so a small hostile file cannot cost much memory.

use std::collections::HashMap;

use yaml_rust2::Event;
use yaml_rust2::parser::{MarkedEventReceiver, Parser, Tag as YamlTag};
use yaml_rust2::scanner::{Marker, TScalarStyle};

use crate::node::{Kind, Node, Scalar, Tag, Val};

/// The largest file this reader takes.
pub(crate) const MAX_BYTES: usize = 8 * 1024 * 1024;
/// The deepest nesting, counting aliases expanded in place.
pub(crate) const MAX_DEPTH: usize = 64;
/// The most nodes a document may have once aliases are expanded.
pub(crate) const MAX_NODES: usize = 400_000;

/// Why a text is not a YAML document this reader takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct YamlError {
    pub(crate) line: u32,
    pub(crate) message: String,
}

/// A value on its way into its parent, with what it weighs.
struct Built {
    node: Node,
    size: usize,
    depth: usize,
    /// A plain (unquoted) scalar: only then can `<<` be a merge key.
    plain: bool,
}

enum Frame {
    Seq {
        items: Vec<Node>,
        anchor: usize,
        tag: Tag,
        line: u32,
        size: usize,
        depth: usize,
    },
    Map(MapFrame),
}

struct MapFrame {
    entries: Vec<(String, Node)>,
    key: Option<(String, bool)>,
    merges: Vec<Node>,
    anchor: usize,
    tag: Tag,
    line: u32,
    size: usize,
    depth: usize,
}

struct Builder {
    file: u16,
    stack: Vec<Frame>,
    anchors: HashMap<usize, (Node, usize, usize)>,
    root: Option<Node>,
    docs: Vec<Node>,
    error: Option<YamlError>,
    total: usize,
}

/// Parses every document of `text`, in order. A text with nothing in it has no documents.
pub(crate) fn parse(text: &str, file: u16) -> Result<Vec<Node>, YamlError> {
    if text.len() > MAX_BYTES {
        let message = format!("the file is {} bytes; the limit is {MAX_BYTES}", text.len());
        return Err(YamlError { line: 0, message });
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut builder = Builder {
        file,
        stack: Vec::new(),
        anchors: HashMap::new(),
        root: None,
        docs: Vec::new(),
        error: None,
        total: 0,
    };
    let mut parser = Parser::new_from_str(text);
    if let Err(e) = parser.load(&mut builder, true) {
        let line = u32::try_from(e.marker().line()).unwrap_or(0);
        return Err(YamlError {
            line,
            message: format!("not valid YAML: {}", e.info()),
        });
    }
    match builder.error {
        Some(e) => Err(e),
        None => Ok(builder.docs),
    }
}

impl MarkedEventReceiver for Builder {
    fn on_event(&mut self, ev: Event, mark: Marker) {
        if self.error.is_some() {
            return;
        }
        let line = u32::try_from(mark.line()).unwrap_or(0);
        match ev {
            Event::Scalar(text, style, anchor, tag) => self.scalar(text, style, anchor, tag, line),
            Event::Alias(id) => self.alias(id, line),
            Event::SequenceStart(anchor, tag) => {
                let tag = custom_tag(tag.as_ref());
                self.open(Frame::Seq {
                    items: Vec::new(),
                    anchor,
                    tag,
                    line,
                    size: 1,
                    depth: 1,
                });
            }
            Event::MappingStart(anchor, tag) => self.open(Frame::Map(MapFrame {
                entries: Vec::new(),
                key: None,
                merges: Vec::new(),
                anchor,
                tag: custom_tag(tag.as_ref()),
                line,
                size: 1,
                depth: 1,
            })),
            Event::SequenceEnd | Event::MappingEnd => self.close(),
            Event::DocumentStart => {
                self.anchors.clear();
                self.stack.clear();
                self.root = None;
            }
            Event::DocumentEnd => {
                if let Some(root) = self.root.take() {
                    self.docs.push(root);
                }
            }
            _ => {}
        }
    }
}

impl Builder {
    fn fail(&mut self, line: u32, message: impl Into<String>) {
        if self.error.is_none() {
            self.error = Some(YamlError {
                line,
                message: message.into(),
            });
        }
    }

    fn scalar(
        &mut self,
        text: String,
        style: TScalarStyle,
        anchor: usize,
        tag: Option<YamlTag>,
        line: u32,
    ) {
        let plain = style == TScalarStyle::Plain;
        let forced_string = tag.as_ref().is_some_and(|t| t.suffix == "str");
        let (kind, rewritten) = if plain && !forced_string {
            resolve_plain(&text)
        } else {
            (Kind::Str, None)
        };
        if kind == Kind::Float && rewritten.is_none() {
            self.fail(
                line,
                format!("{text} is not a number a Compose file can hold"),
            );
            return;
        }
        let text = rewritten.unwrap_or(text);
        let mut node = Node::new(Val::Scalar(Scalar { text, kind }), self.file, line);
        node.tag = custom_tag(tag.as_ref());
        if anchor != 0 {
            self.anchors.insert(anchor, (node.clone(), 1, 1));
        }
        self.push(Built {
            node,
            size: 1,
            depth: 1,
            plain,
        });
    }

    fn alias(&mut self, id: usize, line: u32) {
        let Some((node, size, depth)) = self.anchors.get(&id).cloned() else {
            self.fail(
                line,
                "an alias refers to an anchor that is not defined before it",
            );
            return;
        };
        self.push(Built {
            node,
            size,
            depth,
            plain: false,
        });
    }

    fn open(&mut self, frame: Frame) {
        if self.stack.len() >= MAX_DEPTH {
            let line = match &frame {
                Frame::Seq { line, .. } => *line,
                Frame::Map(m) => m.line,
            };
            self.fail(line, format!("nested more than {MAX_DEPTH} levels deep"));
            return;
        }
        self.stack.push(frame);
    }

    fn close(&mut self) {
        let Some(frame) = self.stack.pop() else {
            return;
        };
        let (node, anchor, size, depth) = match frame {
            Frame::Seq {
                items,
                anchor,
                tag,
                line,
                size,
                depth,
            } => {
                let mut node = Node::new(Val::Seq(items), self.file, line);
                node.tag = tag;
                (node, anchor, size, depth)
            }
            Frame::Map(mut m) => {
                if let Err(message) = apply_merges(&mut m) {
                    self.fail(m.line, message);
                    return;
                }
                let mut node = Node::new(Val::Map(m.entries), self.file, m.line);
                node.tag = m.tag;
                (node, m.anchor, m.size, m.depth)
            }
        };
        if anchor != 0 {
            self.anchors.insert(anchor, (node.clone(), size, depth));
        }
        self.push(Built {
            node,
            size,
            depth,
            plain: false,
        });
    }

    fn push(&mut self, built: Built) {
        self.total = self.total.saturating_add(built.size);
        if self.total > MAX_NODES {
            self.fail(
                built.node.line,
                format!("more than {MAX_NODES} values once aliases are expanded"),
            );
            return;
        }
        if self.stack.len().saturating_add(built.depth) > MAX_DEPTH {
            self.fail(
                built.node.line,
                format!("nested more than {MAX_DEPTH} levels deep"),
            );
            return;
        }
        let line = built.node.line;
        let outcome = match self.stack.last_mut() {
            None => {
                if self.root.is_none() {
                    self.root = Some(built.node);
                }
                Ok(())
            }
            Some(Frame::Seq {
                items, size, depth, ..
            }) => {
                *size = size.saturating_add(built.size);
                *depth = (*depth).max(built.depth.saturating_add(1));
                items.push(built.node);
                Ok(())
            }
            Some(Frame::Map(m)) => push_into_map(m, built),
        };
        if let Err(message) = outcome {
            self.fail(line, message);
        }
    }
}

fn push_into_map(m: &mut MapFrame, built: Built) -> Result<(), String> {
    let Some((key, is_merge)) = m.key.take() else {
        let Val::Scalar(s) = built.node.val else {
            return Err("a mapping key must be a plain value, not a list or a mapping".to_owned());
        };
        if s.kind != Kind::Str {
            // Compose refuses these too ("non-string key"); quoting the key makes it text.
            let shown = if s.kind == Kind::Null {
                "null"
            } else {
                s.text.as_str()
            };
            return Err(format!(
                "the key {shown} is not a string: write it in quotes"
            ));
        }
        let is_merge = built.plain && s.text == "<<";
        m.key = Some((s.text, is_merge));
        return Ok(());
    };
    m.size = m.size.saturating_add(built.size);
    m.depth = m.depth.max(built.depth.saturating_add(1));
    if is_merge {
        m.merges.push(built.node);
        return Ok(());
    }
    if m.entries.iter().any(|(k, _)| *k == key) {
        return Err(format!(
            "the key {key:?} is defined twice in the same mapping"
        ));
    }
    m.entries.push((key, built.node));
    Ok(())
}

/// Folds `<<` values into the mapping: keys written out win, then earlier merged mappings win over later ones.
fn apply_merges(m: &mut MapFrame) -> Result<(), String> {
    for merge in std::mem::take(&mut m.merges) {
        let sources = match merge.val {
            Val::Map(_) => vec![merge],
            Val::Seq(items) => items,
            Val::Scalar(_) => return Err("`<<` needs a mapping or a list of mappings".to_owned()),
        };
        for source in sources {
            let Val::Map(entries) = source.val else {
                return Err("`<<` needs a mapping or a list of mappings".to_owned());
            };
            for (k, v) in entries {
                if !m.entries.iter().any(|(have, _)| *have == k) {
                    m.entries.push((k, v));
                }
            }
        }
    }
    Ok(())
}

fn custom_tag(tag: Option<&YamlTag>) -> Tag {
    match tag {
        Some(t) if t.handle == "!" && t.suffix == "reset" => Tag::Reset,
        Some(t) if t.handle == "!" && t.suffix == "override" => Tag::Override,
        _ => Tag::None,
    }
}

/// How a plain scalar reads: its kind, and its text as Compose will see it.
///
/// Compose decodes YAML into Go values before it looks at them, so a number that lands where text is wanted
/// reads as Go prints it: `1.10` is `1.1`, `0x10` is `16`, `0755` is `493`, `1e3` is `1000`. The text is
/// rewritten here, once, so everything after sees what Compose sees. Strings are untouched.
fn resolve_plain(text: &str) -> (Kind, Option<String>) {
    match text {
        "" | "~" | "null" | "Null" | "NULL" => return (Kind::Null, None),
        "true" | "True" | "TRUE" => return (Kind::Bool, Some("true".to_owned())),
        "false" | "False" | "FALSE" => return (Kind::Bool, Some("false".to_owned())),
        ".inf" | ".Inf" | ".INF" | "+.inf" | "-.inf" | ".nan" | ".NaN" | ".NAN" => {
            return (Kind::Float, None);
        }
        _ => {}
    }
    if let Some(rendered) = crate::stamp::go_time(text) {
        return (Kind::Time, Some(rendered));
    }
    let plain = text.replace('_', "");
    if let Some(value) = crate::units::parse_int(&plain) {
        return (Kind::Int, Some(value.to_string()));
    }
    let digits = plain.strip_prefix('+').unwrap_or(&plain);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        // Too large for 64 bits signed: an unsigned integer if it fits, else a float (below).
        if let Ok(value) = digits.parse::<u64>() {
            return (Kind::Int, Some(value.to_string()));
        }
    }
    let numeric = plain
        .bytes()
        .all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b))
        && plain.bytes().any(|b| b.is_ascii_digit());
    match plain.parse::<f64>() {
        Ok(value) if numeric => (Kind::Float, Some(crate::units::go_float(value))),
        _ => (Kind::Str, None),
    }
}

#[cfg(test)]
#[path = "yaml_tests.rs"]
mod tests;
