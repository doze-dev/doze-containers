//! Merging one document over another, by Compose's rules: mappings merge key by key, lists append without
//! repeating an entry, scalars are replaced, and a table of paths behaves differently (see [`rule`]).

use crate::error::{Error, ErrorKind};
use crate::merge_unique::unique;
use crate::node::{Node, Tag, Val};

/// How the value at a path merges, when it is not the general rule.
enum Rule {
    General,
    /// The later value replaces the earlier one whole (`command`, `entrypoint`, `healthcheck.test`).
    Replace,
    /// A mapping or a list of `KEY=value`: merged by key (`environment`, `labels`, build `args`, ...).
    KeyValue,
    /// A string, a list or a mapping, all read as a list and appended (`dns`, `env_file`, `extra_hosts`, ...).
    Sequence,
    /// `depends_on`: the list form becomes the long form, then the mappings merge.
    DependsOn,
    /// A service's `networks`: the list form becomes a mapping, then the mappings merge.
    Networks,
    /// `logging`: merged, unless the two name different drivers; then the later one replaces.
    Logging,
    /// `build`: a string is a context; then the mappings merge.
    Build,
    /// One ulimit: two mappings merge, anything else is replaced.
    Ulimit,
    /// `ipam.config`: address pools are matched by subnet.
    Ipam,
}

fn rule(path: &[&str]) -> Rule {
    match path {
        ["services", _, "command" | "entrypoint"] | ["services", _, "healthcheck", "test"] => {
            Rule::Replace
        }
        [
            "services",
            _,
            "environment" | "labels" | "annotations" | "sysctls",
        ]
        | [
            "services",
            _,
            "build",
            "args" | "labels" | "additional_contexts",
        ]
        | ["services", _, "deploy", "labels"]
        | ["services", _, "volumes", _, "volume", "labels"]
        | ["networks" | "volumes" | "secrets" | "configs", _, "labels"] => Rule::KeyValue,
        [
            "services",
            _,
            "dns" | "dns_opt" | "dns_search" | "env_file" | "label_file" | "extra_hosts" | "tmpfs",
        ]
        | ["services", _, "build", "extra_hosts"] => Rule::Sequence,
        ["services", _, "depends_on"] => Rule::DependsOn,
        ["services", _, "networks"] => Rule::Networks,
        ["services", _, "logging"] => Rule::Logging,
        ["services", _, "build"] => Rule::Build,
        ["services", _, "ulimits", _] => Rule::Ulimit,
        ["networks", _, "ipam", "config"] => Rule::Ipam,
        _ => Rule::General,
    }
}

/// Merges `over` onto `base` at `path` (the keys from the top of the document).
///
/// A value tagged `!override` replaces the base whole; a key whose value is tagged `!reset` is removed.
pub(crate) fn merge(
    files: &[String],
    base: Node,
    over: Node,
    path: &mut Vec<String>,
) -> Result<Node, Error> {
    if over.tag == Tag::Override {
        return Ok(over);
    }
    let keys: Vec<&str> = path.iter().map(String::as_str).collect();
    match rule(&keys) {
        Rule::General => {}
        Rule::Replace => return Ok(over),
        Rule::KeyValue => return Ok(key_values(&base, &over)),
        Rule::Ipam => return ipam_config(files, base, over, path),
        Rule::Sequence => {
            let merged = append(to_sequence(&base), to_sequence(&over));
            return Ok(Node::sequence(unique(merged, &keys), &over));
        }
        Rule::DependsOn => {
            let (base, over) = (dependencies(base), dependencies(over));
            return merge_general(files, base, over, path);
        }
        Rule::Networks => {
            let (base, over) = (names_to_mapping(base), names_to_mapping(over));
            return merge_general(files, base, over, path);
        }
        Rule::Logging => {
            let drivers = (
                base.get("driver").and_then(Node::text),
                over.get("driver").and_then(Node::text),
            );
            if matches!(drivers, (Some(a), Some(b)) if a != b) {
                return Ok(over);
            }
        }
        Rule::Build => {
            let (base, over) = (build_mapping(base), build_mapping(over));
            return merge_general(files, base, over, path);
        }
        Rule::Ulimit => {
            if base.as_map().is_none() || over.as_map().is_none() {
                return Ok(over);
            }
        }
    }
    merge_general(files, base, over, path)
}

fn merge_general(
    files: &[String],
    base: Node,
    over: Node,
    path: &mut Vec<String>,
) -> Result<Node, Error> {
    if over.is_null() {
        return Ok(base);
    }
    let cannot = |over: &Node, base: &Node| {
        let label = files.get(usize::from(over.file)).map_or("", String::as_str);
        let message = format!(
            "cannot merge {} over {} from an earlier file; write `!override` before the value to replace it",
            over.describe(),
            base.describe()
        );
        Error::new(label, &path.join("."), ErrorKind::Merge, message).at_line(over.line)
    };
    match (&base.val, &over.val) {
        (Val::Map(_), Val::Map(_)) => merge_mappings(files, base, over, path),
        (Val::Seq(_), Val::Seq(_)) => {
            let (Val::Seq(a), Val::Seq(b)) = (base.val, over.val) else {
                return Ok(Node::new(Val::Seq(Vec::new()), over.file, over.line));
            };
            let keys: Vec<&str> = path.iter().map(String::as_str).collect();
            let merged = unique(append(a, b), &keys);
            Ok(Node::new(Val::Seq(merged), over.file, over.line))
        }
        (Val::Map(_) | Val::Seq(_), _) => Err(cannot(&over, &base)),
        _ => Ok(over),
    }
}

