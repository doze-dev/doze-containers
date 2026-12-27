//! Byte streams to clients, shared by the control protocol's stream connections and the Docker socket's
//! hijacked ones: a log read back, an attached process, an exec.

use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::Duration;

use doze_fs::fs::Fs;

use crate::agent::Duplex;
use crate::engine::{Engine, Following, Hub};
use crate::logs::records;
use crate::util::rfc3339_nanos;

/// What of a log to send, and how.
#[derive(Debug, Clone, Copy)]
pub struct LogOptions {
    /// Stay for more while the container runs.
    pub follow: bool,
    /// Only this many records from the end.
    pub tail: Option<u64>,
    /// Put each record's time in front of it.
    pub timestamps: bool,
    /// Only records at or after this time (nanoseconds since the epoch).
    pub since: u64,
    /// Only records before this time; 0 is no limit.
    pub until: u64,
    /// Send standard output.
    pub stdout: bool,
    /// Send standard error.
    pub stderr: bool,
    /// Wrap each record in Docker's 8-byte frame (a container without a terminal); raw otherwise.
    pub framed: bool,
}

impl Default for LogOptions {
    fn default() -> Self {
        Self {
            follow: false,
            tail: None,
            timestamps: false,
            since: 0,
            until: 0,
            stdout: true,
            stderr: true,
            framed: true,
        }
    }
}

/// How long a follower of a sleeping container waits before it looks by itself. Everything it waits for wakes
/// it; this is for a client whose leaving nobody could watch.
const WHILE_ASLEEP: Duration = Duration::from_secs(60);

/// Sends a container's log. `gone` is asked while following: when it says the client has left, this ends.
///
/// # Errors
/// The client's connection or the log's disk.
pub fn send_logs<F: Fs>(
    engine: &Engine<F>,
    id: &str,
    options: &LogOptions,
    out: &mut dyn Write,
    gone: &dyn Fn() -> bool,
) -> io::Result<()> {
    let log = engine.log(id)?;
    let mut position = match options.tail {
        Some(count) => log.tail(count)?,
        None => log.start(),
    };
    let (mut buffer, mut batch) = (Vec::new(), Vec::new());
    loop {
        // Read before anything is looked at: a word to look that comes after this is not slept through.
        let nudges = log.nudges();
        log.read(&mut position, &mut buffer, 1 << 20)?;
        if buffer.is_empty() {
            out.flush()?;
            if !options.follow || gone() {
                return Ok(());
            }
            if !log.wait(position, Duration::from_millis(250)) {
                // Its process has ended and all of it was read. What the follower does next is read from one
                // place, the container's record ([`Engine::log_goes_on`]).
                match engine.log_goes_on(id) {
                    Following::Ended => return Ok(()),
                    // Asleep: it waits on the log itself, with no timer worth the name, for the next process
                    // to write, for the container's end, or for its client to leave (each wakes it).
                    Following::Asleep => log.wait_begun(nudges, WHILE_ASLEEP),
                    // A moment between two states (waking, or an exit not yet recorded): it looks again.
                    Following::Between => log.wait_begun(nudges, Duration::from_millis(50)),
                }
            }
            continue;
        }
        batch.clear();
        for record in records(&buffer) {
            let wanted = if record.stream == 2 {
                options.stderr
            } else {
                options.stdout
            };
            let late = options.until != 0 && record.at_nanos >= options.until;
            if !wanted || record.at_nanos < options.since || late {
                continue;
            }
            let stamp = if options.timestamps {
                format!("{} ", rfc3339_nanos(u128::from(record.at_nanos)))
            } else {
                String::new()
            };
            if options.framed {
                let size = u32::try_from(stamp.len() + record.data.len()).unwrap_or(u32::MAX);
                batch.extend_from_slice(&[record.stream, 0, 0, 0]);
                batch.extend_from_slice(&size.to_be_bytes());
            }
            batch.extend_from_slice(stamp.as_bytes());
            batch.extend_from_slice(record.data);
        }
        out.write_all(&batch)?;
    }
}

/// Which directions of an attachment the client asked for.
#[derive(Debug, Clone, Default)]
pub struct AttachOptions {
    /// The client's bytes go to the process's standard input.
    pub stdin: bool,
    /// The process's output comes back.
    pub output: bool,
    /// The keys that detach the client (Docker's default `ctrl-p,ctrl-q`); none for a client that may not detach.
    pub detach_keys: Vec<u8>,
}

/// Finds a detach sequence in a client's input, as Moby's `escapeProxy` does: the keys of a partial match are held
/// back, and given back if the next byte breaks the match.
#[derive(Debug, Default)]
pub struct Detach {
    keys: Vec<u8>,
    matched: usize,
}

