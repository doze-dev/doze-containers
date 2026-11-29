//! Writing: an entry's header as bytes. The caller writes the content after it, then [`padding`] zeros, and
//! [`END`] after the last entry.

use super::{BLOCK, Entry, Kind, OCTAL_7, OCTAL_11, TarError, at, bad, checksum};

/// What ends an archive: two blocks of zeros.
pub const END: [u8; 2 * BLOCK] = [0; 2 * BLOCK];

/// How many zero bytes follow `size` bytes of content, to fill its last block.
#[must_use]
pub fn padding(size: u64) -> usize {
    let block = BLOCK as u64;
    usize::try_from((block - size % block) % block).unwrap_or(0)
}

fn put(block: &mut [u8], (start, length): (usize, usize), bytes: &[u8]) {
    if let Some(field) = block.get_mut(start..start + length) {
        for (to, from) in field.iter_mut().zip(bytes) {
            *to = *from;
        }
    }
}

/// A number as zero-filled octal digits with a NUL after them, which is how every writer since v7 has done it.
fn octal(block: &mut [u8], field: (usize, usize), value: u64) {
    let digits = field.1 - 1;
    put(block, field, format!("{value:0digits$o}").as_bytes());
}

/// Where a path divides into ustar's prefix (155 bytes at most) and name (100 at most), at a slash.
fn split(path: &[u8]) -> Option<(&[u8], &[u8])> {
    if path.len() <= at::NAME.1 {
        return Some((&[], path));
    }
    // The slash may not be the path's last byte: a directory's own slash stays in the name.
    let body = path.get(..path.len() - 1)?;
    body.iter()
        .enumerate()
        .filter(|(_, byte)| **byte == b'/')
        .map(|(index, _)| path.split_at(index))
        .map(|(prefix, rest)| (prefix, rest.get(1..).unwrap_or_default()))
        .find(|(prefix, name)| {
            !prefix.is_empty() && prefix.len() <= at::PREFIX.1 && name.len() <= at::NAME.1
        })
}

fn type_flag(kind: Kind) -> u8 {
    match kind {
        Kind::File => b'0',
        Kind::Hardlink => b'1',
        Kind::Symlink => b'2',
        Kind::Char => b'3',
        Kind::Block => b'4',
        Kind::Dir => b'5',
        Kind::Fifo => b'6',
    }
}

/// One PAX record: its own length in decimal (which counts itself), a space, `key=value`, a newline.
fn record(out: &mut Vec<u8>, key: &[u8], value: &[u8]) {
    let body = key.len() + value.len() + 3;
    let digits = |n: usize| n.to_string().len();
    let mut length = body + digits(body);
    if digits(length) != digits(body) {
        length += 1;
    }
    out.extend_from_slice(length.to_string().as_bytes());
    out.push(b' ');
    out.extend_from_slice(key);
    out.push(b'=');
    out.extend_from_slice(value);
    out.push(b'\n');
}

/// A time as PAX writes it: decimal seconds, with a fraction when there are nanoseconds.
fn pax_time(seconds: i64, nanos: u32) -> String {
    let total = i128::from(seconds) * 1_000_000_000 + i128::from(nanos);
    let sign = if total < 0 { "-" } else { "" };
    let (whole, fraction) = (
        total.unsigned_abs() / 1_000_000_000,
        total.unsigned_abs() % 1_000_000_000,
    );
    if fraction == 0 {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{fraction:09}")
    }
}

fn finish(block: &mut [u8]) {
    put(block, at::MAGIC, b"ustar\x0000");
    let sum = checksum(block);
    put(block, at::CHECKSUM, format!("{sum:06o}\0 ").as_bytes());
}

/// The extended header that carries `records`, as an entry of its own before the one it describes.
fn pax_entry(out: &mut Vec<u8>, name: &[u8], records: &[u8]) {
    let mut block = [0u8; BLOCK];
    let mut label = b"PaxHeaders.0/".to_vec();
    let base = name.strip_suffix(b"/").unwrap_or(name);
    label.extend_from_slice(base.rsplit(|b| *b == b'/').next().unwrap_or_default());
    label.truncate(at::NAME.1);
    put(&mut block, at::NAME, &label);
    octal(&mut block, at::MODE, 0o644);
    octal(&mut block, at::UID, 0);
    octal(&mut block, at::GID, 0);
    octal(&mut block, at::SIZE, records.len() as u64);
    octal(&mut block, at::MTIME, 0);
    put(&mut block, at::TYPE, b"x");
    finish(&mut block);
    out.extend_from_slice(&block);
    out.extend_from_slice(records);
    out.resize(out.len() + padding(records.len() as u64), 0);
}

