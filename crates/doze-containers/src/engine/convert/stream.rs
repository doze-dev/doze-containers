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
        let (bytes, chunks) = sync_channel::<Chunk>(PIECES_IN_FLIGHT);
        let (back, spent) = sync_channel::<Vec<u8>>(PIECES_IN_FLIGHT + 2);
        let (dirs_to, dirs) = channel::<DirIndex>();
        let (done_to, done) = channel::<Option<(ErofsSummary, DirIndex)>>();
        let staged = self.layers_dir.join(staged_name());
        let (fs, at) = (self.fs.clone(), staged.clone());
        let spawned = std::thread::Builder::new()
            .name("layer-stream".into())
            .spawn(move || {
                let result = read_streamed(&fs, &at, Chunks::new(chunks, back), &dirs);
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
        Some(Box::new(Sink {
            to: Some(bytes),
            filling: Vec::new(),
            spent,
        }))
    }
}

/// The download's bytes go to the converting thread in pieces of this size, gathered from the blob store's reads (a
/// TLS record, 16 KiB, as a rule).
const PIECE: usize = 1 << 20;

/// How many pieces may wait for the converting thread: past it the download waits (it is then the slower of the
/// two, and the pull ends when both do). With the one being filled and the one being read, at most six pieces
/// (6 MiB) exist, and they are used again and again: a piece for every read of the store (as it was) made a 500 MB
/// layer tens of thousands of allocations, up to 16 MiB of them waiting at once, and the allocator kept their
/// pages dirty in the daemon long after the pull.
const PIECES_IN_FLIGHT: usize = 4;

enum Chunk {
    Bytes(Vec<u8>),
    End,
}

struct Sink {
    to: Option<SyncSender<Chunk>>,
    /// The piece being gathered.
    filling: Vec<u8>,
    /// Pieces the converting thread has read, to be filled again.
    spent: Receiver<Vec<u8>>,
}

impl Sink {
    /// Sends the piece gathered so far; the next is one the converter gave back, or a new one.
    fn send(&mut self) {
        let next = self.spent.try_recv().unwrap_or_default();
        let piece = std::mem::replace(&mut self.filling, next);
        // A converter that stopped reading (its tar ended, or it failed) takes no more.
        if let Some(to) = &self.to
            && to.send(Chunk::Bytes(piece)).is_err()
        {
            self.to = None;
        }
    }
}

impl TapSink for Sink {
    fn write(&mut self, mut bytes: &[u8]) {
        while self.to.is_some() && !bytes.is_empty() {
            if self.filling.capacity() == 0 {
                self.filling.reserve_exact(PIECE);
            }
            let room = PIECE.saturating_sub(self.filling.len()).min(bytes.len());
            let (now, rest) = bytes.split_at(room);
            self.filling.extend_from_slice(now);
            bytes = rest;
            if self.filling.len() >= PIECE {
                self.send();
            }
        }
    }

    fn complete(mut self: Box<Self>) {
        if !self.filling.is_empty() {
            self.send();
        }
        if let Some(to) = &self.to {
            let _ = to.send(Chunk::End);
        }
    }
}

/// The download's bytes as a reader: it ends at [`Chunk::End`], and fails if the download stopped before it. Each
/// piece read goes back to the sink to be filled again.
struct Chunks {
    from: Receiver<Chunk>,
    back: SyncSender<Vec<u8>>,
    piece: Vec<u8>,
    at: usize,
    ended: bool,
}

impl Chunks {
    fn new(from: Receiver<Chunk>, back: SyncSender<Vec<u8>>) -> Self {
        Self {
            from,
            back,
            piece: Vec::new(),
            at: 0,
            ended: false,
        }
    }
}

impl BufRead for Chunks {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        while self.at >= self.piece.len() && !self.ended {
            match self.from.recv() {
                Ok(Chunk::Bytes(next)) => {
                    let mut read = std::mem::replace(&mut self.piece, next);
                    self.at = 0;
                    if read.capacity() > 0 {
                        read.clear();
                        // Full or gone, the sink makes a new piece or has finished: either way this one goes.
                        let _ = self.back.try_send(read);
                    }
                }
                Ok(Chunk::End) => self.ended = true,
                Err(_) => return Err(io::Error::other("the layer's download stopped")),
            }
        }
        Ok(self.piece.get(self.at..).unwrap_or_default())
    }

    fn consume(&mut self, amount: usize) {
        self.at = self.at.saturating_add(amount).min(self.piece.len());
    }
}

// The pieces are the buffer: no `BufReader` (and its own megabyte) over them.
impl Read for Chunks {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let rest = self.fill_buf()?;
        let n = rest.len().min(buf.len());
        if let (Some(to), Some(from)) = (buf.get_mut(..n), rest.get(..n)) {
            to.copy_from_slice(from);
        }
        self.consume(n);
        Ok(n)
    }
}

/// The streaming thread's work: the layer read into the image at `at` as it arrives, then finished over the
/// directories the converter sends when it reaches this layer. `None` if the download failed, the layer cannot be
/// converted, or the converter did not come for it (the pull failed, or it had the layer converted already).
fn read_streamed<F: Fs>(
    fs: &F,
    at: &Path,
    mut reader: Chunks,
    dirs: &Receiver<DirIndex>,
) -> Option<(ErofsSummary, DirIndex)> {
    let (image, _) = fs.open_or_create(at).ok()?;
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever sizes the download's reads come in, the converter reads the same bytes, and the pieces it reads
    /// go back to be filled again: a layer of any size takes at most a handful of them.
    #[test]
    fn the_download_reaches_the_converter_whole_through_a_few_pieces_used_again() {
        let body: Vec<u8> = (0..5 * PIECE + 12_345)
            .map(|i| (i * 7 % 253) as u8)
            .collect();
        for step in [16 * 1024, 1000, PIECE + 1, 3 * PIECE] {
            let (bytes, chunks) = sync_channel::<Chunk>(PIECES_IN_FLIGHT);
            let (back, spent) = sync_channel::<Vec<u8>>(PIECES_IN_FLIGHT + 2);
            let reader = std::thread::spawn(move || {
                let mut got = Vec::new();
                Chunks::new(chunks, back).read_to_end(&mut got).map(|_| got)
            });
            let mut sink: Box<dyn TapSink> = Box::new(Sink {
                to: Some(bytes),
                filling: Vec::new(),
                spent,
            });
            for part in body.chunks(step) {
                sink.write(part);
            }
            sink.complete();
            let got = reader.join().unwrap().unwrap();
            assert!(got == body, "written {step} bytes at a time");
        }
    }

    #[test]
    fn a_download_that_stops_without_completing_is_an_error_to_the_converter() {
        let (bytes, chunks) = sync_channel::<Chunk>(PIECES_IN_FLIGHT);
        let (back, spent) = sync_channel::<Vec<u8>>(PIECES_IN_FLIGHT + 2);
        let reader = std::thread::spawn(move || {
            let mut got = Vec::new();
            Chunks::new(chunks, back).read_to_end(&mut got)
        });
        let mut sink = Sink {
            to: Some(bytes),
            filling: Vec::new(),
            spent,
        };
        sink.write(&[1; 3 * PIECE / 2]);
        drop(sink);
        assert!(reader.join().unwrap().is_err());
    }
}
