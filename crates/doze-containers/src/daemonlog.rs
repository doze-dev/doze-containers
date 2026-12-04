//! The daemon's own log (`doze-containersd --log FILE`), which `doze containers logs [-f]` reads: its standard
//! error, each line stamped with the time, kept in two segments as containers' logs are.
//!
//! ```text
//! FILE     the newest lines
//! FILE.1   the segment before it, when there is one
//! ```
//!
//! When FILE passes half the bound, FILE.1 is replaced by it and a new FILE begins, so the log never holds more
//! than the bound and always its newest half. launchd does not rotate a job's `StandardErrorPath`, which is why
//! the daemon keeps its log itself. A line is `2026-12-04T09:12:44.210Z <what was written>`.
//!
//! The daemon's standard error becomes a pipe ([`start`]) read by one thread ([`pump`]): every `eprintln!` of the
//! engine lands here without the engine knowing, and a write to the log file that fails (a full disk) loses that
//! line and never blocks the daemon.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use crate::util::{now_ms, rfc3339_nanos};

/// The default bound over both segments.
pub const DEFAULT_BYTES: u64 = 8 << 20;
/// The longest line kept whole; a longer one is cut there and goes on in the next.
const MAX_LINE: usize = 16 * 1024;

/// `2026-12-04T09:12:44.210Z`: RFC 3339, UTC, to the millisecond.
fn stamp(at_ms: u64) -> String {
    let full = rfc3339_nanos(u128::from(at_ms) * 1_000_000);
    format!("{}Z", full.get(..23).unwrap_or(&full))
}

/// The two segments, open for appending.
#[derive(Debug)]
pub struct Segments {
    path: PathBuf,
    half: u64,
    file: File,
    written: u64,
}

/// FILE.1 beside FILE.
#[must_use]
pub fn previous(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".1");
    PathBuf::from(name)
}

fn append(path: &Path) -> io::Result<File> {
    File::options().create(true).append(true).open(path)
}

impl Segments {
    /// Opens FILE for appending (making its directory), at most `bound` bytes over both segments. A FILE already
    /// past half the bound is moved to FILE.1 first.
    ///
    /// # Errors
    /// The directory or the file cannot be made.
    pub fn open(path: &Path, bound: u64) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut segments = Self {
            path: path.to_owned(),
            half: (bound / 2).max(1),
            file: append(path)?,
            written: 0,
        };
        segments.written = segments.file.metadata()?.len();
        if segments.written >= segments.half {
            segments.rotate()?;
        }
        Ok(segments)
    }

    fn rotate(&mut self) -> io::Result<()> {
        std::fs::rename(&self.path, previous(&self.path))?;
        self.file = append(&self.path)?;
        self.written = 0;
        Ok(())
    }

    /// Writes one line, stamped with `at_ms`, and moves to a new segment once this one is past half the bound.
    ///
    /// # Errors
    /// The file refuses the write or the rename.
    pub fn write_line(&mut self, at_ms: u64, line: &[u8]) -> io::Result<()> {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let mut record = Vec::with_capacity(line.len() + 26);
        record.extend_from_slice(stamp(at_ms).as_bytes());
        record.push(b' ');
        record.extend_from_slice(line);
        record.push(b'\n');
        self.file.write_all(&record)?;
        self.written += record.len() as u64;
        if self.written >= self.half {
            self.rotate()?;
        }
        Ok(())
    }
}

/// Copies `input` into the log line by line until it ends. A line the file refuses is lost; reading goes on, so
/// whoever writes to `input` is never held up.
pub fn pump(input: impl Read, mut segments: Segments) {
    let mut reader = BufReader::with_capacity(MAX_LINE, input);
    let mut line = Vec::with_capacity(256);
    loop {
        line.clear();
        match reader
            .by_ref()
            .take(MAX_LINE as u64)
            .read_until(b'\n', &mut line)
        {
            Ok(0) => return,
            Ok(_) => {
                let _ = segments.write_line(now_ms(), &line);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

/// Makes this process's standard error the log at `path`: a pipe whose reading end one thread copies into
/// [`Segments`]. Children started with an inherited standard error write there too.
///
/// # Errors
/// The log cannot be opened, or the pipe made.
#[cfg(unix)]
pub fn start(path: &Path, bound: u64) -> io::Result<()> {
    let segments = Segments::open(path, bound)?;
    let (reader, writer) = io::pipe()?;
    rustix::stdio::dup2_stderr(&writer)?;
    drop(writer);
    std::thread::Builder::new()
        .name("log".into())
        .stack_size(64 * 1024)
        .spawn(move || pump(reader, segments))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "doze-daemonlog-{name}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn lines_are_stamped_and_the_log_keeps_its_newest_half_in_two_segments() {
        let dir = dir("rotate");
        let path = dir.join("logs").join("engine.log");
        let segments = Segments::open(&path, 200).unwrap();
        let input: Vec<u8> = (0..18)
            .flat_map(|n| format!("line {n:02}\n").into_bytes())
            .collect();
        pump(&input[..], segments);
        let current = std::fs::read_to_string(&path).unwrap();
        let before = std::fs::read_to_string(previous(&path)).unwrap();
        // Each record is 33 bytes (a 24-byte stamp, a space, 7 bytes, a newline): the fourth passes a segment's
        // 100, so segments hold four, and of 18 the last two are in FILE and the four before them in FILE.1.
        assert_eq!((current.lines().count(), before.lines().count()), (2, 4));
        let last = current.lines().last().unwrap();
        assert!(last.ends_with(" line 17"), "{last}");
        assert!(
            last.starts_with("20") && last.as_bytes()[23] == b'Z',
            "{last}"
        );
        let all: Vec<&str> = before.lines().chain(current.lines()).collect();
        let numbers: Vec<&str> = all.iter().map(|l| &l[l.len() - 2..]).collect();
        assert_eq!(numbers.first(), Some(&"12"));
        assert!(
            numbers.windows(2).all(|w| w[0] < w[1]),
            "in order: {numbers:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_log_past_half_its_bound_at_start_is_moved_aside_first() {
        let dir = dir("reopen");
        let path = dir.join("engine.log");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, vec![b'x'; 600]).unwrap();
        let mut segments = Segments::open(&path, 1000).unwrap();
        segments.write_line(0, b"after\n").unwrap();
        assert_eq!(std::fs::read(previous(&path)).unwrap().len(), 600);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "1970-01-01T00:00:00.000Z after\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_line_longer_than_the_limit_is_cut_and_goes_on_in_the_next() {
        let dir = dir("long");
        let path = dir.join("engine.log");
        let segments = Segments::open(&path, DEFAULT_BYTES).unwrap();
        let mut input = vec![b'y'; MAX_LINE + 10];
        input.push(b'\n');
        pump(&input[..], segments);
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].len(), 25 + 10);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
