//! Small things with no better home: the clock, random names, time as text.

use std::io::Read;
use std::time::{SystemTime, UNIX_EPOCH};

/// Copies `from` to `to` to its end through one buffer of `piece` bytes, for bulk (an archive out of a
/// container): each read is written as it comes, but a read may bring a whole frame of the agent's, where
/// `io::copy` takes 8 KiB at a time (and so sends a client as many chunks).
///
/// # Errors
/// `from`'s or `to`'s.
pub fn copy_bulk(
    from: &mut dyn Read,
    to: &mut dyn std::io::Write,
    piece: usize,
) -> std::io::Result<u64> {
    let mut buffer = vec![0u8; piece.max(1)];
    let mut copied = 0u64;
    loop {
        let have = match from.read(&mut buffer) {
            Ok(0) => return Ok(copied),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        to.write_all(buffer.get(..have).unwrap_or_default())?;
        copied += have as u64;
    }
}

/// Copies `from` to `to` to its end in pieces of `piece` bytes, each filled as far as `from` gives before it is
/// written (large frames to the agent from a client's body that comes 64 KiB at a time), with the writes on a
/// thread of their own: the next piece is read while the last is written (`depth` pieces at most in flight).
/// For an archive sent to the agent, where reading the client and writing the agent each take about as long:
/// filled pieces written on the same thread were slower than 8 KiB writes (256 MiB `docker cp` in: 0.78 s
/// against 0.48 s), pipelined they are faster (0.43 s).
///
/// # Errors
/// `from`'s or `to`'s.
pub fn copy_pipelined(
    from: &mut dyn Read,
    to: &mut (dyn std::io::Write + Send),
    piece: usize,
    depth: usize,
) -> std::io::Result<u64> {
    use std::sync::mpsc;
    std::thread::scope(|scope| {
        // Made here, so that a return from this closure drops the sender and the writer ends.
        let (full_tx, full_rx) = mpsc::sync_channel::<(Vec<u8>, usize)>(depth.max(1));
        let (free_tx, free_rx) = mpsc::channel::<Vec<u8>>();
        let writer = std::thread::Builder::new()
            .name("bulk-write".into())
            .stack_size(128 * 1024)
            .spawn_scoped(scope, move || -> std::io::Result<()> {
                for (buffer, have) in full_rx {
                    to.write_all(buffer.get(..have).unwrap_or_default())?;
                    let _ = free_tx.send(buffer);
                }
                Ok(())
            })?;
        let mut copied = 0u64;
        let mut made = 0;
        let read = loop {
            let mut buffer = match free_rx.try_recv() {
                Ok(buffer) => buffer,
                Err(_) if made <= depth => {
                    made += 1;
                    vec![0u8; piece.max(1)]
                }
                // All are in flight: wait for one (none comes back if the writer failed).
                Err(_) => match free_rx.recv() {
                    Ok(buffer) => buffer,
                    Err(_) => break Ok(()),
                },
            };
            let mut have = 0;
            while have < buffer.len() {
                match from.read(buffer.get_mut(have..).unwrap_or_default()) {
                    Ok(0) => break,
                    Ok(n) => have += n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
            }
            if have == 0 {
                break Ok(());
            }
            copied += have as u64;
            if full_tx.send((buffer, have)).is_err() {
                break Ok(());
            }
        };
        drop(full_tx);
        let wrote = writer
            .join()
            .unwrap_or_else(|_| Err(std::io::Error::other("the writing thread failed")));
        read.and(wrote).map(|()| copied)
    })
}

/// `DOZE_CONTAINERS_TRACE=1`: one line per Docker API request and per agent request on standard error, with
/// microseconds since the daemon started and how long each took. For measurements of where a run's time goes.
pub fn trace(what: std::fmt::Arguments<'_>, began: std::time::Instant) {
    static ON: std::sync::OnceLock<Option<std::time::Instant>> = std::sync::OnceLock::new();
    let Some(epoch) = ON.get_or_init(|| {
        std::env::var_os("DOZE_CONTAINERS_TRACE").map(|_| std::time::Instant::now())
    }) else {
        return;
    };
    #[allow(clippy::print_stderr)] // WHY: a measurement's trace goes to the daemon's log
    {
        eprintln!(
            "trace {:>10} us +{:>6} us {what}",
            began.saturating_duration_since(*epoch).as_micros(),
            began.elapsed().as_micros()
        );
    }
}

/// Whether `trace` writes anything (so a caller can skip formatting).
#[must_use]
pub fn tracing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("DOZE_CONTAINERS_TRACE").is_some())
}

