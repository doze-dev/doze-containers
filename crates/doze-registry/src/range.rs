//! The three range headers of the API: `Range` on a blob download, `Content-Range` on an upload chunk, and the
//! `Range` an upload answers with.

/// What a `Range` header asks for of a blob of a known size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ByteRange {
    /// All of it: no header, one this registry does not understand, or several ranges (which HTTP lets a server ignore).
    Full,
    /// `len` bytes from `start`.
    Partial {
        /// The first byte.
        start: u64,
        /// How many bytes.
        len: u64,
    },
    /// A well-formed range with nothing of the blob in it.
    Unsatisfiable,
}

/// Reads `bytes=a-b`, `bytes=a-` and `bytes=-n` against a blob of `size` bytes.
pub(crate) fn byte_range(header: Option<&str>, size: u64) -> ByteRange {
    let Some(spec) = header.and_then(|h| h.trim().strip_prefix("bytes=")) else {
        return ByteRange::Full;
    };
    let Some((first, last)) = spec.trim().split_once('-') else {
        return ByteRange::Full;
    };
    match (
        number(first),
        number(last),
        first.is_empty(),
        last.is_empty(),
    ) {
        (None, Some(suffix), true, _) => match suffix.min(size) {
            0 => ByteRange::Unsatisfiable,
            len => ByteRange::Partial {
                start: size - len,
                len,
            },
        },
        (Some(start), None, _, true) => within(start, size.saturating_sub(1), size),
        (Some(start), Some(end), ..) if start <= end => within(start, end, size),
        _ => ByteRange::Full,
    }
}

fn within(start: u64, end: u64, size: u64) -> ByteRange {
    if start >= size {
        return ByteRange::Unsatisfiable;
    }
    let end = end.min(size - 1);
    ByteRange::Partial {
        start,
        len: end - start + 1,
    }
}

fn number(text: &str) -> Option<u64> {
    let digits = !text.is_empty() && text.len() <= 19 && text.bytes().all(|b| b.is_ascii_digit());
    if digits { text.parse().ok() } else { None }
}

/// Reads an upload chunk's `Content-Range`: `<start>-<end>`, both inclusive. A `bytes ` in front and a `/total` behind
/// are let through, since some clients send the HTTP form. `None` if it is not that or runs backwards.
pub(crate) fn chunk_range(header: &str) -> Option<(u64, u64)> {
    let spec = header.trim();
    let spec = spec.strip_prefix("bytes ").unwrap_or(spec);
    let spec = spec.split_once('/').map_or(spec, |(range, _)| range);
    let (start, end) = spec.split_once('-')?;
    let (start, end) = (number(start)?, number(end)?);
    (start <= end).then_some((start, end))
}

/// The `Range` of an upload that holds `offset` bytes: `0-<offset - 1>`. An empty upload says `0-0`, as the reference
/// registry does (the spec's form has no way to say "nothing yet").
pub(crate) fn upload_range(offset: u64) -> String {
    format!("0-{}", offset.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_ranges() {
        let partial = |start, len| ByteRange::Partial { start, len };
        assert_eq!(byte_range(None, 10), ByteRange::Full);
        assert_eq!(byte_range(Some("bytes=0-3"), 10), partial(0, 4));
        assert_eq!(byte_range(Some("bytes=4-"), 10), partial(4, 6));
        assert_eq!(byte_range(Some("bytes=-3"), 10), partial(7, 3));
        assert_eq!(byte_range(Some("bytes=-30"), 10), partial(0, 10));
        assert_eq!(byte_range(Some("bytes=5-500"), 10), partial(5, 5));
        assert_eq!(byte_range(Some("bytes=9-9"), 10), partial(9, 1));
        assert_eq!(byte_range(Some("bytes=10-"), 10), ByteRange::Unsatisfiable);
        assert_eq!(
            byte_range(Some("bytes=10-12"), 10),
            ByteRange::Unsatisfiable
        );
        assert_eq!(byte_range(Some("bytes=-0"), 10), ByteRange::Unsatisfiable);
        assert_eq!(byte_range(Some("bytes=0-0"), 0), ByteRange::Unsatisfiable);
        for ignored in [
            "bytes=5-2",
            "bytes=a-b",
            "bytes=0-1,3-4",
            "items=0-1",
            "bytes=",
            "bytes=-",
            "0-3",
        ] {
            assert_eq!(byte_range(Some(ignored), 10), ByteRange::Full, "{ignored}");
        }
        assert_eq!(
            byte_range(Some("bytes=99999999999999999999-"), 10),
            ByteRange::Full
        );
    }

    #[test]
    fn chunk_ranges() {
        assert_eq!(chunk_range("0-9"), Some((0, 9)));
        assert_eq!(chunk_range(" 10-10 "), Some((10, 10)));
        assert_eq!(chunk_range("bytes 5-9/20"), Some((5, 9)));
        for bad in ["", "5", "9-5", "-5", "5-", "a-b", "1-2-3"] {
            assert_eq!(chunk_range(bad), None, "{bad}");
        }
    }

    #[test]
    fn upload_range_is_inclusive() {
        assert_eq!(upload_range(0), "0-0");
        assert_eq!(upload_range(1), "0-0");
        assert_eq!(upload_range(100), "0-99");
    }
}
