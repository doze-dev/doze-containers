//! A layer's blob converted to the EROFS image the guest mounts, once per layer and everything under it.

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::PoisonError;
use std::sync::atomic::{AtomicU64, Ordering};

use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::{Fs, FsFile, read_file, write_durably};
use doze_oci::{Digest, DirIndex, LayerKind, LayerLimits, write_erofs};

use super::images::Stopped;
use super::{Engine, PullEvent, fault, host};
use crate::state::LayerRecord;
use crate::state::images::{STAGING, dirs_file, layer_file, read_dirs, write_dirs};

mod stream;
pub(super) use stream::Streams;

/// Reads an [`FsFile`] front to back.
pub(super) struct FromStart<T: FsFile> {
    pub(super) file: T,
    pub(super) at: u64,
}

impl<T: FsFile> Read for FromStart<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read_at(buf, self.at)?;
        self.at += n as u64;
        Ok(n)
    }
}

static STAGED: AtomicU64 = AtomicU64::new(0);
/// Layers that came converted from their download, for the tests (which cannot see the threads).
#[cfg(test)]
pub(crate) static STREAMED: AtomicU64 = AtomicU64::new(0);

/// A name in the layers directory for an image being written: the engine clears such names when it starts.
fn staged_name() -> String {
    format!(
        "{STAGING}{}-{}",
        std::process::id(),
        STAGED.fetch_add(1, Ordering::Relaxed)
    )
}

fn convert_fault(blob: &Digest, e: &doze_oci::Error) -> Fault {
    fault(
        ErrorCode::Registry,
        format!("layer {blob} cannot be converted: {e}"),
    )
}

/// Converts an image's layers one by one, in the order the pull hands them over.
pub(super) struct Converter<'a, F: Fs> {
    pub(super) engine: &'a Engine<F>,
    pub(super) layers_dir: PathBuf,
    /// Whether the pull this converts for was told to stop.
    pub(super) owner: Stopped,
    pub(super) done: Vec<LayerRecord>,
    /// The directory index after the last layer of `done`, when it is in memory.
    pub(super) dirs: Option<DirIndex>,
    pub(super) failed: Option<Fault>,
    /// Time spent converting, for the pull's log line.
    pub(super) spent: std::time::Duration,
    /// The layer being converted while it downloads, if any.
    pub(super) streams: Option<&'a Streams<F>>,
    /// How many layers came converted from their download.
    pub(super) streamed: usize,
}

fn kind_of(magic: &[u8]) -> LayerKind {
    match magic {
        [0x1f, 0x8b, ..] => LayerKind::TarGzip,
        [0x28, 0xb5, 0x2f, 0xfd, ..] => LayerKind::TarZstd,
        _ => LayerKind::Tar,
    }
}

impl<F: Fs> Engine<F> {
    /// Blob digest to diff id, for layers converted before: what lets a pull skip a conversion it has.
    fn diff_ids(&self) -> Result<BTreeMap<String, String>, Fault> {
        let known = read_file(&self.fs, &self.config.state().join("diffids.json")).map_err(host)?;
        Ok(known
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default())
    }

    /// A layer was converted: noted beside those other pulls noted meanwhile.
    fn note_diff_id(&self, blob: &Digest, diff_id: &Digest) -> Result<(), Fault> {
        let _one = self
            .pulls
            .diff_ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut known = self.diff_ids()?;
        known.insert(blob.to_string(), diff_id.to_string());
        let text = serde_json::to_vec(&known).map_err(host)?;
        write_durably(&self.fs, &self.config.state().join("diffids.json"), &text).map_err(host)
    }
}

