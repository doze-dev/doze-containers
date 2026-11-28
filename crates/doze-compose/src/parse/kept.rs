//! Service keys of the specification that the model keeps as written, without a type of their own.
//!
//! They are kept as JSON in `Service::other`, but not blindly: each is checked for the shape Compose's schema
//! asks for, so that a file Compose refuses for one of them is refused here too. What is inside the mappings
//! and lists (the fields of `blkio_config`, of a hook, of a GPU request) is only checked as far as noted.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::error::{Error, WarningKind};
use crate::node::{Kind, Node, Val};

use super::{Cx, Obj, child, item};

/// What a kept key must look like.
enum Rule {
    /// `true`, `false`, or a string that says so.
    Flag,
    /// `true` or `false` only.
    FlagOnly,
    /// A string.
    Text,
    /// One of these strings.
    OneOf(&'static [&'static str]),
    /// A whole number that is not negative, or a string of one; at most the given value when there is one.
    Count(Option<i64>),
    /// A number, or a string of one.
    Number,
    /// A whole number, or a string of one.
    Whole,
    /// A mapping. When keys are listed, any other key is reported as unknown.
    Map(&'static [&'static str]),
    /// A list of strings.
    Strings,
    /// A list of strings or numbers.
    Scalars,
    /// A list of hooks: mappings with a `command`.
    Hooks,
    /// `all`, or a list of device requests (mappings).
    Gpus,
    /// A mapping with a `type`.
    Provider,
    /// A list of model names, or a mapping of model name to settings.
    Models,
}

const BLKIO: &[&str] = &[
    "weight",
    "weight_device",
    "device_read_bps",
    "device_read_iops",
    "device_write_bps",
    "device_write_iops",
];

const RULES: &[(&str, Rule)] = &[
    ("attach", Rule::Flag),
    ("blkio_config", Rule::Map(BLKIO)),
    ("cgroup", Rule::OneOf(&["host", "private"])),
    ("cgroup_parent", Rule::Text),
    ("cpu_count", Rule::Count(None)),
    ("cpu_percent", Rule::Count(Some(100))),
    ("cpu_period", Rule::Number),
    ("cpu_quota", Rule::Number),
    ("cpu_rt_period", Rule::Number),
    ("cpu_rt_runtime", Rule::Number),
    ("cpu_shares", Rule::Number),
    ("cpuset", Rule::Text),
    (
        "credential_spec",
        Rule::Map(&["config", "file", "registry"]),
    ),
    ("device_cgroup_rules", Rule::Strings),
    ("external_links", Rule::Strings),
    ("gpus", Rule::Gpus),
    ("group_add", Rule::Scalars),
    ("isolation", Rule::Text),
    ("mac_address", Rule::Text),
    ("mem_swappiness", Rule::Whole),
    ("models", Rule::Models),
    ("oom_kill_disable", Rule::Flag),
    ("pids_limit", Rule::Number),
    ("post_start", Rule::Hooks),
    ("pre_stop", Rule::Hooks),
    ("provider", Rule::Provider),
    ("runtime", Rule::Text),
    ("storage_opt", Rule::Map(&[])),
    ("use_api_socket", Rule::FlagOnly),
    ("userns_mode", Rule::Text),
    ("uts", Rule::Text),
];

/// Checks and keeps every kept key that the service has.
pub(super) fn keep(
    cx: &mut Cx<'_>,
    o: &mut Obj<'_>,
    into: &mut BTreeMap<String, Value>,
) -> Result<(), Error> {
    for (key, rule) in RULES {
        let Some((node, path)) = o.get(key) else {
            continue;
        };
        check(cx, node, &path, rule)?;
        into.insert((*key).to_owned(), node.to_json());
    }
    Ok(())
}

fn kind_of(node: &Node) -> Option<Kind> {
    match &node.val {
        Val::Scalar(s) => Some(s.kind),
        _ => None,
    }
}

fn check(cx: &Cx<'_>, node: &Node, path: &str, rule: &Rule) -> Result<(), Error> {
    let kind = kind_of(node);
    let text = node.text().unwrap_or_default();
    let is_text = kind == Some(Kind::Str);
    // What was expected, whether the type is right, and whether the value is.
    let (what, right_type, right_value) = match rule {
        Rule::Flag => return cx.boolean(node, path).map(|_| ()),
        Rule::FlagOnly => ("true or false", kind == Some(Kind::Bool), true),
        Rule::Text => ("a string", is_text, true),
        Rule::OneOf(allowed) => ("one of the allowed words", is_text, allowed.contains(&text)),
        Rule::Count(most) => {
            let count = cx.uint(node, path)?;
            let fits = most.is_none_or(|most| i64::try_from(count).is_ok_and(|c| c <= most));
            ("a number in range", true, fits)
        }
        Rule::Number => return cx.float(node, path).map(|_| ()),
        Rule::Whole => return cx.int(node, path).map(|_| ()),
        Rule::Map(known) => return mapping(cx, node, path, known),
        Rule::Strings => return cx.strings(node, path).map(|_| ()),
        Rule::Scalars => return cx.scalars(node, path).map(|_| ()),
        Rule::Hooks => return hooks(cx, node, path),
        Rule::Gpus => {
            let requests = node
                .as_seq()
                .is_some_and(|l| l.iter().all(|n| n.as_map().is_some()));
            (
                "`all` or a list of device requests",
                is_text || requests,
                text == "all" || requests,
            )
        }
        Rule::Provider => {
            let typed = node
                .get("type")
                .is_some_and(|t| kind_of(t) == Some(Kind::Str));
            ("a mapping with a `type`", node.as_map().is_some(), typed)
        }
        Rule::Models => return models(cx, node, path),
    };
    if !right_type {
        return Err(cx.expected(node, path, what));
    }
    if !right_value {
        return Err(cx.invalid(
            node,
            path,
            format!("expected {what}, found {}", node.describe()),
        ));
    }
    Ok(())
}

fn mapping(cx: &Cx<'_>, node: &Node, path: &str, known: &[&str]) -> Result<(), Error> {
    for (key, value) in cx.map(node, path)? {
        if !known.is_empty() && !known.contains(&key.as_str()) && !key.starts_with("x-") {
            cx.warn(value, path, WarningKind::UnknownKey(key.clone()));
        }
        if key == "weight" {
            cx.uint(value, &child(path, key))?;
        }
    }
    Ok(())
}

fn hooks(cx: &Cx<'_>, node: &Node, path: &str) -> Result<(), Error> {
    for (i, hook) in cx.seq(node, path)?.iter().enumerate() {
        let at = item(path, i);
        cx.map(hook, &at)?;
        if hook.get("command").is_none() {
            return Err(cx.invalid(hook, &at, "a hook needs a `command`"));
        }
    }
    Ok(())
}

fn models(cx: &Cx<'_>, node: &Node, path: &str) -> Result<(), Error> {
    if node.as_seq().is_some() {
        return cx.strings(node, path).map(|_| ());
    }
    for (name, settings) in cx.map(node, path)? {
        if !settings.is_null() {
            cx.map(settings, &child(path, name))?;
        }
    }
    Ok(())
}

/// The names of the models a service uses, from either form of its `models` key.
pub(crate) fn model_names(models: &Value) -> Vec<String> {
    match models {
        Value::Array(items) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        Value::Object(map) => map.keys().cloned().collect(),
        _ => Vec::new(),
    }
}