impl Detach {
    /// A matcher for `keys`; with none, nothing ever detaches.
    #[must_use]
    pub fn new(keys: Vec<u8>) -> Self {
        Self { keys, matched: 0 }
    }

    /// Takes a chunk of input; answers the bytes to pass on, and whether the sequence was completed (the bytes
    /// after it are then dropped, as Moby drops them).
    pub fn feed(&mut self, chunk: &[u8]) -> (Vec<u8>, bool) {
        let mut out = Vec::with_capacity(chunk.len());
        for &byte in chunk {
            if self.keys.is_empty() {
                out.push(byte);
                continue;
            }
            if self.keys.get(self.matched) == Some(&byte) {
                self.matched += 1;
                if self.matched == self.keys.len() {
                    return (out, true);
                }
                continue;
            }
            out.extend_from_slice(self.keys.get(..self.matched).unwrap_or_default());
            self.matched = usize::from(self.keys.first() == Some(&byte));
            if self.matched == 0 {
                out.push(byte);
            }
        }
        (out, false)
    }
}

/// What ends a client's connection from the side that reads its input (a detach).
pub type Closer = Box<dyn Fn() + Send + Sync>;

/// One line of the hijacked connections' lifecycle to the daemon's log, when `DOZE_CONTAINERS_TRACE_STREAMS` is set
/// (cheap enough to leave on while a hang is hunted).
#[allow(clippy::print_stderr)] // WHY: the lifecycle goes to the daemon's log
pub fn trace(what: &str, event: &str) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("DOZE_CONTAINERS_TRACE_STREAMS").is_some()) {
        let ms = crate::util::now_ms();
        eprintln!(
            "stream {ms} {:?} {what}: {event}",
            std::thread::current().id()
        );
    }
}

/// Joins a client's connection to a container's process through its hub, until the process's output ends or the
/// client leaves. `to_client` and `from_client` are the two directions of the client's connection.
pub fn attach(
    hub: &Arc<Hub>,
    options: AttachOptions,
    mut to_client: Box<dyn Write + Send>,
    mut from_client: Box<dyn Read + Send>,
    close: Closer,
) {
    let output = options.output.then(|| hub.subscribe());
    if options.stdin {
        let (hub, run) = (Arc::clone(hub), hub.runs());
        let mut detach = Detach::new(options.detach_keys.clone());
        let _ = std::thread::Builder::new()
            .name("attach-in".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let mut chunk = [0u8; 16 * 1024];
                loop {
                    match from_client.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let (pass, detached) = detach.feed(chunk.get(..n).unwrap_or_default());
                            if !hub.write_stdin(run, &pass) {
                                return;
                            }
                            if detached {
                                // The client leaves; the process and its input stay as they are.
                                close();
                                return;
                            }
                        }
                    }
                }
                hub.close_stdin(run);
            });
    }
    let Some(output) = output else {
        return;
    };
    for chunk in output {
        if to_client
            .write_all(&chunk)
            .and_then(|()| to_client.flush())
            .is_err()
        {
            break;
        }
    }
}

/// Joins a client's connection to a process's own stream (an exec) until the process's output ends. The end of
/// the client's bytes is passed on as the end of standard input.
pub fn bridge(
    stream: Box<dyn Duplex>,
    mut to_client: Box<dyn Write + Send>,
    mut from_client: Box<dyn Read + Send>,
    detach_keys: Vec<u8>,
    close: Closer,
    before_close: Box<dyn FnOnce() + Send>,
) {
    let Ok(mut input) = stream.split() else {
        return;
    };
    let mut detach = Detach::new(detach_keys);
    let close = std::sync::Arc::new(close);
    let closer = std::sync::Arc::clone(&close);
    let _ = std::thread::Builder::new()
        .name("exec-in".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut chunk = [0u8; 16 * 1024];
            loop {
                match from_client.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let (pass, detached) = detach.feed(chunk.get(..n).unwrap_or_default());
                        if input.write_all(&pass).is_err() {
                            break;
                        }
                        if detached {
                            closer();
                            return;
                        }
                    }
                }
            }
            trace(
                "exec",
                "client's input ended; half-close sent to the process",
            );
            input.close_write();
        });
    let mut stream = stream;
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if to_client
                    .write_all(chunk.get(..n).unwrap_or_default())
                    .and_then(|()| to_client.flush())
                    .is_err()
                {
                    stream.close();
                    break;
                }
            }
        }
    }
    // What the client asks right after the end (the exit code) must be known before it sees the end.
    before_close();
    trace("exec", "output ended; closing the client's connection");
    // The process's output has ended: the client's connection is closed both ways, as Moby closes it. Without
    // this the thread above kept reading a client that sends nothing more (no `-i`), the connection stayed open,
    // and `docker exec` waited for ever (seen: `docker exec web nginx -v`, 9 hours).
    close();
}
