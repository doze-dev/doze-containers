//! Small things with no better home: the clock, random names, time as text.

use std::io::Read;
use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since the Unix epoch.
#[must_use]
pub fn now_ms() -> u64 {
    u64::try_from(now_nanos() / 1_000_000).unwrap_or(u64::MAX)
}

/// Nanoseconds since the Unix epoch.
#[must_use]
pub fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

/// `bytes` random bytes as lowercase hex, from the system's generator.
///
/// # Errors
/// The system has no `/dev/urandom` to read.
pub fn random_hex(bytes: usize) -> std::io::Result<String> {
    let mut raw = vec![0u8; bytes];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut raw)?;
    Ok(hex(&raw))
}

/// Bytes as standard base64 with padding (what Docker's `X-Docker-Container-Path-Stat` header is).
#[must_use]
pub fn base64(raw: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(raw.len().div_ceil(3) * 4);
    for chunk in raw.chunks(3) {
        let bytes = [
            chunk.first().copied().unwrap_or(0),
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = u32::from(bytes[0]) << 16 | u32::from(bytes[1]) << 8 | u32::from(bytes[2]);
        for (i, shift) in [18u32, 12, 6, 0].into_iter().enumerate() {
            let symbol = ALPHABET
                .get(((n >> shift) & 63) as usize)
                .copied()
                .unwrap_or(b'=');
            out.push(if i <= chunk.len() {
                char::from(symbol)
            } else {
                '='
            });
        }
    }
    out
}

/// Bytes as lowercase hex.
#[must_use]
pub fn hex(raw: &[u8]) -> String {
    use std::fmt::Write;
    raw.iter()
        .fold(String::with_capacity(raw.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// A time as Docker writes it: `2026-11-29T00:41:07.123456789Z` (RFC 3339 with nanoseconds, UTC).
#[must_use]
pub fn rfc3339_nanos(unix_nanos: u128) -> String {
    let secs = i64::try_from(unix_nanos / 1_000_000_000).unwrap_or(0);
    let nanos = unix_nanos % 1_000_000_000;
    let (y, mo, d, h, mi, s) = civil(secs);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{nanos:09}Z")
}

/// A time in milliseconds as Docker writes it. Zero is Docker's "never": `0001-01-01T00:00:00Z`.
#[must_use]
pub fn rfc3339_ms(unix_ms: u64) -> String {
    if unix_ms == 0 {
        return "0001-01-01T00:00:00Z".to_owned();
    }
    rfc3339_nanos(u128::from(unix_ms) * 1_000_000)
}

/// Seconds since the epoch as a civil date and time (UTC), by the days-from-civil algorithm run backwards.
fn civil(secs: i64) -> (i64, i64, i64, i64, i64, i64) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, rem / 3600, rem % 3600 / 60, rem % 60)
}

const LEFT: [&str; 16] = [
    "calm", "quiet", "brisk", "amber", "lucid", "merry", "noble", "plain", "rapid", "solid",
    "tidy", "vivid", "warm", "young", "eager", "fair",
];
const RIGHT: [&str; 16] = [
    "otter", "heron", "maple", "cedar", "finch", "ember", "delta", "comet", "birch", "lark",
    "moss", "pike", "quill", "reef", "sage", "wren",
];

/// A name for a container nobody named, from the first two bytes of its id (`calm_otter`), as Docker makes one up.
#[must_use]
pub fn made_up_name(id: &str, attempt: u32) -> String {
    let n = usize::from_str_radix(id.get(..4).unwrap_or("0"), 16).unwrap_or(0) + attempt as usize;
    let left = LEFT.get(n % 16).copied().unwrap_or("calm");
    let right = RIGHT.get(n / 16 % 16).copied().unwrap_or("otter");
    if attempt == 0 {
        format!("{left}_{right}")
    } else {
        format!("{left}_{right}{attempt}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_written_as_docker_writes_them() {
        assert_eq!(rfc3339_ms(0), "0001-01-01T00:00:00Z");
        assert_eq!(rfc3339_nanos(0), "1970-01-01T00:00:00.000000000Z");
        assert_eq!(
            rfc3339_nanos(1_795_893_968_149_000_001),
            "2026-11-28T19:26:08.149000001Z"
        );
        assert_eq!(
            rfc3339_ms(951_782_400_000),
            "2000-02-29T00:00:00.000000000Z"
        );
    }

    #[test]
    fn hex_and_names() {
        assert_eq!(hex(&[0, 255, 16]), "00ff10");
        assert_eq!(
            (base64(b"f"), base64(b"fo"), base64(b"foo"), base64(b"foob")),
            (
                "Zg==".into(),
                "Zm8=".into(),
                "Zm9v".into(),
                "Zm9vYg==".into()
            )
        );
        assert_eq!(made_up_name("0000", 0), "calm_otter");
        assert_ne!(made_up_name("0000", 1), made_up_name("0000", 0));
    }
}
