//! Reading: bytes in, however they were cut up on the way; entries and their content out.

use super::{BLOCK, Entry, Kind, TarError, at, bad, checksum};

/// The most an extended header or a GNU long name may be. Extended attributes are the large part: Linux lets
/// one value be 64 KiB.
const MOST_META: u64 = 1 << 20;

/// What the reader found next.
#[derive(Debug, PartialEq, Eq)]
pub enum Event<'a> {
    /// An entry's header. For a file with content, [`Event::Data`] follows until all of it has been given.
    Entry(Box<Entry>),
    /// The next bytes of the current file's content, borrowed from the input.
    Data(&'a [u8]),
    /// The entry before is complete.
    EndOfEntry,
    /// The archive's end marker. Anything after it is not looked at.
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Meta {
    Pax,
    LongName,
    LongLink,
}

#[derive(Debug)]
enum State {
    /// Collecting the 512 bytes of a header.
    Header,
    /// Collecting an extended header's or a long name's bytes.
    Meta {
        kind: Meta,
        left: u64,
        pad: usize,
    },
    /// A file's content is being handed out.
    Data {
        left: u64,
        pad: usize,
    },
    /// The entry is complete; say so, then pass over `pad` bytes.
    Close {
        pad: usize,
    },
    /// Passing over bytes: padding, or a global extended header.
    Skip {
        left: u64,
    },
    Ended,
}

/// What extended headers and long names said about the entry that follows them.
#[derive(Debug, Default)]
struct Pending {
    path: Option<Vec<u8>>,
    link: Option<Vec<u8>>,
    size: Option<u64>,
    uid: Option<u64>,
    gid: Option<u64>,
    mtime: Option<(i64, u32)>,
    xattrs: Vec<(Vec<u8>, Vec<u8>)>,
}

/// A streaming reader: give it the archive's bytes in any pieces and take [`Event`]s from it.
#[derive(Debug)]
pub struct Reader {
    state: State,
    /// A header being collected, or an extended header's bytes.
    held: Vec<u8>,
    pending: Pending,
    zero_blocks: u8,
}

impl Default for Reader {
    fn default() -> Self {
        Self::new()
    }
}

fn field(block: &[u8], (start, length): (usize, usize)) -> &[u8] {
    block.get(start..start + length).unwrap_or_default()
}

/// A text field up to its first NUL.
fn text(block: &[u8], place: (usize, usize)) -> &[u8] {
    let raw = field(block, place);
    raw.split(|b| *b == 0).next().unwrap_or_default()
}

/// A number field: octal digits between optional spaces, or (GNU) a big-endian binary number when the first
/// byte has its top bit set.
fn number(raw: &[u8], what: &str) -> Result<u64, TarError> {
    if let Some((first, rest)) = raw.split_first()
        && first & 0x80 != 0
    {
        if first & 0x40 != 0 {
            return Err(bad(format!("a negative {what}")));
        }
        let mut value = u64::from(first & 0x3f);
        for byte in rest {
            if value >> 56 != 0 {
                return Err(bad(format!("a {what} too large to read")));
            }
            value = value << 8 | u64::from(*byte);
        }
        return Ok(value);
    }
    let digits = raw
        .iter()
        .skip_while(|b| **b == b' ')
        .take_while(|b| !matches!(**b, b' ' | 0));
    let mut value: u64 = 0;
    for digit in digits {
        if !(b'0'..=b'7').contains(digit) || value >> 61 != 0 {
            return Err(bad(format!("a {what} that is not an octal number")));
        }
        value = value << 3 | u64::from(digit - b'0');
    }
    Ok(value)
}

/// A PAX time: decimal seconds, perhaps negative, perhaps with a fraction.
fn pax_time(value: &[u8]) -> Option<(i64, u32)> {
    let value = std::str::from_utf8(value).ok()?;
    let (negative, value) = match value.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, value),
    };
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || !(fraction.is_empty() || digits(fraction)) {
        return None;
    }
    let nine: String = fraction
        .chars()
        .chain("000000000".chars())
        .take(9)
        .collect();
    let total =
        i128::from(whole.parse::<u64>().ok()?) * 1_000_000_000 + nine.parse::<i128>().ok()?;
    let total = if negative { -total } else { total };
    let seconds = i64::try_from(total.div_euclid(1_000_000_000)).ok()?;
    let nanos = u32::try_from(total.rem_euclid(1_000_000_000)).ok()?;
    Some((seconds, nanos))
}

/// A record's key and value, and the records after it.
type Record<'a> = (&'a [u8], &'a [u8], &'a [u8]);

