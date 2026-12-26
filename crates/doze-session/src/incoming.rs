//! What has arrived on a session's connection, taken apart: the parser, and nothing that waits.

use std::io;

use doze_containers_proto::frames::MAX_FRAME;

/// The bit of a frame's length that makes it a word about the window and not a frame: the rest of the number is how
/// many bytes the sender took, or 0 for [`Item::Done`]. No frame is long enough to have it.
const MARK: u32 = 1 << 31;

/// The word "I took `bytes` more of yours"; 0 is [`Item::Done`].
pub(crate) fn mark(bytes: usize) -> [u8; 4] {
    (MARK | u32::try_from(bytes).unwrap_or(0)).to_be_bytes()
}

/// What the next 4 bytes were.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Item {
    /// A frame of this many bytes follows.
    Frame(usize),
    /// The end of what the other side sends.
    End,
    /// The other side took this many bytes, headers counted.
    Took(usize),
    /// The other side has read our end and will say nothing more in this session.
    Done,
}

/// Bytes read and not handed on yet, and where in a frame they begin.
#[derive(Debug, Default)]
pub(crate) struct Incoming {
    ahead: Vec<u8>,
    at: usize,
    /// Payload bytes of the current frame still to come.
    pub(crate) left: usize,
}

/// How much is read at once when a frame's header is needed. What is left of a longer frame is read into its place.
const AHEAD: usize = 8 * 1024;

impl Incoming {
    pub(crate) fn new(first: &[u8]) -> Self {
        Self {
            ahead: first.to_vec(),
            at: 0,
            left: 0,
        }
    }

    /// The bytes read ahead.
    pub(crate) fn ahead(&self) -> &[u8] {
        self.ahead.get(self.at..).unwrap_or_default()
    }

    /// `n` bytes of the current frame's payload were handed on: from those read ahead, or (with none) past them.
    pub(crate) fn gave(&mut self, n: usize) {
        if self.at < self.ahead.len() {
            self.at += n;
        }
        self.left -= n;
    }

    /// The first `n` bytes read ahead were no frame's and are done with.
    pub(crate) fn pass(&mut self, n: usize) {
        self.at += n.min(self.ahead().len());
    }

    /// Reads more after what is held.
    pub(crate) fn fill(
        &mut self,
        read: impl FnOnce(&mut [u8]) -> io::Result<usize>,
    ) -> io::Result<()> {
        self.ahead.drain(..self.at);
        self.at = 0;
        let had = self.ahead.len();
        self.ahead.resize(had + AHEAD, 0);
        let got = read(self.ahead.get_mut(had..).unwrap_or_default());
        self.ahead.truncate(had + got.as_ref().map_or(0, |n| *n));
        match got? {
            0 => Err(io::ErrorKind::UnexpectedEof.into()),
            _ => Ok(()),
        }
    }

    /// The next word, between frames; `None` until its 4 bytes are held.
    // fuzz:parser fuzz_session
    pub(crate) fn item(&mut self, windowed: bool) -> io::Result<Option<Item>> {
        let Some(&word) = self.ahead().first_chunk::<4>() else {
            return Ok(None);
        };
        self.at += 4;
        let word = u32::from_be_bytes(word);
        if windowed && word & MARK != 0 {
            let took = usize::try_from(word & !MARK).unwrap_or(usize::MAX);
            return Ok(Some(if took == 0 {
                Item::Done
            } else {
                Item::Took(took)
            }));
        }
        match usize::try_from(word) {
            Ok(0) => Ok(Some(Item::End)),
            Ok(len) if len <= MAX_FRAME => {
                self.left = len;
                Ok(Some(Item::Frame(len)))
            }
            _ => Err(bad(format!("a frame of {word} bytes on a session"))),
        }
    }

    /// What was read past the session's last word.
    pub(crate) fn into_rest(self) -> Vec<u8> {
        self.ahead().to_vec()
    }
}

pub(crate) fn bad(why: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}
