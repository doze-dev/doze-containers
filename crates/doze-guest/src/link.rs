//! The control channel behind a trait, so that vsock replaces the console without touching anything else.
//!
//! [`Link`] is what the agent reads: protocol frames, and the bytes the engine sends to a process's standard
//! input. [`Sink`] is what it writes: frames, and each process's output. [`MuxLink`] is the first implementation,
//! for one byte pipe in each direction (the virtio console in the VM, standard input and output when the agent is
//! a child of the engine on Linux); it multiplexes with [`crate::mux`]. A vsock implementation would accept one
//! connection per ticket and copy bytes with no framing at all.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex, PoisonError};

use doze_containers_proto::wire::Decoder;

use crate::mux::{self, Channel, Line};

/// What arrived from the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Incoming {
    /// One protocol frame: a line of JSON, without its newline.
    Frame(Vec<u8>),
    /// A line too long to be a frame; it was thrown away.
    Oversize,
    /// Bytes for a process's standard input.
    Input {
        /// The process's stream.
        ticket: String,
        /// The bytes.
        bytes: Vec<u8>,
    },
    /// The engine closed a process's standard input.
    InputEnd {
        /// The process's stream.
        ticket: String,
    },
    /// The channel is gone.
    Closed,
}

/// The reading half of the control channel.
pub trait Link {
    /// Waits for the next thing from the engine.
    ///
    /// # Errors
    /// The channel failed; the agent treats it as closed.
    fn recv(&mut self) -> io::Result<Incoming>;
}

/// The writing half of the control channel. Shared by every thread that reports something.
pub trait Sink: Send + Sync {
    /// Sends one protocol frame; `line` ends with its newline.
    ///
    /// # Errors
    /// The channel failed.
    fn frame(&self, line: &[u8]) -> io::Result<()>;

    /// Sends bytes of a process's output.
    ///
    /// # Errors
    /// The channel failed.
    fn output(&self, ticket: &str, channel: Channel, bytes: &[u8]) -> io::Result<()>;

    /// Says that one of a process's output streams ended.
    ///
    /// # Errors
    /// The channel failed.
    fn output_end(&self, ticket: &str, channel: Channel) -> io::Result<()>;
}

/// A [`Sink`] over one writer, with the temporary framing of [`crate::mux`]. Each call is one whole write under a
/// lock, so lines from different threads never mix.
pub struct MuxSink<W> {
    writer: Mutex<W>,
}

impl<W> fmt::Debug for MuxSink<W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MuxSink")
    }
}

impl<W: Write> MuxSink<W> {
    /// A sink that writes to `writer`.
    pub fn new(writer: W) -> Self {
        Self {
            writer: Mutex::new(writer),
        }
    }

    fn write(&self, bytes: &[u8]) -> io::Result<()> {
        let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        writer.write_all(bytes)?;
        writer.flush()
    }
}

impl<W: Write + Send> Sink for MuxSink<W> {
    fn frame(&self, line: &[u8]) -> io::Result<()> {
        self.write(line)
    }

    fn output(&self, ticket: &str, channel: Channel, bytes: &[u8]) -> io::Result<()> {
        self.write(&mux::data_lines(ticket, channel, bytes))
    }

    fn output_end(&self, ticket: &str, channel: Channel) -> io::Result<()> {
        self.write(&mux::end_line(ticket, channel))
    }
}

/// A [`Link`] over one reader, with the temporary framing of [`crate::mux`].
pub struct MuxLink<R> {
    reader: R,
    decoder: Decoder,
    ready: VecDeque<Incoming>,
}

impl<R> fmt::Debug for MuxLink<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MuxLink")
            .field("ready", &self.ready.len())
            .finish_non_exhaustive()
    }
}

impl<R: Read> MuxLink<R> {
    /// A link that reads from `reader`.
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            decoder: Decoder::new(),
            ready: VecDeque::new(),
        }
    }
}

fn incoming(line: Line) -> Option<Incoming> {
    match line {
        Line::Json(frame) => Some(Incoming::Frame(frame)),
        Line::Data {
            ticket,
            channel: Channel::Stdin,
            bytes,
        } => Some(Incoming::Input { ticket, bytes }),
        Line::End {
            ticket,
            channel: Channel::Stdin,
        } => Some(Incoming::InputEnd { ticket }),
        // Output channels only travel the other way, and noise is noise.
        Line::Data { .. } | Line::End { .. } | Line::Noise => None,
    }
}