/// Takes one `LENGTH KEY=VALUE\n` record off the front of `records`.
fn pax_record(records: &[u8]) -> Result<Record<'_>, TarError> {
    let broken = || bad("an extended header with a record that cannot be read");
    let space = records.iter().position(|b| *b == b' ').ok_or_else(broken)?;
    let length: usize = std::str::from_utf8(records.get(..space).unwrap_or_default())
        .ok()
        .and_then(|digits| digits.parse().ok())
        .ok_or_else(broken)?;
    let record = records.get(space + 1..length).ok_or_else(broken)?;
    let record = record.strip_suffix(b"\n").ok_or_else(broken)?;
    let equals = record.iter().position(|b| *b == b'=').ok_or_else(broken)?;
    let (key, value) = record.split_at(equals);
    let rest = records.get(length..).unwrap_or_default();
    Ok((key, value.get(1..).unwrap_or_default(), rest))
}

impl Pending {
    fn pax(&mut self, mut records: &[u8]) -> Result<(), TarError> {
        let decimal = |value: &[u8], what: &str| {
            std::str::from_utf8(value)
                .ok()
                .and_then(|text| text.parse::<u64>().ok())
                .ok_or_else(|| {
                    bad(format!(
                        "an extended header with a {what} that is no number"
                    ))
                })
        };
        while !records.is_empty() {
            let (key, value, rest) = pax_record(records)?;
            records = rest;
            match key {
                b"path" => self.path = Some(value.to_vec()),
                b"linkpath" => self.link = Some(value.to_vec()),
                b"size" => self.size = Some(decimal(value, "size")?),
                b"uid" => self.uid = Some(decimal(value, "uid")?),
                b"gid" => self.gid = Some(decimal(value, "gid")?),
                b"mtime" => {
                    let time = pax_time(value);
                    self.mtime = Some(time.ok_or_else(|| bad("an extended header's time"))?);
                }
                _ => {
                    if let Some(name) = key.strip_prefix(b"SCHILY.xattr.") {
                        self.xattrs.push((name.to_vec(), value.to_vec()));
                    }
                }
            }
        }
        Ok(())
    }
}

fn kind_of(flag: u8, name: &[u8]) -> Result<Kind, TarError> {
    Ok(match flag {
        0 | b'0' | b'7' if name.ends_with(b"/") => Kind::Dir,
        0 | b'0' | b'7' => Kind::File,
        b'1' => Kind::Hardlink,
        b'2' => Kind::Symlink,
        b'3' => Kind::Char,
        b'4' => Kind::Block,
        b'5' => Kind::Dir,
        b'6' => Kind::Fifo,
        b'S' => return Err(bad("a sparse entry: sparse archives are not supported")),
        other => {
            return Err(bad(format!(
                "unhandled tar header type {:?}",
                char::from(other)
            )));
        }
    })
}

