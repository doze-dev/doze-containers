//! `include`: other Compose projects loaded on their own terms (their directory, their `.env`) and added in.

use std::collections::BTreeMap;

use crate::dotenv::parse_dotenv;
use crate::error::{Error, ErrorKind};
use crate::merge::merge;
use crate::node::{Node, Val};
use crate::parse::{child, item};
use crate::paths::{parent, resolve_path};

use super::{Loader, Scope, tree_paths};

/// The sections an included project contributes.
const SECTIONS: [&str; 5] = ["services", "volumes", "networks", "secrets", "configs"];

/// One entry of `include`, with its paths made absolute.
struct Include {
    paths: Vec<String>,
    project_directory: String,
    env_files: Vec<String>,
}

/// Loads every `include` of `doc` and adds what they define to it. The key itself is removed.
pub(super) fn apply(loader: &mut Loader<'_>, doc: &mut Node, scope: &Scope) -> Result<(), Error> {
    let Some(node) = doc.remove("include") else {
        return Ok(());
    };
    if node.is_null() {
        return Ok(());
    }
    let Val::Seq(entries) = &node.val else {
        let message = format!("expected a list of files, found {}", node.describe());
        return Err(loader.error(&node, "include", ErrorKind::Shape, message));
    };
    for (i, entry) in entries.iter().enumerate() {
        let path = item("include", i);
        let include = read_entry(loader, entry, &path, scope)?;
        let first = include.paths.first().cloned().unwrap_or_default();
        if scope.including.contains(&first) {
            let mut chain = scope.including.clone();
            chain.push(first);
            let message = format!("`include` goes in a circle: {}", chain.join(" -> "));
            return Err(loader.error(entry, &path, ErrorKind::Reference, message));
        }
        let env = include_env(loader, &include, entry, &path, scope)?;
        let mut docs = Vec::new();
        for file in &include.paths {
            docs.extend(loader.read(file, entry, &path)?);
        }
        let mut including = scope.including.clone();
        including.push(first);
        let inner = Scope {
            dir: include.project_directory.clone(),
            env,
            including,
        };
        let mut model = loader.model(docs, &inner)?;
        tree_paths::resolve(&mut model, &inner.dir, loader.home.as_deref());
        import(loader, model, doc)?;
    }
    Ok(())
}

fn read_entry(
    loader: &Loader<'_>,
    entry: &Node,
    path: &str,
    scope: &Scope,
) -> Result<Include, Error> {
    let home = loader.home.as_deref();
    let absolute = |p: &str| resolve_path(&scope.dir, p, home);
    let list = |node: &Node, at: &str| -> Result<Vec<String>, Error> {
        let bad = |n: &Node| {
            let message = format!(
                "expected a file path or a list of them, found {}",
                n.describe()
            );
            loader.error(n, at, ErrorKind::Shape, message)
        };
        match &node.val {
            Val::Seq(items) => items
                .iter()
                .map(|n| n.text().map(absolute).ok_or_else(|| bad(n)))
                .collect(),
            _ => Ok(vec![node.text().map(absolute).ok_or_else(|| bad(node))?]),
        }
    };
    if entry.as_map().is_none() {
        let paths = list(entry, path)?;
        let project_directory = parent(paths.first().map_or("", String::as_str));
        return Ok(Include {
            paths,
            project_directory,
            env_files: Vec::new(),
        });
    }
    let paths = match entry.get("path").filter(|n| !n.is_null()) {
        Some(node) => list(node, &child(path, "path"))?,
        None => Vec::new(),
    };
    let Some(first) = paths.first() else {
        return Err(loader.error(entry, path, ErrorKind::Shape, "an include needs a `path`"));
    };
    let project_directory = match entry.get("project_directory").and_then(Node::text) {
        Some(dir) => absolute(dir),
        None => parent(first),
    };
    let env_files = match entry.get("env_file").filter(|n| !n.is_null()) {
        Some(node) => list(node, &child(path, "env_file"))?,
        None => Vec::new(),
    };
    Ok(Include {
        paths,
        project_directory,
        env_files,
    })
}

/// The environment of an included project: the including one, plus what its own `.env` (or the `env_file`
/// the include names) adds. What is already set stays.
fn include_env(
    loader: &Loader<'_>,
    include: &Include,
    entry: &Node,
    path: &str,
    scope: &Scope,
) -> Result<BTreeMap<String, String>, Error> {
    let mut env = scope.env.clone();
    let mut texts: Vec<(String, String)> = Vec::new();
    if include.env_files.is_empty() {
        let default = format!("{}/.env", include.project_directory.trim_end_matches('/'));
        if let Some(bytes) = loader.files.read(&default) {
            texts.push((default, String::from_utf8_lossy(&bytes).into_owned()));
        }
    }
    for file in &include.env_files {
        let Some(bytes) = loader.files.read(file) else {
            let message = format!("cannot read the env file {file}: no such file");
            return Err(loader.error(entry, path, ErrorKind::File, message));
        };
        texts.push((file.clone(), String::from_utf8_lossy(&bytes).into_owned()));
    }
    for (file, text) in texts {
        let lookup = |name: &str| scope.env.get(name).cloned();
        let pairs = parse_dotenv(&text, &lookup).map_err(|e| {
            Error::new(&file, "", ErrorKind::Value, e.message.clone())
                .at_line(u32::try_from(e.line).unwrap_or(0))
        })?;
        for (key, value) in pairs {
            if !scope.env.contains_key(&key) {
                env.insert(key, value);
            }
        }
    }
    Ok(env)
}

/// Adds the resources of an included model to `doc`. Where both define the same one differently, the
/// including file's definition is merged over the included one.
fn import(loader: &Loader<'_>, mut model: Node, doc: &mut Node) -> Result<(), Error> {
    for section in SECTIONS {
        let Some(Val::Map(theirs)) = model.remove(section).map(|n| n.val) else {
            continue;
        };
        if doc.get(section).is_none_or(Node::is_null) {
            let empty = Node::new(Val::Map(Vec::new()), doc.file, doc.line);
            doc.set(section, empty);
        }
        let Some(ours) = doc.get_mut(section) else {
            continue;
        };
        if ours.as_map().is_none() {
            let message = format!("expected a mapping, found {}", ours.describe());
            return Err(loader.error(ours, section, ErrorKind::Shape, message));
        }
        for (name, theirs) in theirs {
            let merged = match ours.remove(&name) {
                None => theirs,
                Some(mine) if mine.same(&theirs) => mine,
                Some(mine) => {
                    let mut at = vec![section.to_owned(), name.clone()];
                    merge(&loader.labels, theirs, mine, &mut at)?
                }
            };
            ours.set(&name, merged);
        }
    }
    Ok(())
}
