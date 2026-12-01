//! A layer's blob converted to the EROFS image the guest mounts, once per layer and everything under it.

use std::collections::BTreeMap;
use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Mutex, PoisonError};

use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::{Fs, FsFile, write_durably};
use doze_oci::{
    Descriptor, Digest, DirIndex, ErofsSummary, ImageManifest, LayerKind, LayerLimits, LayerTap,
    TapSink, read_erofs, write_erofs,
};

use super::{Engine, PullEvent, fault, host};
use crate::state::LayerRecord;
use crate::state::images::{STAGING, dirs_file, layer_file, read_dirs, write_dirs};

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
    /// Blob digest to diff id, for layers converted before: what lets a pull skip a conversion it has.
    pub(super) diff_ids: BTreeMap<String, String>,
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
        let Some(diff_id) = self.diff_ids.get(&blob.to_string()).cloned() else {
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

    fn convert(&mut self, blob: &Digest, progress: &mut dyn FnMut(PullEvent)) -> Result<(), Fault> {
        let fs = &self.engine.fs;
        let blob_bytes = self.engine.blobs().size(blob).map_err(host)?.unwrap_or(0);
        if self.cached(blob, blob_bytes)? {
            progress(PullEvent::Layer {
                digest: blob.clone(),
                state: "done",
                bytes: blob_bytes,
            });
            return Ok(());
        }
        progress(PullEvent::Layer {
            digest: blob.clone(),
            state: "converting",
            bytes: blob_bytes,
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
        write_dirs(fs, &self.layers_dir.join(dirs_file(&chain)), &dirs).map_err(host)?;
        // A name never used before (see `LayerRecord::file`).
        let file = format!(
            "{chain}.{}.erofs",
            crate::util::random_hex(4).map_err(host)?
        );
        fs.rename(&staged, &self.layers_dir.join(&file))
            .map_err(host)?;
        fs.sync_dir(&self.layers_dir).map_err(host)?;
        self.diff_ids.insert(blob.to_string(), diff_id.to_string());
        let text = serde_json::to_vec(&self.diff_ids).map_err(host)?;
        write_durably(fs, &self.engine.config.state().join("diffids.json"), &text).map_err(host)?;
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
            state: "done",
            bytes: blob_bytes,
        });
        Ok(())
    }
}

/// The image's largest layer converted while it downloads (a [`LayerTap`]): the largest is fetched first and so
/// ends last, and its conversion after its last byte was the pull's tail (postgres:16: 0.66 s of a 100 MB layer).
/// Its bytes go to a thread that reads the layer into an EROFS image as they arrive; what needs the layers below
/// (their directories' metadata) waits until the converter reaches it in layer order ([`Streaming::finish`]).
///
/// Nothing of it is used unless the download completed and matched its digest: the puller says so
/// ([`TapSink::complete`]) only then, and the converter asks for it only for a layer reported fetched. The image is
/// staged under a name the engine clears at start, renamed into place by the converter as any other. Another
/// attempt at the layer replaces the stream; a failed or unused one removes its file.
///
/// The cost: while the largest layer downloads, its conversion's memory (its tree, and file tails up to
/// doze-oci's budget) is held beside the one of the layer being converted in order.
pub(super) struct Streams<F: Fs> {
    fs: F,
    layers_dir: PathBuf,
    /// Smaller layers are converted after their download, as the others: their conversion is short and runs while
    /// the larger ones still download.
    min_bytes: u64,
    target: Mutex<Option<Digest>>,
    slot: Mutex<Option<(Digest, Streaming)>>,
}

impl<F: Fs> Streams<F> {
    pub(super) fn new(fs: F, layers_dir: PathBuf, min_bytes: u64) -> Self {
        Self {
            fs,
            layers_dir,
            min_bytes,
            target: Mutex::new(None),
            slot: Mutex::new(None),
        }
    }

    /// The stream of `blob`, if one is under way.
    fn take(&self, blob: &Digest) -> Option<Streaming> {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        match slot.take() {
            Some((digest, streaming)) if digest == *blob => Some(streaming),
            other => {
                *slot = other;
                None
            }
        }
    }
}

impl<F: Fs> LayerTap for Streams<F> {
    fn resolved(&self, manifest: &ImageManifest) {
        let largest = manifest
            .layers
            .iter()
            .max_by_key(|l| l.size)
            .filter(|l| l.size >= self.min_bytes)
            .map(|l| l.digest.clone());
        *self.target.lock().unwrap_or_else(PoisonError::into_inner) = largest;
    }

