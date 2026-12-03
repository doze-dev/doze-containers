//! The classic builder's cache: a step is the parent image and the step's container command as Moby keys it (the
//! `#(nop)` line of a metadata step, the `|N args` and argv of a RUN, `COPY file:<checksum> in <dest>` of a COPY,
//! so content changes miss), plus what else changes the result (RUN's mounts and network, `--chmod`). The key
//! names the image the step made; a hit is used only while that image is still here.
//!
//! Kept in `state/build-cache.json`, written without a flush: it is a cache, and a lost entry is a step run again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use doze_fs::fs::{Fs, read_file};
use doze_oci::Digest;

/// One builder at a time changes the file.
static WRITING: Mutex<()> = Mutex::new(());

/// The cache key of a step.
pub(crate) fn key(parent: Option<&Digest>, created_by: &str, extra: &str) -> String {
    let parent = parent.map_or_else(|| "scratch".to_owned(), ToString::to_string);
    Digest::of(format!("{parent}\0{created_by}\0{extra}").as_bytes())
        .hex()
        .to_owned()
}

/// Step keys to the image (config digest) each made.
#[derive(Debug, Clone, Default)]
pub(crate) struct Cache {
    path: PathBuf,
    steps: BTreeMap<String, String>,
}

fn load<F: Fs>(fs: &F, path: &Path) -> BTreeMap<String, String> {
    read_file(fs, path)
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

impl Cache {
    /// The cache in the state directory.
    pub(crate) fn open<F: Fs>(fs: &F, state: &Path) -> Self {
        let path = state.join("build-cache.json");
        let steps = load(fs, &path);
        Self { path, steps }
    }

    /// The image a step made before.
    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.steps.get(key).map(String::as_str)
    }

    /// Notes the image a step made. A failure to write loses only the cache entry.
    pub(crate) fn put<F: Fs>(&mut self, fs: &F, key: &str, image: &Digest) {
        let _one = WRITING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut steps = load(fs, &self.path);
        steps.insert(key.to_owned(), image.to_string());
        if let Ok(text) = serde_json::to_vec(&steps) {
            let _ = crate::state::write_soft(fs, &self.path, &text);
        }
        self.steps = steps;
    }
}

/// Takes out the entries that name one of `images` (config digests): their images were deleted.
pub(crate) fn forget<F: Fs>(fs: &F, state: &Path, images: &[String]) {
    let _one = WRITING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let path = state.join("build-cache.json");
    let mut steps = load(fs, &path);
    let before = steps.len();
    steps.retain(|_, image| !images.contains(image));
    if steps.len() != before
        && let Ok(text) = serde_json::to_vec(&steps)
    {
        let _ = crate::state::write_soft(fs, &path, &text);
    }
}

/// Takes every entry out.
pub(crate) fn forget_all<F: Fs>(fs: &F, state: &Path) {
    let _one = WRITING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _ = crate::state::write_soft(fs, &state.join("build-cache.json"), b"{}");
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn keys_follow_parent_line_and_extra() {
        let a = Digest::of(b"a");
        let b = Digest::of(b"b");
        let k = key(Some(&a), "/bin/sh -c #(nop)  ENV A=1", "");
        assert_eq!(k, key(Some(&a), "/bin/sh -c #(nop)  ENV A=1", ""));
        assert_ne!(k, key(Some(&b), "/bin/sh -c #(nop)  ENV A=1", ""));
        assert_ne!(k, key(Some(&a), "/bin/sh -c #(nop)  ENV A=2", ""));
        assert_ne!(
            k,
            key(Some(&a), "/bin/sh -c #(nop)  ENV A=1", "network=none")
        );
        assert_ne!(k, key(None, "/bin/sh -c #(nop)  ENV A=1", ""));
        assert_eq!(k.len(), 64);
    }

    #[test]
    fn entries_survive_a_reopen() {
        let fs = doze_fs::sim::SimFs::new();
        fs.create_dir_all(Path::new("/state")).unwrap();
        let image = Digest::of(b"config");
        let mut cache = Cache::open(&fs, Path::new("/state"));
        assert!(cache.get("k").is_none());
        cache.put(&fs, "k", &image);
        let again = Cache::open(&fs, Path::new("/state"));
        assert_eq!(again.get("k"), Some(image.to_string().as_str()));
        forget(&fs, Path::new("/state"), &[image.to_string()]);
        assert!(Cache::open(&fs, Path::new("/state")).get("k").is_none());
    }
}
