//! `extends`: a service takes another service as its base, from the same file or from another one.

use std::collections::BTreeMap;

use crate::error::{Error, ErrorKind};
use crate::merge::merge;
use crate::node::{Node, Val};
use crate::parse::child;
use crate::paths::{parent, resolve_path};

use super::{Loader, Scope, interpolate, tree_paths};

/// Where a set of services came from.
struct Origin<'a> {
    /// The file, for cycle detection and messages.
    file: &'a str,
    /// The directory an `extends.file` in it is relative to.
    dir: &'a str,
}

/// What an `extends` value says.
struct Extends {
    service: String,
    file: Option<String>,
}

/// Resolves `extends` for every service of `doc`, in place.
pub(super) fn apply(loader: &mut Loader<'_>, doc: &mut Node, scope: &Scope) -> Result<(), Error> {
    let Some(mut services) = doc.remove("services") else {
        return Ok(());
    };
    let names: Vec<String> = match &services.val {
        Val::Map(entries) => entries.iter().map(|(k, _)| k.clone()).collect(),
        _ => Vec::new(),
    };
    let file = loader.label(&services).to_owned();
    let origin = Origin {
        file: &file,
        dir: &scope.dir,
    };
    let mut result = Ok(());
    for name in names {
        if let Err(e) = resolve(loader, &name, &mut services, &origin, &scope.env, &[]) {
            result = Err(e);
            break;
        }
    }
    doc.set("services", services);
    result
}

/// Gives the service `name` with its bases merged in, and stores it back so it is only done once.
fn resolve(
    loader: &mut Loader<'_>,
    name: &str,
    services: &mut Node,
    origin: &Origin<'_>,
    env: &BTreeMap<String, String>,
    chain: &[(String, String)],
) -> Result<Option<Node>, Error> {
    let Some(service) = services.get(name).cloned() else {
        return Ok(None);
    };
    let Some(extends_node) = service.get("extends").filter(|n| !n.is_null()) else {
        return Ok(Some(service));
    };
    let path = format!("services.{name}.extends");
    let extends = read_extends(loader, extends_node, &path)?;
    let here = (origin.file.to_owned(), name.to_owned());
    if chain.contains(&here) {
        let mut names: Vec<String> = chain.iter().map(|(f, s)| format!("{s} in {f}")).collect();
        names.push(format!("{name} in {}", origin.file));
        let message = format!("`extends` goes in a circle: {}", names.join(" -> "));
        return Err(loader.error(extends_node, &path, ErrorKind::Reference, message));
    }
    let mut chain = chain.to_vec();
    chain.push(here);
    let missing = |loader: &Loader<'_>, place: &str| {
        let message = format!(
            "service {:?} to extend was not found in {place}",
            extends.service
        );
        loader.error(extends_node, &path, ErrorKind::Reference, message)
    };
    let base = if let Some(file) = &extends.file {
        let other = resolve_path(origin.dir, file, loader.home.as_deref());
        let mut theirs = load_services(loader, &other, extends_node, &path, env)?;
        if theirs.get(&extends.service).is_none() {
            return Err(missing(loader, &other));
        }
        let other_dir = parent(&other);
        let origin = Origin {
            file: &other,
            dir: &other_dir,
        };
        resolve(loader, &extends.service, &mut theirs, &origin, env, &chain)?
    } else {
        if services.get(&extends.service).is_none() {
            return Err(missing(loader, origin.file));
        }
        resolve(loader, &extends.service, services, origin, env, &chain)?
    };
    let mut merged = match base {
        Some(base) if !base.is_null() => {
            let mut at = vec!["services".to_owned(), name.to_owned()];
            merge(&loader.labels, base, service, &mut at)?
        }
        _ => service,
    };
    merged.remove("extends");
    services.set(name, merged.clone());
    Ok(Some(merged))
}

fn read_extends(loader: &Loader<'_>, node: &Node, path: &str) -> Result<Extends, Error> {
    if let Some(service) = node.text() {
        return Ok(Extends {
            service: service.to_owned(),
            file: None,
        });
    }
    let expected = "expected a service name, or a mapping with `service` and optionally `file`";
    if node.as_map().is_none() {
        let message = format!("{expected}, found {}", node.describe());
        return Err(loader.error(node, path, ErrorKind::Shape, message));
    }
    let Some(service) = node.get("service").and_then(Node::text) else {
        let message = "`extends` needs a `service`";
        return Err(loader.error(node, &child(path, "service"), ErrorKind::Shape, message));
    };
    let file = match node.get("file").filter(|n| !n.is_null()) {
        None => None,
        Some(f) => match f.text() {
            Some(text) => Some(text.to_owned()),
            None => {
                let message = format!("expected a file path, found {}", f.describe());
                return Err(loader.error(f, &child(path, "file"), ErrorKind::Shape, message));
            }
        },
    };
    Ok(Extends {
        service: service.to_owned(),
        file,
    })
}

/// The `services` of another file, interpolated, with their paths made absolute against that file's directory.
/// Its own `include` is not followed, and its services' `extends` are resolved by the caller, one at a time.
fn load_services(
    loader: &mut Loader<'_>,
    file: &str,
    from: &Node,
    path: &str,
    env: &BTreeMap<String, String>,
) -> Result<Node, Error> {
    let mut doc: Option<Node> = None;
    for mut next in loader.read(file, from, path)? {
        if next.as_map().is_none() {
            continue;
        }
        interpolate::tree(loader, &mut next, env, "")?;
        doc = Some(match doc {
            None => next,
            Some(base) => merge(&loader.labels, base, next, &mut Vec::new())?,
        });
    }
    let mut doc = doc.unwrap_or_else(|| Node::null(from));
    tree_paths::resolve(&mut doc, &parent(file), loader.home.as_deref());
    match doc.remove("services") {
        Some(services) if services.as_map().is_some() => Ok(services),
        _ => {
            let message = format!("{file} has no `services` to extend from");
            Err(loader.error(from, path, ErrorKind::Reference, message))
        }
    }
}
