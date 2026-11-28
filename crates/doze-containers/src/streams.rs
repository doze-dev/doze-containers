//! Byte streams to clients, shared by the control protocol's stream connections and the Docker socket's
//! hijacked ones: a log read back, an attached process, an exec.

use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::Duration;

use doze_fs::fs::Fs;

use crate::agent::Duplex;
use crate::engine::{Engine, Hub};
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
        log.read(&mut position, &mut buffer, 1 << 20)?;
        if buffer.is_empty() {
            out.flush()?;
            if !options.follow || gone() || !log.wait(position, Duration::from_millis(250)) {
                return Ok(());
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
#[derive(Debug, Clone, Copy)]
pub struct AttachOptions {
    /// The client's bytes go to the process's standard input.
    pub stdin: bool,
    /// The process's output comes back.
    pub output: bool,
}

/// Joins a client's connection to a container's process through its hub, until the process's output ends or the
/// client leaves. `to_client` and `from_client` are the two directions of the client's connection.
pub fn attach(
    hub: &Arc<Hub>,
    options: AttachOptions,
    mut to_client: Box<dyn Write + Send>,
    mut from_client: Box<dyn Read + Send>,
) {
    let output = options.output.then(|| hub.subscribe());
    if options.stdin {
        let hub = Arc::clone(hub);
        let _ = std::thread::Builder::new()
            .name("attach-in".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let mut chunk = [0u8; 16 * 1024];
                loop {
                    match from_client.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => hub.write_stdin(chunk.get(..n).unwrap_or_default()),
                    }
                }
                hub.close_stdin();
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
) {
    let Ok(mut input) = stream.split() else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("exec-in".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut chunk = [0u8; 16 * 1024];
            loop {
                match from_client.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if input.write_all(chunk.get(..n).unwrap_or_default()).is_err() {
                            break;
                        }
                    }
                }
            }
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
}
