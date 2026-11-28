//! The engine's side of the channel, small and blocking: what the tests and the VM harness drive the agent with.
//!
//! A [`Client`] sends requests and waits for their answers, and meanwhile keeps everything else the agent says:
//! each process's output by ticket, and each exit. It speaks the temporary console framing of [`crate::mux`]; the
//! engine proper will have its own client once the transport is vsock.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, Capabilities, Event, Frame, Op, Request};
use doze_containers_proto::wire::{self, Decoder};
use doze_containers_proto::{ErrorCode, Fault, GUEST_PROTO, Hello, StreamTicket};

use crate::mux::{self, Channel, Line};

/// How a process ended, as the agent reported it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exit {
    /// The exit code (128 plus the signal for a kill).
    pub code: i32,
    /// Whether the kernel killed it for memory.
    pub oom: bool,
}

/// What one process has printed so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Output {
    /// Standard output.
    pub stdout: Vec<u8>,
    /// Standard error.
    pub stderr: Vec<u8>,
    /// How many of its output streams have ended.
    pub ended: u8,
    /// When its first byte arrived.
    pub first_byte: Option<Instant>,
}

/// The engine's end of one agent.
pub struct Client<W> {
    writer: W,
    lines: Receiver<io::Result<Vec<u8>>>,
    decoder: Decoder,
    next_id: u64,
    /// How long any one wait may last.
    pub patience: Duration,
    /// The agent's hello, once seen.
    pub hello: Option<Hello>,
    /// The agent's capabilities, once it is ready.
    pub ready: Option<Capabilities>,
    /// What the agent said it lacks, if it answered `not-ready`: the missing features and the fault.
    pub not_ready: Option<(Vec<String>, Fault)>,
    /// When the `ready` frame arrived.
    pub ready_at: Option<Instant>,
    answers: BTreeMap<u64, Result<Answer, Fault>>,
    /// Output by ticket.
    pub output: BTreeMap<String, Output>,
    /// Exits by ticket.
    pub exits: BTreeMap<String, Exit>,
    /// The levels of the `pressure` events seen, in order.
    pub pressure: Vec<String>,
    /// Lines that were neither frames nor streams (kernel messages, the agent's log).
    pub noise: Vec<String>,
    /// Noise lines that start with `!` (a harness's own markers, such as `!vm-start`), with when each arrived.
    pub marks: Vec<(String, Instant)>,
}

impl<W> std::fmt::Debug for Client<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("next_id", &self.next_id)
            .finish_non_exhaustive()
    }
}

fn timed_out(what: &str) -> Fault {
    Fault::new(
        ErrorCode::Cancelled,
        format!("timed out waiting for {what}"),
    )
}