/// What `program` prints when run with `args`, if it ends within `limit`: for a question put to the system
/// (`scutil`, `netstat`) on a road that must not wait on it. A program that takes longer is ended and `None` is
/// the answer, as it is when the program cannot be run or ends with a failure: a program that failed has not
/// answered, whatever it printed, and "nothing printed" must not be read as "nothing there" (a failed
/// `scutil --proxy` read as "no proxy" and sent requests out directly).
#[must_use]
pub fn said_within(program: &str, args: &[&str], limit: std::time::Duration) -> Option<String> {
    use std::process::{Command, Stdio};
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let (tx, said) = std::sync::mpsc::channel();
    // Read as it is written (an answer larger than a pipe holds would stop the program), on a thread, so the
    // wait is bounded: the thread ends when the program's output does, which ending the program brings about.
    let reader = std::thread::Builder::new()
        .name("said".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            let mut text = Vec::new();
            let read = out.read_to_end(&mut text);
            let _ = tx.send(read.map(|_| text));
        });
    let answer = match reader {
        Ok(_) => said.recv_timeout(limit).ok().and_then(Result::ok),
        Err(_) => None,
    };
    if answer.is_none() {
        let _ = child.kill();
    }
    let ended_well = child.wait().is_ok_and(|status| status.success());
    answer
        .filter(|_| ended_well)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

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

    #[cfg(unix)]
    #[test]
    fn a_program_that_answers_in_time_is_heard_and_one_that_does_not_is_ended() {
        let limit = std::time::Duration::from_secs(10);
        assert_eq!(
            said_within("/bin/echo", &["hello"], limit).as_deref(),
            Some("hello\n")
        );
        let began = std::time::Instant::now();
        let brief = std::time::Duration::from_millis(100);
        assert_eq!(said_within("/bin/sleep", &["30"], brief), None);
        assert!(
            began.elapsed() < std::time::Duration::from_secs(5),
            "the wait is the limit, not the program's"
        );
        assert_eq!(said_within("/no/such/program", &[], limit), None);
        let failed = said_within("/bin/sh", &["-c", "echo half; exit 3"], limit);
        assert_eq!(failed, None, "a program that failed has not answered");
    }

    /// A reader that gives at most `most` bytes a read.
    struct Dribble<'a>(&'a [u8], usize);

    impl Read for Dribble<'_> {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let n = self.0.len().min(out.len()).min(self.1);
            out[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    /// A writer that keeps what it is given in pieces, and fails after `fails_after` bytes.
    struct Pieces(Vec<usize>, Vec<u8>, usize);

    impl std::io::Write for Pieces {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            if self.1.len() + data.len() > self.2 {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            self.0.push(data.len());
            self.1.extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_pipelined_copy_writes_filled_pieces_in_order_and_ends_on_a_failed_write() {
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        let mut to = Pieces(Vec::new(), Vec::new(), usize::MAX);
        let copied = copy_pipelined(&mut Dribble(&data, 65_536), &mut to, 256 * 1024, 4).unwrap();
        assert_eq!(copied, data.len() as u64);
        assert_eq!(to.1, data);
        assert!(
            to.0[..to.0.len() - 1].iter().all(|n| *n == 256 * 1024),
            "{:?}",
            to.0
        );
        let mut failing = Pieces(Vec::new(), Vec::new(), 600 * 1024);
        assert!(copy_pipelined(&mut Dribble(&data, 65_536), &mut failing, 256 * 1024, 4).is_err());
    }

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