    fn open(&self, layer: &Descriptor) -> Option<Box<dyn TapSink>> {
        let target = self
            .target
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if target.as_ref() != Some(&layer.digest) {
            return None;
        }
        let (bytes, chunks) = sync_channel::<Chunk>(CHUNKS_IN_FLIGHT);
        let (dirs_to, dirs) = channel::<DirIndex>();
        let (done_to, done) = channel::<Option<(ErofsSummary, DirIndex)>>();
        let staged = self.layers_dir.join(staged_name());
        let (fs, at) = (self.fs.clone(), staged.clone());
        let spawned = std::thread::Builder::new()
            .name("layer-stream".into())
            .spawn(move || {
                let result = read_streamed(&fs, &at, chunks, &dirs);
                if result.is_none() {
                    let _ = fs.remove_file(&at);
                }
                let _ = done_to.send(result);
            });
        if spawned.is_err() {
            return None;
        }
        // A new attempt at the layer replaces the last one, whose thread then finds its sender gone and ends.
        *self.slot.lock().unwrap_or_else(PoisonError::into_inner) = Some((
            layer.digest.clone(),
            Streaming {
                dirs: dirs_to,
                done,
                staged,
            },
        ));
        Some(Box::new(Sink { to: Some(bytes) }))
    }
}

/// How many pieces of a download may wait for the converting thread: past it the download waits (it is then the
/// slower of the two, and the pull ends when both do). A piece is one read of the blob store (at most 64 KiB; a
/// TLS record, 16 KiB, as a rule), so at most 16 MiB wait.
const CHUNKS_IN_FLIGHT: usize = 256;

enum Chunk {
    Bytes(Vec<u8>),
    End,
}

struct Sink {
    to: Option<SyncSender<Chunk>>,
}

impl TapSink for Sink {
    fn write(&mut self, bytes: &[u8]) {
        // A converter that stopped reading (its tar ended, or it failed) takes no more.
        if let Some(to) = &self.to
            && to.send(Chunk::Bytes(bytes.to_vec())).is_err()
        {
            self.to = None;
        }
    }

    fn complete(self: Box<Self>) {
        if let Some(to) = &self.to {
            let _ = to.send(Chunk::End);
        }
    }
}

/// The download's bytes as a reader: it ends at [`Chunk::End`], and fails if the download stopped before it.
struct Chunks {
    from: Receiver<Chunk>,
    piece: Vec<u8>,
    at: usize,
    ended: bool,
}

impl Read for Chunks {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.at >= self.piece.len() {
            if self.ended {
                return Ok(0);
            }
            match self.from.recv() {
                Ok(Chunk::Bytes(piece)) => (self.piece, self.at) = (piece, 0),
                Ok(Chunk::End) => self.ended = true,
                Err(_) => return Err(io::Error::other("the layer's download stopped")),
            }
        }
        let rest = self.piece.get(self.at..).unwrap_or_default();
        let n = rest.len().min(buf.len());
        if let (Some(to), Some(from)) = (buf.get_mut(..n), rest.get(..n)) {
            to.copy_from_slice(from);
        }
        self.at += n;
        Ok(n)
    }
}

/// The streaming thread's work: the layer read into the image at `at` as it arrives, then finished over the
/// directories the converter sends when it reaches this layer. `None` if the download failed, the layer cannot be
/// converted, or the converter did not come for it (the pull failed, or it had the layer converted already).
fn read_streamed<F: Fs>(
    fs: &F,
    at: &Path,
    chunks: Receiver<Chunk>,
    dirs: &Receiver<DirIndex>,
) -> Option<(ErofsSummary, DirIndex)> {
    let (image, _) = fs.open_or_create(at).ok()?;
    let mut reader = io::BufReader::with_capacity(
        1 << 20,
        Chunks {
            from: chunks,
            piece: Vec::new(),
            at: 0,
            ended: false,
        },
    );
    let kind = kind_of(reader.fill_buf().ok()?);
    let read = read_erofs(reader, kind, &LayerLimits::default(), &image).ok()?;
    let mut dirs = dirs.recv().ok()?;
    let summary = read.finish(&mut dirs).ok()?;
    Some((summary, dirs))
}

/// A layer under conversion on its own thread.
pub(super) struct Streaming {
    dirs: Sender<DirIndex>,
    done: Receiver<Option<(ErofsSummary, DirIndex)>>,
    staged: PathBuf,
}

impl Streaming {
    /// The conversion finished over `dirs`: its summary, the directories after it, and where its image is staged;
    /// `None` if it failed (the converter then converts the stored blob, as for any layer).
    fn finish(self, dirs: DirIndex) -> Option<(ErofsSummary, DirIndex, PathBuf)> {
        self.dirs.send(dirs).ok()?;
        let (summary, after) = self.done.recv().ok()??;
        Some((summary, after, self.staged))
    }
}
