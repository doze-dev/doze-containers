//! A small blocking client of the control protocol: what `dzc` and the tests speak to the daemon with.

use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use doze_containers_proto::control::{Answer, Event, Frame, FrameBody, Op, Request};
use doze_containers_proto::{CONTROL_PROTO, ErrorCode, Fault, Hello, StreamTicket, wire};

/// One connection, one request at a time.
#[derive(Debug)]
pub struct Client {
    path: PathBuf,
    stream: UnixStream,
    reader: BufReader<UnixStream>,
    next: u64,
}

fn broken(e: impl std::fmt::Display) -> Fault {
    Fault::new(
        ErrorCode::Internal,
        format!("the connection to the engine failed: {e}"),
    )
}

fn hello(stream: Option<StreamTicket>) -> Hello {
    Hello {
        proto: CONTROL_PROTO,
        peer: "dzc".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        stream,
    }
}

impl Client {
    /// Connects to the daemon's socket and exchanges hellos.
    ///
    /// # Errors
    /// Nothing listens there, or what does speaks another protocol.
    pub fn connect(path: &Path) -> io::Result<Self> {
        let mut stream = UnixStream::connect(path)?;
        stream.write_all(&wire::encode(&hello(None)).map_err(io::Error::other)?)?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        wire::decode::<Hello>(line.as_bytes()).map_err(io::Error::other)?;
        Ok(Self {
            path: path.to_owned(),
            stream,
            reader,
            next: 1,
        })
    }

    fn send(&mut self, op: Op) -> Result<u64, Fault> {
        let id = self.next;
        self.next += 1;
        self.stream
            .write_all(&wire::encode(&Request { id, op })?)
            .map_err(broken)?;
        Ok(id)
    }

    fn frame(&mut self) -> Result<Frame, Fault> {
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(n) if n > 0 => wire::decode(line.as_bytes()),
            Ok(_) => Err(broken("it closed")),
            Err(e) => Err(broken(e)),
        }
    }

    /// Sends a unary request and waits for its answer.
    ///
    /// # Errors
    /// The engine's fault, or `internal` if the connection fails.
    pub fn call(&mut self, op: Op) -> Result<Answer, Fault> {
        let id = self.send(op)?;
        loop {
            let frame = self.frame()?;
            if frame.id != id {
                continue;
            }
            match frame.body {
                FrameBody::Ok(answer) => return Ok(answer),
                FrameBody::Err(fault) => return Err(fault),
                FrameBody::Event(_) | FrameBody::End {} => {}
            }
        }
    }

    /// Sends a stream request and gives every event to `each` until the stream ends or `each` says stop
    /// (`false`), which cancels it.
    ///
    /// # Errors
    /// The engine's fault, or `internal` if the connection fails.
    pub fn stream(&mut self, op: Op, mut each: impl FnMut(Event) -> bool) -> Result<(), Fault> {
        let id = self.send(op)?;
        loop {
            let frame = self.frame()?;
            if frame.id != id {
                continue;
            }
            match frame.body {
                FrameBody::Ok(_) => {}
                FrameBody::Err(fault) => return Err(fault),
                FrameBody::End {} => return Ok(()),
                FrameBody::Event(event) => {
                    if !each(event) {
                        let _ = self.send(Op::Cancel { target: id });
                        return Ok(());
                    }
                }
            }
        }
    }

    /// Opens the byte stream a ticket stands for, on a connection of its own.
    ///
    /// # Errors
    /// The engine refuses the ticket.
    pub fn open(&self, ticket: &StreamTicket) -> io::Result<UnixStream> {
        let mut stream = UnixStream::connect(&self.path)?;
        stream.write_all(&wire::encode(&hello(Some(ticket.clone()))).map_err(io::Error::other)?)?;
        // The engine's answer is one line; it is read a byte at a time so that none of the stream goes with it.
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        while io::Read::read(&mut stream, &mut byte)? == 1 && byte != *b"\n" {
            line.push(byte[0]);
        }
        match wire::decode::<Hello>(&line) {
            Ok(_) => Ok(stream),
            Err(_) => Err(io::Error::other(
                String::from_utf8_lossy(&line).into_owned(),
            )),
        }
    }
}
