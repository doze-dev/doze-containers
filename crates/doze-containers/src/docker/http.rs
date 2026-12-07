//! HTTP/1.1 on a Unix socket, as much of it as the Docker Engine API uses.
//!
//! Our own, about three hundred lines, because the API needs two things a general server makes hard: a
//! connection handed over whole after `Upgrade: tcp` (attach and exec), and no runtime under it (the daemon is
//! threads and blocking I/O). It does keep-alive, pipelined requests, request bodies with a `Content-Length` or
//! in chunks, `Expect: 100-continue`, answers with a length or in chunks, and the hijack. The parsing is in
//! pure functions (`http/parse.rs`: [`parse_head`], [`Body`]) so that the tests can cut the bytes anywhere.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;

mod parse;
pub use parse::{Body, Head, HttpError, MAX_BODY, MAX_HEAD, parse_head};

/// A request, read whole.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Request {
    /// Its first line and headers.
    pub head: Head,
    /// Its body.
    pub body: Vec<u8>,
}

/// What a connection is read from and written to. [`Stream::await_readable`] is called before each read that
/// may block: a Unix socket waits there in `poll` ([`crate::readable`]: on macOS a blocking read can sleep through
/// the client's half-close); anything else has nothing to do.
pub trait Stream: Read + Write {
    /// Waits until there is something to read, or the end.
    fn await_readable(&self) {}
}

impl Stream for UnixStream {
    fn await_readable(&self) {
        crate::readable::before_read(self);
    }
}

impl Stream for std::net::TcpStream {}

/// One client connection.
#[derive(Debug)]
pub struct Conn<S: Stream = UnixStream> {
    stream: S,
    /// Bytes read from the client and not yet used: the start of the next request, when requests are pipelined.
    pending: Vec<u8>,
}

