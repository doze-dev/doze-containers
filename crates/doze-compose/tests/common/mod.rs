//! What the integration tests share: a project directory, an environment and files held in memory.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::BTreeMap;

use doze_compose::{Error, Loaded, NoFiles, Options, Source, load};

/// The project directory of every test.
pub(crate) const DIR: &str = "/proj";
/// The label of the main file.
pub(crate) const MAIN: &str = "/proj/compose.yaml";

pub(crate) fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

/// Loads `texts` as the files of one project, the first at [`MAIN`].
pub(crate) fn try_load(
    texts: &[&str],
    env: &BTreeMap<String, String>,
    files: &BTreeMap<String, String>,
) -> Result<Loaded, Error> {
    let labels: Vec<String> = (0..texts.len())
        .map(|i| {
            if i == 0 {
                MAIN.to_owned()
            } else {
                format!("/proj/compose.{i}.yaml")
            }
        })
        .collect();
    let sources: Vec<Source<'_>> = texts
        .iter()
        .zip(&labels)
        .map(|(text, label)| Source { label, text })
        .collect();
    load(
        &sources,
        &Options {
            project_dir: DIR,
            project_name: None,
            env,
            files,
        },
    )
}

/// Loads one file with nothing around it.
pub(crate) fn simple(text: &str) -> Loaded {
    try_simple(text).unwrap()
}

pub(crate) fn try_simple(text: &str) -> Result<Loaded, Error> {
    let env = BTreeMap::new();
    let sources = [Source { label: MAIN, text }];
    load(
        &sources,
        &Options {
            project_dir: DIR,
            project_name: None,
            env: &env,
            files: &NoFiles,
        },
    )
}

pub(crate) fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}