impl<F: Fs> Converter<'_, F> {
    fn chain_over(&self, diff_id: &str) -> String {
        match self.done.last() {
            None => diff_id
                .strip_prefix("sha256:")
                .unwrap_or(diff_id)
                .to_owned(),
            Some(below) => Digest::of(format!("sha256:{} {diff_id}", below.chain).as_bytes())
                .hex()
                .to_owned(),
        }
    }

    pub(super) fn layer(&mut self, blob: &Digest, progress: &mut dyn FnMut(PullEvent)) {
        if self.failed.is_some() {
            return;
        }
        let began = std::time::Instant::now();
        let converted = self.convert(blob, progress);
        self.spent += began.elapsed();
        if let Err(why) = converted {
            self.failed = Some(why);
        }
    }

    /// A layer converted before, on top of the same layers: nothing to do but note it.
    fn cached(&mut self, blob: &Digest, blob_bytes: u64) -> Result<bool, Fault> {
        let Some(diff_id) = self.engine.diff_ids()?.remove(&blob.to_string()) else {
            return Ok(false);
        };
        let chain = self.chain_over(&diff_id);
        // The file another image of the same chain names, if it is there; else the name of old records.
        let named: Vec<String> = {
            let inner = self.engine.lock();
            let mut names: Vec<String> = inner
                .store
                .images
                .iter()
                .flat_map(|i| i.layers.iter())
                .filter(|l| l.chain == chain)
                .map(super::super::state::LayerRecord::file_name)
                .collect();
            names.push(layer_file(&chain));
            names
        };
        // And a file of this chain that no record names yet (a pull cut short after its conversion).
        let prefix = format!("{chain}.");
        let named: Vec<String> = named
            .into_iter()
            .chain(
                self.engine
                    .fs
                    .list_dir(&self.layers_dir)
                    .map_err(host)?
                    .into_iter()
                    .map(|e| e.name)
                    .filter(|n| n.starts_with(&prefix) && n.ends_with(".erofs")),
            )
            .collect();
        // Without its directories no layer can be converted over it: a collection cut short may leave it so.
        let dirs = self.layers_dir.join(dirs_file(&chain));
        if self.engine.fs.stat(&dirs).is_err() {
            return Ok(false);
        }
        let Some((file, stat)) = named.into_iter().find_map(|f| {
            self.engine
                .fs
                .stat(&self.layers_dir.join(&f))
                .ok()
                .map(|s| (f, s))
        }) else {
            return Ok(false);
        };
        let diff_id = diff_id.parse().map_err(host)?;
        self.done.push(LayerRecord {
            blob: blob.clone(),
            diff_id,
            chain,
            blob_bytes,
            image_bytes: stat.bytes,
            file,
        });
        self.dirs = None;
        Ok(true)
    }

    /// The directories of the layers converted so far: in memory, or read back from beside the layer below.
    fn dirs_below(&mut self) -> Result<DirIndex, Fault> {
        match (self.dirs.take(), self.done.last()) {
            (Some(dirs), _) => Ok(dirs),
            (None, None) => Ok(DirIndex::new()),
            (None, Some(below)) => read_dirs(&self.engine.fs, &self.layers_dir.join(dirs_file(&below.chain)))
                .map_err(host)?
                .ok_or_else(|| {
                    let message = format!("the directory index of layer {} is missing; remove the images that use it and pull again", below.chain);
                    fault(ErrorCode::Host, message)
                }),
        }
    }

    /// A converted layer gets its place beside its directories: the file's name.
    fn keep(&self, chain: &str, dirs: &DirIndex, staged: &Path) -> Result<String, Fault> {
        let fs = &self.engine.fs;
        write_dirs(fs, &self.layers_dir.join(dirs_file(chain)), dirs).map_err(host)?;
        // A name never used before (see `LayerRecord::file`).
        let file = format!(
            "{chain}.{}.erofs",
            crate::util::random_hex(4).map_err(host)?
        );
        fs.rename(staged, &self.layers_dir.join(&file))
            .map_err(host)?;
        fs.sync_dir(&self.layers_dir).map_err(host)?;
        Ok(file)
    }

    fn convert(&mut self, blob: &Digest, progress: &mut dyn FnMut(PullEvent)) -> Result<(), Fault> {
        // Two pulls that share a layer over the same layers: the second waits, and finds it converted.
        let below = self.done.last().map_or("", |l| l.chain.as_str());
        let what = format!("{blob} over {below}");
        let Some(_one) = self.engine.pulls.conversions.claim(&what, &self.owner) else {
            return Err(fault(ErrorCode::Cancelled, "the pull was ended"));
        };
        self.convert_claimed(blob, progress)
    }

    fn convert_claimed(
        &mut self,
        blob: &Digest,
        progress: &mut dyn FnMut(PullEvent),
    ) -> Result<(), Fault> {
        let fs = &self.engine.fs;
        let blob_bytes = self.engine.blobs().size(blob).map_err(host)?.unwrap_or(0);
        if self.cached(blob, blob_bytes)? {
            progress(PullEvent::Layer {
                digest: blob.clone(),
                state: super::images::LayerStep::Done,
                done: blob_bytes,
                size: blob_bytes,
            });
            return Ok(());
        }
        progress(PullEvent::Layer {
            digest: blob.clone(),
            state: super::images::LayerStep::Converting,
            done: blob_bytes,
            size: blob_bytes,
        });
        let mut dirs = self.dirs_below()?;
        // Converted as it downloaded: only what is left (the names and metadata over the layers below) is done now.
        let streamed = self
            .streams
            .and_then(|streams| streams.take(blob))
            .and_then(|streaming| streaming.finish(dirs.clone()));
        let (summary, staged) = if let Some((summary, after, staged)) = streamed {
            self.streamed += 1;
            #[cfg(test)]
            STREAMED.fetch_add(1, Ordering::Relaxed);
            dirs = after;
            (summary, staged)
        } else {
            let staged = self.layers_dir.join(staged_name());
            let file = self.engine.blobs().open_blob(blob).map_err(host)?;
            let mut magic = [0u8; 4];
            let got = file.read_at(&mut magic, 0).map_err(host)?;
            let kind = kind_of(magic.get(..got).unwrap_or_default());
            let reader = io::BufReader::with_capacity(1 << 20, FromStart { file, at: 0 });
            let (image, _) = fs.open_or_create(&staged).map_err(host)?;
            let summary = write_erofs(reader, kind, &LayerLimits::default(), &image, &mut dirs)
                .map_err(|e| {
                    let _ = fs.remove_file(&staged);
                    convert_fault(blob, &e)
                })?;
            (summary, staged)
        };
        let diff_id = summary.layer.diff_id.clone();
        let chain = self.chain_over(&diff_id.to_string());
        let file = self.keep(&chain, &dirs, &staged).inspect_err(|_| {
            // As large as the layer, and the disk may be full.
            let _ = fs.remove_file(&staged);
        })?;
        self.engine.note_diff_id(blob, &diff_id)?;
        let image_bytes = summary.image_bytes;
        self.done.push(LayerRecord {
            blob: blob.clone(),
            diff_id,
            chain,
            blob_bytes,
            image_bytes,
            file,
        });
        self.dirs = Some(dirs);
        progress(PullEvent::Layer {
            digest: blob.clone(),
            state: super::images::LayerStep::Done,
            done: blob_bytes,
            size: blob_bytes,
        });
        Ok(())
    }
}