fn reason(status: u16) -> &'static str {
    match status {
        101 => "UPGRADED",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        405 => "Method Not Allowed",
        416 => "Range Not Satisfiable",
        304 => "Not Modified",
        400 => "Bad Request",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

fn head_bytes(status: u16, headers: &[(&str, String)]) -> Vec<u8> {
    let mut text = format!("HTTP/1.1 {status} {}\r\n", reason(status));
    for (name, value) in headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    text.push_str("\r\n");
    text.into_bytes()
}

impl<S: Stream> Conn<S> {
    /// A connection, with any bytes already read from it.
    pub fn new(stream: S, first: Vec<u8>) -> Self {
        Self {
            stream,
            pending: first,
        }
    }

    fn fill(&mut self) -> io::Result<usize> {
        // Straight into what is held, 64 KiB at most (a body streamed through comes in fewer, larger reads).
        let had = self.pending.len();
        self.pending.resize(had + 64 * 1024, 0);
        self.stream.await_readable();
        let read = self
            .stream
            .read(self.pending.get_mut(had..).unwrap_or_default());
        self.pending.truncate(had + read.as_ref().map_or(0, |n| *n));
        read
    }

    /// The next request; `None` when the client has closed the connection between requests.
    ///
    /// # Errors
    /// The connection fails, ends inside a request, or carries something that is not one.
    pub fn request(&mut self) -> io::Result<Option<Request>> {
        let Some(head) = self.head()? else {
            return Ok(None);
        };
        let body = self.read_body(&head)?;
        Ok(Some(Request { head, body }))
    }

    /// The body of the request whose head was just read, whole, within [`MAX_BODY`].
    ///
    /// # Errors
    /// A body over the bound, chunks that are not chunks, or the connection failing.
    pub fn read_body(&mut self, head: &Head) -> io::Result<Vec<u8>> {
        let bad = |e: HttpError| io::Error::new(io::ErrorKind::InvalidData, e);
        let head = head.clone();
        let mut body = Body::of(&head).map_err(bad)?;
        if !body.done()
            && head
                .header("expect")
                .is_some_and(|v| v.eq_ignore_ascii_case("100-continue"))
        {
            self.stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        }
        let mut bytes = Vec::new();
        while !body.done() {
            if self.pending.is_empty() && self.fill()? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let used = body.push(&self.pending, &mut bytes).map_err(bad)?;
            self.pending.drain(..used);
        }
        Ok(bytes)
    }

    /// The next request's head alone; `None` when the client has closed the connection between requests. The body
    /// is then read with [`Conn::body`], as a stream: for the routes that take more than JSON (a layer pushed
    /// to the registry, an image archive).
    ///
    /// # Errors
    /// The connection fails, ends inside the head, or carries something that is not one.
    pub fn head(&mut self) -> io::Result<Option<Head>> {
        let bad = |e: HttpError| io::Error::new(io::ErrorKind::InvalidData, e);
        loop {
            if let Some((head, used)) = parse_head(&self.pending).map_err(bad)? {
                self.pending.drain(..used);
                return Ok(Some(head));
            }
            if self.fill()? == 0 {
                return if self.pending.is_empty() {
                    Ok(None)
                } else {
                    Err(io::ErrorKind::UnexpectedEof.into())
                };
            }
        }
    }

    /// The body of the request whose head was just read, as a stream. The client that expects it is told to go
    /// on first. Nothing is read ahead of the reader: a slow handler holds the client back through the socket.
    ///
    /// # Errors
    /// A `Content-Length` that is not a number, or the connection failing.
    pub fn body(&mut self, head: &Head) -> io::Result<BodyStream<'_, S>> {
        let framing = match head.header("content-length").map(str::parse::<u64>) {
            _ if head
                .header("transfer-encoding")
                .is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) =>
            {
                Body::Chunked(Box::default())
            }
            Some(Ok(n)) => Body::Long(n),
            Some(Err(_)) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    HttpError::Malformed("Content-Length"),
                ));
            }
            None => Body::None,
        };
        if !framing.done()
            && head
                .header("expect")
                .is_some_and(|v| v.eq_ignore_ascii_case("100-continue"))
        {
            self.stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        }
        Ok(BodyStream {
            conn: self,
            framing,
            ready: Vec::new(),
            at: 0,
        })
    }

    /// Sends an answer's head as given, and then `body` to its end (a blob served from the store).
    ///
    /// # Errors
    /// The connection or the body's reader fails.
    pub fn send_stream(
        &mut self,
        status: u16,
        headers: &[(&str, String)],
        body: &mut dyn Read,
    ) -> io::Result<()> {
        self.stream.write_all(&head_bytes(status, headers))?;
        io::copy(body, &mut self.stream)?;
        self.stream.flush()
    }

    /// Sends an answer with a body of known length (`body` is not sent for a `HEAD`, its length is).
    ///
    /// # Errors
    /// The connection fails.
    pub fn send(
        &mut self,
        status: u16,
        headers: &[(&str, String)],
        body: &[u8],
        head_only: bool,
    ) -> io::Result<()> {
        let mut all: Vec<(&str, String)> = headers.to_vec();
        if status != 304 && status != 204 {
            all.push(("Content-Length", body.len().to_string()));
        }
        let mut bytes = head_bytes(status, &all);
        if !head_only && status != 304 && status != 204 {
            bytes.extend_from_slice(body);
        }
        self.stream.write_all(&bytes)?;
        self.stream.flush()
    }

    /// Begins an answer whose body is sent in chunks as it comes; the connection can be used again after
    /// [`Chunked::finish`].
    ///
    /// # Errors
    /// The connection fails.
    pub fn chunked(
        &mut self,
        status: u16,
        headers: &[(&str, String)],
    ) -> io::Result<Chunked<'_, S>> {
        let mut all: Vec<(&str, String)> = headers.to_vec();
        all.push(("Transfer-Encoding", "chunked".to_owned()));
        self.stream.write_all(&head_bytes(status, &all))?;
        self.stream.flush()?;
        Ok(Chunked {
            stream: &mut self.stream,
        })
    }

    /// Hands the connection over as a raw stream: `101 UPGRADED` if the client asked to upgrade, `200 OK`
    /// otherwise (as Docker answers either). Returns the stream and any bytes the client had already sent.
    ///
    /// # Errors
    /// The connection fails.
    pub fn hijack(mut self, upgrade: bool, content_type: &str) -> io::Result<(S, Vec<u8>)> {
        let mut headers = vec![("Content-Type", content_type.to_owned())];
        if upgrade {
            headers.push(("Connection", "Upgrade".to_owned()));
            headers.push(("Upgrade", "tcp".to_owned()));
        }
        self.stream
            .write_all(&head_bytes(if upgrade { 101 } else { 200 }, &headers))?;
        self.stream.flush()?;
        Ok((self.stream, self.pending))
    }

    /// Hands the connection over after `101 Switching Protocols` to `protocol` (BuildKit's `h2c`). Returns the stream
    /// and any bytes the client had already sent.
    ///
    /// # Errors
    /// The connection fails.
    pub fn switch(mut self, protocol: &str) -> io::Result<(S, Vec<u8>)> {
        let headers = [
            ("Connection", "Upgrade".to_owned()),
            ("Upgrade", protocol.to_owned()),
        ];
        self.stream.write_all(&head_bytes(101, &headers))?;
        self.stream.flush()?;
        Ok((self.stream, self.pending))
    }

    /// The connection underneath.
    pub fn stream(&self) -> &S {
        &self.stream
    }
}