impl<R: Read> Link for MuxLink<R> {
    fn recv(&mut self) -> io::Result<Incoming> {
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            if let Some(next) = self.ready.pop_front() {
                return Ok(next);
            }
            let read = match self.reader.read(&mut buffer) {
                Ok(0) => return Ok(Incoming::Closed),
                Ok(read) => read,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            let ready = &mut self.ready;
            self.decoder
                .push(buffer.get(..read).unwrap_or_default(), |line| match line {
                    Ok(line) => ready.extend(incoming(mux::classify(line))),
                    Err(_) => ready.push_back(Incoming::Oversize),
                });
        }
    }
}

/// A sink for tests and for callers that collect: everything sent, in order.
#[derive(Debug, Default)]
pub struct Recorder {
    /// Each call as the bytes [`MuxSink`] would have written.
    pub sent: Mutex<Vec<u8>>,
}

impl Sink for Recorder {
    fn frame(&self, line: &[u8]) -> io::Result<()> {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(line);
        Ok(())
    }

    fn output(&self, ticket: &str, channel: Channel, bytes: &[u8]) -> io::Result<()> {
        self.frame(&mux::data_lines(ticket, channel, bytes))
    }

    fn output_end(&self, ticket: &str, channel: Channel) -> io::Result<()> {
        self.frame(&mux::end_line(ticket, channel))
    }
}

/// A shared sink, as the agent's threads hold it.
pub type SharedSink = Arc<dyn Sink>;

#[cfg(test)]
mod tests {
    use super::*;

    /// A reader that hands out its bytes `step` at a time.
    struct Trickle(Vec<u8>, usize, usize);

    impl Read for Trickle {
        fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
            let end = (self.1 + self.2).min(self.0.len());
            let part = &self.0[self.1..end];
            into[..part.len()].copy_from_slice(part);
            self.1 = end;
            Ok(part.len())
        }
    }

    #[test]
    fn frames_and_input_come_out_in_order_however_the_bytes_arrive() {
        let mut wire = b"{\"proto\":1,\"peer\":\"engine\"}\r\n".to_vec();
        wire.extend(mux::data_lines("t", Channel::Stdin, b"ls\n"));
        wire.extend_from_slice(b"noise\n");
        wire.extend(mux::data_lines("t", Channel::Stdout, b"not for the agent"));
        wire.extend(mux::end_line("t", Channel::Stdin));
        wire.extend_from_slice(b"{\"id\":1,\"op\":\"stats\"}\n");
        for step in [1, 2, 3, 7, 1000] {
            let mut link = MuxLink::new(Trickle(wire.clone(), 0, step));
            let mut got = Vec::new();
            loop {
                match link.recv().unwrap() {
                    Incoming::Closed => break,
                    other => got.push(other),
                }
            }
            assert_eq!(
                got,
                vec![
                    Incoming::Frame(b"{\"proto\":1,\"peer\":\"engine\"}".to_vec()),
                    Incoming::Input {
                        ticket: "t".into(),
                        bytes: b"ls\n".to_vec()
                    },
                    Incoming::InputEnd { ticket: "t".into() },
                    Incoming::Frame(b"{\"id\":1,\"op\":\"stats\"}".to_vec()),
                ],
                "step {step}"
            );
        }
    }

    #[test]
    fn an_over_long_line_is_reported_and_the_next_one_still_reads() {
        let mut wire = vec![b'{'; doze_containers_proto::wire::MAX_LINE + 10];
        wire.extend_from_slice(b"\n{}\n");
        let mut link = MuxLink::new(Trickle(wire, 0, 50_000));
        assert_eq!(link.recv().unwrap(), Incoming::Oversize);
        assert_eq!(link.recv().unwrap(), Incoming::Frame(b"{}".to_vec()));
        assert_eq!(link.recv().unwrap(), Incoming::Closed);
    }

    #[test]
    fn the_sink_writes_whole_lines() {
        let sink = MuxSink::new(Vec::new());
        sink.frame(b"{}\n").unwrap();
        sink.output("t", Channel::Stderr, b"hi").unwrap();
        sink.output_end("t", Channel::Stderr).unwrap();
        let written = sink.writer.lock().unwrap().clone();
        assert_eq!(written, b"{}\n~et aGk=\n~Et\n");
    }
}