impl<W: Write> Client<W> {
    /// A client that reads the agent from `reader` (on a thread of its own) and writes to it through `writer`.
    pub fn new(reader: impl Read + Send + 'static, writer: W) -> Self {
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            let mut reader = reader;
            let mut buffer = vec![0u8; 64 * 1024];
            loop {
                let chunk = match reader.read(&mut buffer) {
                    Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
                    Ok(read) => Ok(buffer.get(..read).unwrap_or_default().to_vec()),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => Err(e),
                };
                let last = chunk.is_err();
                if sender.send(chunk).is_err() || last {
                    return;
                }
            }
        });
        Self {
            writer,
            lines,
            decoder: Decoder::new(),
            next_id: 1,
            patience: Duration::from_secs(60),
            hello: None,
            ready: None,
            not_ready: None,
            ready_at: None,
            answers: BTreeMap::new(),
            output: BTreeMap::new(),
            exits: BTreeMap::new(),
            pressure: Vec::new(),
            noise: Vec::new(),
            marks: Vec::new(),
        }
    }

    /// Swaps the writer, returning the old one: dropping that is how a caller closes the channel to the agent
    /// while still reading what the agent says.
    pub fn replace_writer(&mut self, writer: W) -> W {
        std::mem::replace(&mut self.writer, writer)
    }

    fn take_line(&mut self, line: &[u8], now: Instant) {
        match mux::classify(line) {
            Line::Json(json) => match wire::decode::<Frame>(&json) {
                Ok(Frame::Ready(capabilities)) => {
                    self.ready = Some(capabilities);
                    self.ready_at = Some(now);
                }
                Ok(Frame::NotReady { missing, fault }) => self.not_ready = Some((missing, fault)),
                Ok(Frame::Ok { id, answer }) => drop(self.answers.insert(id, Ok(answer))),
                Ok(Frame::Err { id, fault }) => drop(self.answers.insert(id, Err(fault))),
                Ok(Frame::Event(Event::Exited {
                    stdio,
                    exit_code,
                    oom,
                    ..
                })) => {
                    self.exits.insert(
                        stdio.0,
                        Exit {
                            code: exit_code,
                            oom,
                        },
                    );
                }
                Ok(Frame::Event(Event::Pressure { level })) => self.pressure.push(level),
                Err(_) => match wire::decode::<Hello>(&json) {
                    Ok(hello) => self.hello = Some(hello),
                    Err(_) => self.noise.push(String::from_utf8_lossy(&json).into_owned()),
                },
            },
            Line::Data {
                ticket,
                channel,
                bytes,
            } => {
                let output = self.output.entry(ticket).or_default();
                output.first_byte.get_or_insert(now);
                match channel {
                    Channel::Stderr => output.stderr.extend(bytes),
                    Channel::Stdout | Channel::Stdin => output.stdout.extend(bytes),
                }
            }
            Line::End { ticket, .. } => self.output.entry(ticket).or_default().ended += 1,
            Line::Noise => {
                let text = String::from_utf8_lossy(line).into_owned();
                if text.starts_with('!') {
                    self.marks.push((text, now));
                } else if !text.is_empty() {
                    self.noise.push(text);
                }
            }
        }
    }

    /// Reads from the agent until `done` says so, for at most [`Client::patience`].
    ///
    /// # Errors
    /// The wait timed out, or the channel closed; the fault says which, and what was being waited for.
    pub fn until(&mut self, what: &str, mut done: impl FnMut(&Self) -> bool) -> Result<(), Fault> {
        let deadline = Instant::now() + self.patience;
        while !done(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            let chunk = match self.lines.recv_timeout(left) {
                Ok(Ok(chunk)) => chunk,
                Ok(Err(e)) => {
                    return Err(Fault::new(
                        ErrorCode::Cancelled,
                        format!("the agent's channel closed while waiting for {what}: {e}"),
                    ));
                }
                Err(RecvTimeoutError::Timeout) => return Err(timed_out(what)),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(Fault::new(
                        ErrorCode::Cancelled,
                        format!("the agent's channel closed while waiting for {what}"),
                    ));
                }
            };
            let now = Instant::now();
            let mut lines = Vec::new();
            self.decoder
                .push(&chunk, |line| lines.extend(line.ok().map(<[u8]>::to_vec)));
            for line in lines {
                self.take_line(&line, now);
            }
        }
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), Fault> {
        let sent = self
            .writer
            .write_all(bytes)
            .and_then(|()| self.writer.flush());
        sent.map_err(|e| Fault::new(ErrorCode::Cancelled, format!("writing to the agent: {e}")))
    }

    /// Sends the engine's hello and waits for the agent's `ready`.
    ///
    /// # Errors
    /// The agent refused (a kernel that lacks a feature, a protocol it does not speak), or did not answer.
    pub fn handshake(&mut self) -> Result<Capabilities, Fault> {
        let hello = Hello {
            proto: GUEST_PROTO,
            peer: "engine".to_owned(),
            version: String::new(),
            stream: None,
        };
        self.write(&wire::encode(&hello)?)?;
        self.until("the agent's ready frame", |c| {
            c.ready.is_some() || c.not_ready.is_some() || c.answers.contains_key(&0)
        })?;
        if let Some((_, fault)) = &self.not_ready {
            return Err(fault.clone());
        }
        // An error no request asked for (id 0): the agent could not read our hello, or speaks another protocol.
        if let Some(Err(fault)) = self.answers.remove(&0) {
            return Err(fault);
        }
        self.ready
            .clone()
            .ok_or_else(|| timed_out("the agent's ready frame"))
    }

    /// Sends one request and waits for its answer.
    ///
    /// # Errors
    /// The agent's fault, or no answer in time.
    pub fn call(&mut self, op: Op) -> Result<Answer, Fault> {
        let id = self.next_id;
        self.next_id += 1;
        self.write(&wire::encode(&Request { id, op })?)?;
        self.until(&format!("the answer to request {id}"), |c| {
            c.answers.contains_key(&id)
        })?;
        self.answers
            .remove(&id)
            .unwrap_or_else(|| Err(timed_out("an answer")))
    }

    /// Waits until the process of `ticket` has ended and its output streams have too.
    ///
    /// # Errors
    /// It did not end in time.
    pub fn wait_exit(&mut self, ticket: &StreamTicket, streams: u8) -> Result<Exit, Fault> {
        let key = ticket.0.clone();
        self.until(&format!("the exit of {key}"), |c| {
            c.exits.contains_key(&key) && c.output.get(&key).map_or(0, |o| o.ended) >= streams
        })?;
        self.exits
            .get(&key)
            .copied()
            .ok_or_else(|| timed_out("an exit"))
    }

    /// Waits until the output of `ticket` (both streams together) satisfies `found`.
    ///
    /// # Errors
    /// It did not in time.
    pub fn wait_output(
        &mut self,
        ticket: &StreamTicket,
        found: impl Fn(&Output) -> bool,
    ) -> Result<(), Fault> {
        let key = ticket.0.clone();
        self.until(&format!("output of {key}"), |c| {
            c.output.get(&key).is_some_and(&found)
        })
    }

    /// What `ticket`'s standard output holds so far, as text.
    #[must_use]
    pub fn stdout(&self, ticket: &StreamTicket) -> String {
        self.output
            .get(&ticket.0)
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    }

    /// What `ticket`'s standard error holds so far, as text.
    #[must_use]
    pub fn stderr(&self, ticket: &StreamTicket) -> String {
        self.output
            .get(&ticket.0)
            .map(|o| String::from_utf8_lossy(&o.stderr).into_owned())
            .unwrap_or_default()
    }

    /// Sends bytes to a process's standard input.
    ///
    /// # Errors
    /// The channel failed.
    pub fn input(&mut self, ticket: &StreamTicket, bytes: &[u8]) -> Result<(), Fault> {
        self.write(&mux::data_lines(&ticket.0, Channel::Stdin, bytes))
    }

    /// Closes a process's standard input.
    ///
    /// # Errors
    /// The channel failed.
    pub fn close_input(&mut self, ticket: &StreamTicket) -> Result<(), Fault> {
        self.write(&mux::end_line(&ticket.0, Channel::Stdin))
    }
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