/// A request's body, read as it arrives.
#[derive(Debug)]
pub struct BodyStream<'a, S: Stream> {
    conn: &'a mut Conn<S>,
    framing: Body,
    ready: Vec<u8>,
    at: usize,
}

impl<S: Stream> BodyStream<'_, S> {
    /// Reads and throws away what is left of the body, up to `most` bytes; says whether the body ended (the
    /// connection can then take another request).
    pub fn drain(&mut self, most: u64) -> bool {
        io::copy(&mut self.by_ref().take(most), &mut io::sink()).is_ok()
            && self.framing.done()
            && self.at >= self.ready.len()
    }
}

impl<S: Stream> Read for BodyStream<'_, S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.at >= self.ready.len() {
            if self.framing.done() {
                return Ok(0);
            }
            if self.conn.pending.is_empty() && self.conn.fill()? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.ready.clear();
            self.at = 0;
            let window = self.conn.pending.len().min(64 * 1024);
            let used = self
                .framing
                .push(
                    self.conn.pending.get(..window).unwrap_or_default(),
                    &mut self.ready,
                )
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            self.conn.pending.drain(..used);
        }
        let from = self.ready.get(self.at..).unwrap_or_default();
        let n = from.len().min(buf.len());
        if let (Some(to), Some(from)) = (buf.get_mut(..n), from.get(..n)) {
            to.copy_from_slice(from);
        }
        self.at += n;
        Ok(n)
    }
}

/// An answer's body, sent in chunks.
#[derive(Debug)]
pub struct Chunked<'a, S: Write> {
    stream: &'a mut S,
}

impl<S: Write> Chunked<'_, S> {
    /// Ends the body.
    ///
    /// # Errors
    /// The connection fails.
    pub fn finish(self) -> io::Result<()> {
        self.stream.write_all(b"0\r\n\r\n")?;
        self.stream.flush()
    }
}

impl<S: Write> Write for Chunked<'_, S> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        // The chunk's head, its data and its end in one call where the stream can, with no copy of the data.
        let head = format!("{:x}\r\n", data.len()).into_bytes();
        let mut parts = [
            io::IoSlice::new(&head),
            io::IoSlice::new(data),
            io::IoSlice::new(b"\r\n"),
        ];
        let mut left = &mut parts[..];
        while !left.is_empty() {
            match self.stream.write_vectored(left) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => io::IoSlice::advance_slices(&mut left, n),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// Whether the peer of a connection nobody is reading has closed it: a read that would block says it is there.
#[must_use]
pub fn peer_gone(stream: &UnixStream) -> bool {
    if stream.set_nonblocking(true).is_err() {
        return true;
    }
    let mut byte = [0u8; 1];
    let gone = match (&*stream).read(&mut byte) {
        Ok(0) => true,
        Ok(_) => false,
        Err(e) => e.kind() != io::ErrorKind::WouldBlock,
    };
    let _ = stream.set_nonblocking(false);
    gone
}
