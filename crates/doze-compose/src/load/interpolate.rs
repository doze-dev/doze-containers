//! Interpolation over a whole document: every string value, never a key.

use std::collections::BTreeMap;

use crate::error::{Error, ErrorKind, Warning, WarningKind};
use crate::interp::interpolate;
use crate::node::{Kind, Node, Val};
use crate::parse::{child, item};

use super::Loader;

/// Interpolates every string under `node`, in place. `path` is where `node` sits in its document.
pub(super) fn tree(
    loader: &mut Loader<'_>,
    node: &mut Node,
    env: &BTreeMap<String, String>,
    path: &str,
) -> Result<(), Error> {
    match &mut node.val {
        Val::Map(entries) => {
            for (key, value) in entries {
                tree(loader, value, env, &child(path, key))?;
            }
        }
        Val::Seq(items) => {
            for (i, value) in items.iter_mut().enumerate() {
                tree(loader, value, env, &item(path, i))?;
            }
        }
        Val::Scalar(scalar) => {
            if scalar.kind != Kind::Str || !scalar.text.contains('$') {
                return Ok(());
            }
            let mut unset = Vec::new();
            let lookup = |name: &str| env.get(name).cloned();
            let file = loader
                .labels
                .get(usize::from(node.file))
                .cloned()
                .unwrap_or_default();
            match interpolate(&scalar.text, &lookup, &mut unset) {
                Ok(text) => scalar.text = text,
                Err(e) => {
                    let error = Error::new(&file, path, ErrorKind::Interpolation, e.to_string());
                    return Err(error.at_line(node.line));
                }
            }
            for name in unset {
                let kind = WarningKind::UnsetVariable(name);
                loader.warnings.push(Warning {
                    file: file.clone(),
                    path: path.to_owned(),
                    kind,
                });
            }
        }
    }
    Ok(())
}
