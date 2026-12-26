//! The records of an archive's extended headers (PAX): what a layer says of a file beside its header, its extended
//! attributes among them. `setcap` keeps what a program may do in one of those, `security.capability`: the only one that
//! the guest sends of a container's files (`docker cp`, `docker commit`), as Docker does. An image's layer may hold others
//! (`user.*`), and the builder without BuildKit copies those too.
//!
//! The `tar` crate cuts the records at each newline, and an attribute's value is bytes, a newline among them: so they are
//! read here, by the length each begins with.

use std::io;

/// Name and value of a record or attribute.
type Pair = (Vec<u8>, Vec<u8>);
/// Several of them, in their order.
pub(crate) type Pairs = Vec<Pair>;

/// Before an attribute's name.
const XATTR: &str = "SCHILY.xattr.";

/// The records of an extended header: `<length> <name>=<value>\n` each, the length counting all of it. What does not read
/// so ends them.
pub(crate) fn records(mut bytes: &[u8]) -> Pairs {
    let mut out = Pairs::new();
    while let Some((record, rest)) = first(bytes) {
        out.push(record);
        bytes = rest;
    }
    out
}

/// The first record, and what follows it.
fn first(bytes: &[u8]) -> Option<(Pair, &[u8])> {
    let space = bytes.iter().position(|b| *b == b' ')?;
    let length: usize = std::str::from_utf8(bytes.get(..space)?)
        .ok()?
        .parse()
        .ok()?;
    let text = bytes.get(space + 1..length)?.strip_suffix(b"\n")?;
    let equals = text.iter().position(|b| *b == b'=')?;
    let pair = (
        text.get(..equals)?.to_vec(),
        text.get(equals + 1..)?.to_vec(),
    );
    Some((pair, bytes.get(length..)?))
}

/// The extended attributes among `records`.
pub(crate) fn xattrs(records: &Pairs) -> Pairs {
    let named = |(name, value): &Pair| {
        let name = name.strip_prefix(XATTR.as_bytes())?;
        Some((name.to_vec(), value.clone()))
    };
    records.iter().filter_map(named).collect()
}

/// Writes the extended attributes of the entry that is appended next; nothing when it has none.
///
/// # Errors
/// The archive refuses.
pub(crate) fn append_xattrs<W: io::Write>(
    out: &mut tar::Builder<W>,
    xattrs: &Pairs,
) -> io::Result<()> {
    let named: Vec<(String, &[u8])> = xattrs
        .iter()
        // An attribute whose name is no text has no way to be written; Linux has none of its own.
        .filter_map(|(name, value)| {
            let name = std::str::from_utf8(name).ok()?;
            Some((format!("{XATTR}{name}"), value.as_slice()))
        })
        .collect();
    out.append_pax_extensions(named.iter().map(|(name, value)| (name.as_str(), *value)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn a_value_with_a_newline_in_it_is_read_whole() {
        let value = [1, 0, 0, 2, 10, 4, b'=', 0, 10].to_vec();
        let mut bytes = b"20 mtime=1700000000\n".to_vec();
        let length = 2 + 1 + XATTR.len() + 19 + 1 + value.len() + 1;
        bytes.extend(format!("{length} {XATTR}security.capability=").bytes());
        bytes.extend(&value);
        bytes.push(b'\n');
        let read = records(&bytes);
        assert_eq!(read.len(), 2, "{read:?}");
        assert_eq!(
            xattrs(&read),
            vec![(b"security.capability".to_vec(), value)]
        );
    }

    #[test]
    fn what_is_no_record_ends_them_and_nothing_panics() {
        for odd in [
            &b""[..],
            b"5",
            b"0 a=b\n",
            b"3 a=b\n",
            b"99 a=b\n",
            b"6 a=b",
            b"5 abc\n",
            b"18446744073709551615 a=b\n",
        ] {
            assert_eq!(records(odd), Pairs::new(), "{odd:?}");
        }
        assert_eq!(records(b"6 a=b\n7 a=b\n").len(), 1);
    }
}