fn merge_mappings(
    files: &[String],
    mut base: Node,
    over: Node,
    path: &mut Vec<String>,
) -> Result<Node, Error> {
    let Val::Map(entries) = over.val else {
        return Ok(base);
    };
    for (key, value) in entries {
        if value.tag == Tag::Reset {
            base.remove(&key);
            continue;
        }
        let Some(existing) = base.remove(&key) else {
            base.set(&key, value);
            continue;
        };
        path.push(key);
        let merged = merge(files, existing, value, path);
        let key = path.pop().unwrap_or_default();
        base.set(&key, merged?);
    }
    Ok(base)
}

/// Merges two key-value collections by key. A key the later one tags `!reset` is removed.
fn key_values(base: &Node, over: &Node) -> Node {
    let resets: Vec<&str> = match &over.val {
        Val::Map(entries) => entries
            .iter()
            .filter(|(_, v)| v.tag == Tag::Reset)
            .map(|(k, _)| k.as_str())
            .collect(),
        _ => Vec::new(),
    };
    let key_of = |n: &Node| {
        n.text()
            .map(|t| t.split_once('=').map_or(t, |(k, _)| k).to_owned())
    };
    let mut all = to_sequence(base);
    all.extend(to_sequence(over));
    all.retain(|n| !key_of(n).is_some_and(|k| resets.contains(&k.as_str())));
    Node::sequence(unique(all, &["services", "", "environment"]), over)
}

/// Merges address pools by subnet: a later pool is merged into the earlier pool with the same subnet, and a
/// pool with a new subnet is added. (Compose 5.4 also matches by subnet but loses pools on the way; see NOTES.)
fn ipam_config(
    files: &[String],
    base: Node,
    over: Node,
    path: &mut Vec<String>,
) -> Result<Node, Error> {
    if base.as_seq().is_none() || over.as_seq().is_none() {
        return merge_general(files, base, over, path);
    }
    let like = Node::null(&over);
    let (Val::Seq(mut out), Val::Seq(overrides)) = (base.val, over.val) else {
        return Ok(like);
    };
    let subnet = |n: &Node| n.get("subnet").and_then(Node::text).map(str::to_owned);
    for later in overrides {
        let wanted = subnet(&later);
        match out
            .iter_mut()
            .find(|pool| wanted.is_some() && subnet(pool) == wanted)
        {
            Some(pool) => {
                let earlier = std::mem::replace(pool, Node::null(&later));
                *pool = merge_general(files, earlier, later, path)?;
            }
            None => out.push(later),
        }
    }
    Ok(Node::sequence(out, &like))
}

/// Appends the entries of `over` that `base` does not already have.
fn append(mut base: Vec<Node>, over: Vec<Node>) -> Vec<Node> {
    for node in over {
        if !base.iter().any(|have| have.same(&node)) {
            base.push(node);
        }
    }
    base
}

/// A mapping, a list or a string as a list: `{A: 1, B: }` is `["A=1", "B"]`, and a list value gives one entry
/// per item (`{host: [a, b]}` is `["host=a", "host=b"]`).
fn to_sequence(node: &Node) -> Vec<Node> {
    match &node.val {
        Val::Seq(items) => items.clone(),
        Val::Scalar(_) if node.is_null() => Vec::new(),
        Val::Scalar(_) => vec![node.clone()],
        Val::Map(entries) => {
            let mut out = Vec::new();
            for (key, value) in entries {
                match &value.val {
                    _ if value.is_null() => out.push(Node::string(key.clone(), value)),
                    Val::Seq(items) => {
                        for i in items {
                            let text = format!("{key}={}", i.text().unwrap_or_default());
                            out.push(Node::string(text, i));
                        }
                    }
                    Val::Scalar(s) => out.push(Node::string(format!("{key}={}", s.text), value)),
                    Val::Map(_) => {
                        out.push(Node::string(format!("{key}={}", value.to_json()), value))
                    }
                }
            }
            out
        }
    }
}

/// `depends_on` in the long form: a list of names becomes a mapping with the default condition.
fn dependencies(node: Node) -> Node {
    let Val::Seq(items) = &node.val else {
        return null_as_empty(node);
    };
    let entries = items
        .iter()
        .filter_map(|n| {
            let defaults = vec![
                ("condition".to_owned(), Node::string("service_started", n)),
                ("required".to_owned(), Node::boolean(true, n)),
            ];
            Some((n.text()?.to_owned(), Node::mapping(defaults, n)))
        })
        .collect();
    Node::mapping(entries, &node)
}

/// A list of network names as a mapping of name to nothing.
fn names_to_mapping(node: Node) -> Node {
    let Val::Seq(items) = &node.val else {
        return null_as_empty(node);
    };
    let entries = items
        .iter()
        .filter_map(|n| Some((n.text()?.to_owned(), Node::null(n))))
        .collect();
    Node::mapping(entries, &node)
}

fn build_mapping(node: Node) -> Node {
    match node.text() {
        Some(context) => {
            let entry = ("context".to_owned(), Node::string(context, &node));
            Node::mapping(vec![entry], &node)
        }
        None => null_as_empty(node),
    }
}

fn null_as_empty(node: Node) -> Node {
    if node.is_null() {
        Node::mapping(Vec::new(), &node)
    } else {
        node
    }
}

/// Removes what `!reset` marks and forgets the tags, once nothing is left to merge.
pub(crate) fn strip_tags(node: &mut Node) {
    node.tag = Tag::None;
    match &mut node.val {
        Val::Map(entries) => {
            entries.retain(|(_, v)| v.tag != Tag::Reset);
            entries.iter_mut().for_each(|(_, v)| strip_tags(v));
        }
        Val::Seq(items) => {
            items.retain(|v| v.tag != Tag::Reset);
            items.iter_mut().for_each(strip_tags);
        }
        Val::Scalar(_) => {}
    }
}

#[cfg(test)]
#[path = "merge_tests.rs"]
mod tests;