impl Reader {
    /// A reader at the start of an archive.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: State::Header,
            held: Vec::new(),
            pending: Pending::default(),
            zero_blocks: 0,
        }
    }

    /// Whether the end marker has been read.
    #[must_use]
    pub fn ended(&self) -> bool {
        matches!(self.state, State::Ended)
    }

    /// Checks that the input may end here: after the end marker, or between two entries.
    ///
    /// # Errors
    /// The input stopped inside a header, a file's content or its padding.
    pub fn finish(&self) -> Result<(), TarError> {
        match self.state {
            State::Ended => Ok(()),
            State::Header if self.held.is_empty() => Ok(()),
            _ => Err(bad("the archive ends in the middle of an entry")),
        }
    }

    /// Takes bytes off the front of `input` until there is something to report. `None` means all of `input`
    /// was taken and more is needed.
    ///
    /// # Errors
    /// A header whose checksum is wrong, a number that is none, an entry type this does not read.
    pub fn next<'a>(&mut self, input: &mut &'a [u8]) -> Result<Option<Event<'a>>, TarError> {
        loop {
            match self.state {
                State::Ended => {
                    *input = &[];
                    return Ok(None);
                }
                State::Close { pad } => {
                    self.state = State::Skip { left: pad as u64 };
                    return Ok(Some(Event::EndOfEntry));
                }
                State::Skip { left: 0 } => self.state = State::Header,
                State::Data { left: 0, pad } => self.state = State::Close { pad },
                _ if input.is_empty() => return Ok(None),
                State::Skip { left } => {
                    let taken = take(input, left).len() as u64;
                    self.state = State::Skip { left: left - taken };
                }
                State::Data { left, pad } => {
                    let bytes = take(input, left);
                    let left = left - bytes.len() as u64;
                    self.state = State::Data { left, pad };
                    return Ok(Some(Event::Data(bytes)));
                }
                State::Meta { kind, left, pad } => {
                    let bytes = take(input, left);
                    self.held.extend_from_slice(bytes);
                    let left = left - bytes.len() as u64;
                    self.state = State::Meta { kind, left, pad };
                    if left == 0 {
                        self.meta(kind)?;
                        self.state = State::Skip { left: pad as u64 };
                    }
                }
                State::Header => {
                    let want = (BLOCK - self.held.len()) as u64;
                    self.held.extend_from_slice(take(input, want));
                    if self.held.len() == BLOCK
                        && let Some(event) = self.header()?
                    {
                        return Ok(Some(event));
                    }
                }
            }
        }
    }

    /// An extended header or a long name has been collected in `held`.
    fn meta(&mut self, kind: Meta) -> Result<(), TarError> {
        let held = std::mem::take(&mut self.held);
        let name = || held.split(|b| *b == 0).next().unwrap_or_default().to_vec();
        match kind {
            Meta::Pax => self.pending.pax(&held)?,
            Meta::LongName => self.pending.path = Some(name()),
            Meta::LongLink => self.pending.link = Some(name()),
        }
        Ok(())
    }

    /// A whole header block is in `held`: what it starts.
    fn header(&mut self) -> Result<Option<Event<'static>>, TarError> {
        let block = std::mem::take(&mut self.held);
        if block.iter().all(|b| *b == 0) {
            self.zero_blocks += 1;
            if self.zero_blocks < 2 {
                return Ok(None);
            }
            self.state = State::Ended;
            return Ok(Some(Event::End));
        }
        self.zero_blocks = 0;
        if number(field(&block, at::CHECKSUM), "checksum")? != checksum(&block) {
            return Err(bad("a header whose checksum is wrong: not a tar archive"));
        }
        let flag = field(&block, at::TYPE).first().copied().unwrap_or(0);
        let size = number(field(&block, at::SIZE), "size")?;
        let pad = super::padding(size);
        let meta = match flag {
            b'x' => Some(Meta::Pax),
            b'L' => Some(Meta::LongName),
            b'K' => Some(Meta::LongLink),
            _ => None,
        };
        if let Some(kind) = meta {
            if size > MOST_META {
                return Err(bad(format!("an extended header of {size} bytes")));
            }
            self.state = State::Meta {
                kind,
                left: size,
                pad,
            };
            if size == 0 {
                self.state = State::Header;
            }
            return Ok(None);
        }
        if flag == b'g' {
            self.state = State::Skip {
                left: size + pad as u64,
            };
            return Ok(None);
        }
        let entry = self.entry(&block, flag, size)?;
        self.state = if entry.kind == Kind::File && entry.size > 0 {
            State::Data {
                left: entry.size,
                pad: super::padding(entry.size),
            }
        } else {
            State::Close { pad: 0 }
        };
        Ok(Some(Event::Entry(Box::new(entry))))
    }

    fn entry(&mut self, block: &[u8], flag: u8, size: u64) -> Result<Entry, TarError> {
        let pending = std::mem::take(&mut self.pending);
        let posix = field(block, at::MAGIC).starts_with(b"ustar\0");
        let mut path = text(block, at::NAME).to_vec();
        let prefix = text(block, at::PREFIX);
        if posix && !prefix.is_empty() {
            path = [prefix, b"/", &path].concat();
        }
        let mut path = pending.path.unwrap_or(path);
        let kind = kind_of(flag, &path)?;
        while path.len() > 1 && path.ends_with(b"/") {
            path.pop();
        }
        if path.is_empty() {
            return Err(bad("an entry with no name"));
        }
        let seconds = number(field(block, at::MTIME), "time")?;
        let mtime = (i64::try_from(seconds).unwrap_or(i64::MAX), 0);
        let (mtime, mtime_nanos) = pending.mtime.unwrap_or(mtime);
        let device = |place| {
            let value = number(field(block, place), "device number")?;
            u32::try_from(value).map_err(|_| bad("a device number too large"))
        };
        let is_device = matches!(kind, Kind::Char | Kind::Block);
        Ok(Entry {
            path,
            kind,
            mode: u32::try_from(number(field(block, at::MODE), "mode")? & 0o7777).unwrap_or(0),
            uid: pending
                .uid
                .map_or_else(|| number(field(block, at::UID), "owner"), Ok)?,
            gid: pending
                .gid
                .map_or_else(|| number(field(block, at::GID), "group"), Ok)?,
            size: if kind == Kind::File {
                pending.size.unwrap_or(size)
            } else {
                0
            },
            mtime,
            mtime_nanos,
            link: pending
                .link
                .unwrap_or_else(|| text(block, at::LINK).to_vec()),
            device: if is_device {
                (device(at::MAJOR)?, device(at::MINOR)?)
            } else {
                (0, 0)
            },
            xattrs: pending.xattrs,
        })
    }
}

/// Takes up to `most` bytes off the front of `input`.
fn take<'a>(input: &mut &'a [u8], most: u64) -> &'a [u8] {
    let count = usize::try_from(most).unwrap_or(usize::MAX).min(input.len());
    let (head, rest) = input.split_at(count);
    *input = rest;
    head
}
