//! The largest layer of a pull converted while it downloads.

use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Mutex, PoisonError};

use doze_fs::fs::Fs;
use doze_oci::{
    Descriptor, Digest, DirIndex, ErofsSummary, ImageManifest, LayerLimits, LayerTap, TapSink,
    read_erofs,
};

use super::{kind_of, staged_name};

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
pub(crate) struct Streams<F: Fs> {
    fs: F,
    layers_dir: PathBuf,
    /// Smaller layers are converted after their download, as the others: their conversion is short and runs while
    /// the larger ones still download.
    min_bytes: u64,
    target: Mutex<Option<Digest>>,
    slot: Mutex<Option<(Digest, Streaming)>>,
}

impl<F: Fs> Streams<F> {
    pub(crate) fn new(fs: F, layers_dir: PathBuf, min_bytes: u64) -> Self {
        Self {
            fs,
            layers_dir,
            min_bytes,
            target: Mutex::new(None),
            slot: Mutex::new(None),
        }
    }

    /// The stream of `blob`, if one is under way.
    pub(super) fn take(&self, blob: &Digest) -> Option<Streaming> {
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
    pub(super) fn finish(self, dirs: DirIndex) -> Option<(ErofsSummary, DirIndex, PathBuf)> {
        self.dirs.send(dirs).ok()?;
        let (summary, after) = self.done.recv().ok()??;
        Some((summary, after, self.staged))
    }
}