/// What does not fit ustar's fields, as PAX records; and the entry's fields as ustar will hold them.
struct Fitted<'a> {
    records: Vec<u8>,
    prefix: &'a [u8],
    name: &'a [u8],
    link: &'a [u8],
    size: u64,
    uid: u64,
    gid: u64,
    mtime: u64,
}

fn fit<'a>(entry: &'a Entry, path: &'a [u8]) -> Fitted<'a> {
    let mut records = Vec::new();
    let (prefix, name) = split(path).unwrap_or_else(|| {
        record(&mut records, b"path", path);
        (&[], path.get(..at::NAME.1).unwrap_or(path))
    });
    let link = if entry.link.len() > at::LINK.1 {
        record(&mut records, b"linkpath", &entry.link);
        entry.link.get(..at::LINK.1).unwrap_or_default()
    } else {
        &entry.link
    };
    let size = if entry.kind == Kind::File {
        entry.size
    } else {
        0
    };
    let mut number = |key: &[u8], value: u64, most: u64| {
        if value > most {
            record(&mut records, key, value.to_string().as_bytes());
            0
        } else {
            value
        }
    };
    let size = number(b"size", size, OCTAL_11);
    let uid = number(b"uid", entry.uid, OCTAL_7);
    let gid = number(b"gid", entry.gid, OCTAL_7);
    let plain = u64::try_from(entry.mtime).ok().filter(|t| *t <= OCTAL_11);
    if plain.is_none() || entry.mtime_nanos != 0 {
        let time = pax_time(entry.mtime, entry.mtime_nanos);
        record(&mut records, b"mtime", time.as_bytes());
    }
    for (key, value) in &entry.xattrs {
        let mut name = b"SCHILY.xattr.".to_vec();
        name.extend_from_slice(key);
        record(&mut records, &name, value);
    }
    Fitted {
        records,
        prefix,
        name,
        link,
        size,
        uid,
        gid,
        mtime: plain.unwrap_or(0),
    }
}

/// The header of one entry: a PAX extended header first if ustar cannot say all of it, then the ustar block.
///
/// # Errors
/// A path that is empty or holds a NUL, a link target or an attribute's name with a NUL or an `=` in it, an
/// attribute name with a newline, or nanoseconds that are not below a second: none of these can be written
/// so that a reader gets back what was meant.
pub fn header(entry: &Entry) -> Result<Vec<u8>, TarError> {
    if entry.path.is_empty() || entry.path.contains(&0) {
        return Err(bad("an entry's path is empty or holds a NUL"));
    }
    if entry.link.contains(&0) {
        return Err(bad("a link's target holds a NUL"));
    }
    if entry.mtime_nanos >= 1_000_000_000 {
        return Err(bad("an entry's time has a second or more of nanoseconds"));
    }
    let odd = |name: &[u8]| name.is_empty() || name.iter().any(|b| matches!(b, 0 | b'=' | b'\n'));
    if entry.xattrs.iter().any(|(name, _)| odd(name)) {
        return Err(bad("an extended attribute's name cannot be written"));
    }
    let mut path = entry.path.clone();
    if entry.kind == Kind::Dir && !path.ends_with(b"/") {
        path.push(b'/');
    }
    let fitted = fit(entry, &path);
    let mut out = Vec::with_capacity(BLOCK);
    if !fitted.records.is_empty() {
        pax_entry(&mut out, fitted.name, &fitted.records);
    }
    let mut block = [0u8; BLOCK];
    put(&mut block, at::NAME, fitted.name);
    put(&mut block, at::PREFIX, fitted.prefix);
    octal(&mut block, at::MODE, u64::from(entry.mode & 0o7777));
    octal(&mut block, at::UID, fitted.uid);
    octal(&mut block, at::GID, fitted.gid);
    octal(&mut block, at::SIZE, fitted.size);
    octal(&mut block, at::MTIME, fitted.mtime);
    put(&mut block, at::TYPE, &[type_flag(entry.kind)]);
    put(&mut block, at::LINK, fitted.link);
    if matches!(entry.kind, Kind::Char | Kind::Block) {
        octal(&mut block, at::MAJOR, u64::from(entry.device.0));
        octal(&mut block, at::MINOR, u64::from(entry.device.1));
    }
    finish(&mut block);
    out.extend_from_slice(&block);
    Ok(out)
}
