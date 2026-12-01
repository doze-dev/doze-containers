//! HTTP/1.1 on a Unix socket, as much of it as the Docker Engine API uses.
//!
//! Our own, about three hundred lines, because the API needs two things a general server makes hard: a
//! connection handed over whole after `Upgrade: tcp` (attach and exec), and no runtime under it (the daemon is
//! threads and blocking I/O). It does keep-alive, pipelined requests, request bodies with a `Content-Length` or
//! in chunks, `Expect: 100-continue`, answers with a length or in chunks, and the hijack. The parsing is in
//! pure functions ([`parse_head`], [`Body`]) so that the tests can cut the bytes anywhere.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;

use doze_dockerapi::stream::ChunkedDecoder;

/// The longest request head read.
pub const MAX_HEAD: usize = 64 * 1024;
/// The longest request body read: build contexts and image tarballs are not taken by this engine, and every
/// body it does take is JSON.
pub const MAX_BODY: usize = 16 * 1024 * 1024;

/// A request's first line and headers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Head {
    /// `GET`, `POST`, ...
    pub method: String,
    /// The request target, as sent.
    pub target: String,
    /// Header names (as sent) and values (trimmed).
    pub headers: Vec<(String, String)>,
}

impl Head {
    /// A header's value, whatever case its name was sent in.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Whether the client asked to take the connection over (`Connection: Upgrade`, `Upgrade: tcp`).
    #[must_use]
    pub fn upgrade(&self) -> bool {
        self.header("upgrade").is_some()
            && self
                .header("connection")
                .is_some_and(|c| c.to_ascii_lowercase().contains("upgrade"))
    }
}

/// Why a request could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HttpError {
    /// Not HTTP/1.x, or a header line without a colon.
    #[error("malformed request: {0}")]
    Malformed(&'static str),
    /// The head or the body is longer than this server reads.
    #[error("{0} too large")]
    TooLarge(&'static str),
}

/// Reads a request head from the front of `bytes`: `None` while it is not all there, else the head and how many
/// bytes it took.
///
/// # Errors
/// A head that is not HTTP/1.x or is over [`MAX_HEAD`].
pub fn parse_head(bytes: &[u8]) -> Result<Option<(Head, usize)>, HttpError> {
    let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
        return if bytes.len() > MAX_HEAD {
            Err(HttpError::TooLarge("request head"))
        } else {
            Ok(None)
        };
    };
    let text = std::str::from_utf8(bytes.get(..end).unwrap_or_default())
        .map_err(|_| HttpError::Malformed("not text"))?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(target), Some(version)) = (first.next(), first.next(), first.next())
    else {
        return Err(HttpError::Malformed("request line"));
    };
    if !version.starts_with("HTTP/1.") || method.is_empty() {
        return Err(HttpError::Malformed("not HTTP/1.x"));
    }
    let mut headers = Vec::new();
    for line in lines {
        let (name, value) = line
            .split_once(':')
            .ok_or(HttpError::Malformed("header line"))?;
        headers.push((name.trim().to_owned(), value.trim().to_owned()));
    }
    Ok(Some((
        Head {
            method: method.to_owned(),
            target: target.to_owned(),
            headers,
        },
        end + 4,
    )))
}

/// A request body being read: by its length, in chunks, or not there.
#[derive(Debug)]
pub enum Body {
    /// No body.
    None,
    /// This many bytes are still to come.
    Length(usize),
    /// Chunked transfer encoding.
    Chunked(Box<ChunkedDecoder>),
    /// A streamed body of this many bytes still to come (no bound: it is never held in memory).
    Long(u64),
}

impl Body {
    /// How the request with this head sends its body.
    ///
    /// # Errors
    /// A `Content-Length` that is not a number or is over [`MAX_BODY`].
    pub fn of(head: &Head) -> Result<Self, HttpError> {
        if head
            .header("transfer-encoding")
            .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
        {
            return Ok(Self::Chunked(Box::default()));
        }
        match head.header("content-length") {
            None => Ok(Self::None),
            Some(text) => match text.parse::<usize>() {
                Ok(0) => Ok(Self::None),
                Ok(n) if n <= MAX_BODY => Ok(Self::Length(n)),
                Ok(_) => Err(HttpError::TooLarge("request body")),
                Err(_) => Err(HttpError::Malformed("Content-Length")),
            },
        }
    }

    /// Whether the whole body has been read.
    #[must_use]
    pub fn done(&self) -> bool {
        match self {
            Self::None | Self::Length(0) | Self::Long(0) => true,
            Self::Length(_) | Self::Long(_) => false,
            Self::Chunked(decoder) => decoder.is_done(),
        }
    }

    /// Takes body bytes from the front of `input` into `out`; says how many bytes of `input` were the body's.
    ///
    /// # Errors
    /// Chunks that are not chunks, or a body over [`MAX_BODY`].
    pub fn push(&mut self, input: &[u8], out: &mut Vec<u8>) -> Result<usize, HttpError> {
        let used = match self {
            Self::None => 0,
            Self::Length(left) => {
                let take = (*left).min(input.len());
                out.extend_from_slice(input.get(..take).unwrap_or_default());
                *left -= take;
                take
            }
            Self::Chunked(decoder) => decoder
                .push(input, out)
                .map_err(|_| HttpError::Malformed("chunked body"))?,
            Self::Long(left) => {
                let take = usize::try_from(*left)
                    .unwrap_or(usize::MAX)
                    .min(input.len());
                out.extend_from_slice(input.get(..take).unwrap_or_default());
                *left -= take as u64;
                take
            }
        };
        if out.len() > MAX_BODY {
            Err(HttpError::TooLarge("request body"))
        } else {
            Ok(used)
        }
    }
}

/// A request, read whole.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Request {
    /// Its first line and headers.
    pub head: Head,
    /// Its body.
    pub body: Vec<u8>,
}

/// One client connection.
#[derive(Debug)]
pub struct Conn<S: Read + Write = UnixStream> {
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

impl<S: Read + Write> Conn<S> {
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

    /// The connection underneath.
    pub fn stream(&self) -> &S {
        &self.stream
    }
}

/// A request's body, read as it arrives.
#[derive(Debug)]
pub struct BodyStream<'a, S: Read + Write> {
    conn: &'a mut Conn<S>,
    framing: Body,
    ready: Vec<u8>,
    at: usize,
}

impl<S: Read + Write> BodyStream<'_, S> {
    /// Reads and throws away what is left of the body, up to `most` bytes; says whether the body ended (the
    /// connection can then take another request).
    pub fn drain(&mut self, most: u64) -> bool {
        io::copy(&mut self.by_ref().take(most), &mut io::sink()).is_ok()
            && self.framing.done()
            && self.at >= self.ready.len()
    }
}

impl<S: Read + Write> Read for BodyStream<'_, S> {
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
