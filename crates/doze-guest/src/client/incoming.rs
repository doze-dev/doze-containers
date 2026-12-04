//! What the agent says on the control connection, taken in: frames, answers, events, and the output and ends
//! the stream threads pass on.

use std::time::{Duration, Instant};

use std::sync::mpsc::RecvTimeoutError;

use doze_containers_proto::Fault;
use doze_containers_proto::Hello;
use doze_containers_proto::guest::{Answer, Event, Frame};
use doze_containers_proto::wire;

use super::{Client, Exit, Incoming, gone, timed_out};
use crate::stdcopy::Channel;

impl Client {
    fn arrived(&mut self, what: String) {
        if self.arrivals.len() >= 10_000 {
            self.arrivals.pop_front();
        }
        self.arrivals.push_back(what);
    }

    fn take_frame(&mut self, line: &[u8], now: Instant) {
        match wire::decode::<Frame>(line) {
            Ok(Frame::Ready(capabilities)) => {
                self.ready = Some(capabilities);
                self.ready_at = Some(now);
            }
            Ok(Frame::NotReady { missing, fault }) => self.not_ready = Some((missing, fault)),
            Ok(Frame::Ok { id, answer }) => {
                let started = if matches!(answer, Answer::Started { .. }) {
                    " started"
                } else {
                    ""
                };
                self.arrived(format!("answer {id}{started}"));
                drop(self.answers.insert(id, Ok(answer)));
            }
            Ok(Frame::Err { id, fault }) => drop(self.answers.insert(id, Err(fault))),
            Ok(Frame::Event(Event::Exited {
                stdio,
                exit_code,
                oom,
                dropped_bytes,
                ..
            })) => {
                self.arrived(format!("exited {}", stdio.0));
                self.exits.insert(
                    stdio.0,
                    Exit {
                        code: exit_code,
                        oom,
                        dropped_bytes,
                    },
                );
            }
            Ok(Frame::Event(Event::Pressure { level })) => self.pressure.push(level),
            Ok(Frame::Event(Event::Disk {
                full,
                disk_free_bytes,
                ..
            })) => self.disk.push((full, disk_free_bytes)),
            Ok(Frame::Event(Event::SocketConnection {
                socket,
                stdio,
                container,
            })) => self.socket_connections.push((socket, stdio, container)),
            Err(_) => match wire::decode::<Hello>(line) {
                Ok(hello) => self.hello = Some(hello),
                Err(_) => self.noise.push(String::from_utf8_lossy(line).into_owned()),
            },
        }
    }

    fn take(&mut self, incoming: Incoming, what: &str) -> Result<(), Fault> {
        let now = Instant::now();
        match incoming {
            Incoming::Control(Ok(chunk)) => {
                let mut lines = Vec::new();
                self.decoder
                    .push(&chunk, |line| lines.extend(line.ok().map(<[u8]>::to_vec)));
                for line in lines {
                    self.take_frame(&line, now);
                }
            }
            Incoming::Control(Err(e)) => {
                // Remembered, not returned at once: what the streams still have in flight comes first.
                let why = format!("the control connection closed while waiting for {what}");
                self.closed = Some(gone(&why, e));
            }
            Incoming::Output {
                ticket,
                channel,
                bytes,
                count,
            } => {
                let output = self.output.entry(ticket).or_default();
                output.first_byte.get_or_insert(now);
                output.received += count;
                output.merged.extend(bytes.iter().copied());
                match channel {
                    Channel::Stdout => output.stdout.extend(bytes),
                    Channel::Stderr => output.stderr.extend(bytes),
                }
            }
            Incoming::End { ticket } => {
                self.output.entry(ticket.clone()).or_default().ended = true;
                self.writers.remove(&ticket);
            }
        }
        Ok(())
    }

    /// Takes in what the agent says until `done` says so, for at most [`Client::patience`].
    ///
    /// # Errors
    /// The wait timed out, or the control connection closed; the fault says which, and what was waited for.
    pub fn until(&mut self, what: &str, mut done: impl FnMut(&Self) -> bool) -> Result<(), Fault> {
        let deadline = Instant::now() + self.patience;
        while !done(self) {
            let mut left = deadline.saturating_duration_since(Instant::now());
            if self.closed.is_some() {
                // The agent will say nothing more on the control connection; the streams get a moment to end.
                left = left.min(Duration::from_millis(500));
            }
            match self.incoming.recv_timeout(left) {
                Ok(incoming) => self.take(incoming, what)?,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(self.closed.clone().unwrap_or_else(|| timed_out(what)));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(gone(what, "the client's queue closed"));
                }
            }
        }
        Ok(())
    }
}
