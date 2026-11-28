//! The neutral form both sides are brought to for comparison: a flat map from a path to a value as text.
//!
//! `theirs` reads what `docker compose config --format json` printed; `ours` reads a [`doze_compose::Project`].
//! A field is written only when it says something (not null, not false, not empty), so that a default one side
//! prints and the other leaves out is not a difference.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

pub(crate) mod engine;
pub(crate) mod ours;
pub(crate) mod reasons;
pub(crate) mod theirs;

use doze_compose::Period;
use std::collections::BTreeMap;

/// Path to value.
#[derive(Debug, Default)]
pub(crate) struct Flat(pub(crate) BTreeMap<String, String>);

impl Flat {
    pub(crate) fn put(&mut self, key: impl Into<String>, value: impl ToString) {
        self.0.insert(key.into(), value.to_string());
    }

    pub(crate) fn opt<T: ToString>(&mut self, key: impl Into<String>, value: Option<T>) {
        if let Some(value) = value {
            self.put(key, value);
        }
    }

    /// Writes a flag only when it is set.
    pub(crate) fn flag(&mut self, key: impl Into<String>, value: bool) {
        if value {
            self.put(key, "true");
        }
    }

    /// Writes a list as one value, when it is not empty.
    pub(crate) fn list(&mut self, key: impl Into<String>, items: &[String]) {
        if !items.is_empty() {
            self.put(key, serde_json::to_string(items).unwrap());
        }
    }

    /// A duration, in nanoseconds and as Go prints it (the two sides must agree on both).
    pub(crate) fn duration(&mut self, key: impl Into<String>, value: Option<Period>) {
        self.opt(key, value.map(|d| format!("{}ns ({d})", d.as_nanos())));
    }
}

/// One difference: where, what Compose says, what this crate says.
#[derive(Debug)]
pub(crate) struct Difference {
    pub(crate) path: String,
    pub(crate) theirs: Option<String>,
    pub(crate) ours: Option<String>,
}

/// Every path where the two sides differ, and how many paths were looked at.
pub(crate) fn compare(theirs: &Flat, ours: &Flat) -> (Vec<Difference>, usize) {
    let mut paths: Vec<&String> = theirs.0.keys().chain(ours.0.keys()).collect();
    paths.sort();
    paths.dedup();
    let differences = paths
        .iter()
        .filter(|path| theirs.0.get(**path) != ours.0.get(**path))
        .map(|path| Difference {
            path: (*path).clone(),
            theirs: theirs.0.get(*path).cloned(),
            ours: ours.0.get(*path).cloned(),
        })
        .collect();
    (differences, paths.len())
}
