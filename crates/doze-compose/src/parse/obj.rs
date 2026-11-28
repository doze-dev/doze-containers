//! A mapping being read key by key.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::error::{Error, WarningKind};
use crate::node::Node;
use crate::period::Period;
use crate::units::ByteSize;

use super::{Cx, Sized, child};

/// A mapping being read: it remembers which keys were asked for, so the rest can be reported.
pub(crate) struct Obj<'n> {
    entries: &'n [(String, Node)],
    used: Vec<bool>,
    pub(crate) path: String,
}

impl<'n> Obj<'n> {
    pub(crate) fn new(cx: &Cx<'_>, node: &'n Node, path: &str) -> Result<Self, Error> {
        let entries = cx.map(node, path)?;
        Ok(Self {
            entries,
            used: vec![false; entries.len()],
            path: path.to_owned(),
        })
    }

    /// The value at `key`, null included, marked as read.
    pub(crate) fn raw(&mut self, key: &str) -> Option<&'n Node> {
        let at = self.entries.iter().position(|(k, _)| k == key)?;
        if let Some(flag) = self.used.get_mut(at) {
            *flag = true;
        }
        self.entries.get(at).map(|(_, v)| v)
    }

    /// The value at `key` and its path. A null value counts as absent, as Compose treats `key:` with nothing.
    pub(crate) fn get(&mut self, key: &str) -> Option<(&'n Node, String)> {
        let node = self.raw(key)?;
        (!node.is_null()).then(|| (node, child(&self.path, key)))
    }

    pub(crate) fn opt<T>(
        &mut self,
        key: &str,
        read: impl FnOnce(&'n Node, &str) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        self.get(key)
            .map(|(node, path)| read(node, &path))
            .transpose()
    }

    pub(crate) fn text(&mut self, cx: &Cx<'_>, key: &str) -> Result<Option<String>, Error> {
        self.opt(key, |n, p| cx.text(n, p))
    }

    pub(crate) fn options(
        &mut self,
        cx: &Cx<'_>,
        key: &str,
    ) -> Result<BTreeMap<String, String>, Error> {
        Ok(self.opt(key, |n, p| cx.options(n, p))?.unwrap_or_default())
    }

    pub(crate) fn boolean(&mut self, cx: &Cx<'_>, key: &str) -> Result<Option<bool>, Error> {
        self.opt(key, |n, p| cx.boolean(n, p))
    }

    pub(crate) fn uint(&mut self, cx: &Cx<'_>, key: &str) -> Result<Option<u64>, Error> {
        self.opt(key, |n, p| cx.uint(n, p))
    }

    pub(crate) fn int(&mut self, cx: &Cx<'_>, key: &str) -> Result<Option<i64>, Error> {
        self.opt(key, |n, p| cx.int(n, p))
    }

    pub(crate) fn mode(&mut self, cx: &Cx<'_>, key: &str) -> Result<Option<u32>, Error> {
        self.opt(key, |n, p| cx.mode(n, p))
    }

    pub(crate) fn float(&mut self, cx: &Cx<'_>, key: &str) -> Result<Option<f64>, Error> {
        self.opt(key, |n, p| cx.float(n, p))
    }

    pub(crate) fn duration(&mut self, cx: &Cx<'_>, key: &str) -> Result<Option<Period>, Error> {
        self.opt(key, |n, p| cx.duration(n, p))
    }

    /// A size at `key`. A value Compose accepts and drops gives `None` and a warning.
    pub(crate) fn bytes(
        &mut self,
        cx: &mut Cx<'_>,
        key: &str,
        how: Sized,
    ) -> Result<Option<ByteSize>, Error> {
        let Some((node, path)) = self.get(key) else {
            return Ok(None);
        };
        let size = cx.size(node, &path, how)?;
        if size.is_none() {
            let shown = node.text().unwrap_or_default().to_owned();
            cx.warn(node, &path, WarningKind::DroppedValue(shown));
        }
        Ok(size)
    }

    pub(crate) fn strings(&mut self, cx: &Cx<'_>, key: &str) -> Result<Vec<String>, Error> {
        Ok(self.opt(key, |n, p| cx.strings(n, p))?.unwrap_or_default())
    }

    pub(crate) fn string_or_strings(
        &mut self,
        cx: &Cx<'_>,
        key: &str,
    ) -> Result<Vec<String>, Error> {
        Ok(self
            .opt(key, |n, p| cx.string_or_strings(n, p))?
            .unwrap_or_default())
    }

    pub(crate) fn key_values(
        &mut self,
        cx: &Cx<'_>,
        key: &str,
    ) -> Result<BTreeMap<String, Option<String>>, Error> {
        Ok(self
            .opt(key, |n, p| cx.key_values(n, p))?
            .unwrap_or_default())
    }

    pub(crate) fn string_map(
        &mut self,
        cx: &Cx<'_>,
        key: &str,
    ) -> Result<BTreeMap<String, String>, Error> {
        Ok(self
            .opt(key, |n, p| cx.string_map(n, p))?
            .unwrap_or_default())
    }

    /// Keeps the listed keys as JSON, for the parts of the specification the model does not type.
    pub(crate) fn keep(&mut self, keys: &[&str], into: &mut BTreeMap<String, Value>) {
        for key in keys {
            if let Some(node) = self.raw(key) {
                into.insert((*key).to_owned(), node.to_json());
            }
        }
    }

    /// Ends the reading: `x-` keys go to `extensions` when there is somewhere to put them, and every other key
    /// nobody asked for becomes a warning.
    pub(crate) fn finish(
        self,
        cx: &mut Cx<'_>,
        mut extensions: Option<&mut BTreeMap<String, Value>>,
    ) {
        for ((key, value), used) in self.entries.iter().zip(&self.used) {
            if *used {
                continue;
            }
            if key.starts_with("x-") {
                if let Some(ext) = extensions.as_deref_mut() {
                    ext.insert(key.clone(), value.to_json());
                }
                continue;
            }
            cx.warn(value, &self.path, WarningKind::UnknownKey(key.clone()));
        }
    }
}

impl std::fmt::Debug for Obj<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Obj")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}
