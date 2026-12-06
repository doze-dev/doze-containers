//! A request and a response with no transport under them: whatever listens on a socket turns its bytes into a
//! [`Request`], calls `Registry::handle`, and writes the [`Response`] back.

use std::fmt;
use std::io::{self, Read};

use doze_fs::fs::FsFile;

/// The request methods the registry API uses; anything else is [`Method::Other`] and is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// `GET`.
    Get,
    /// `HEAD`.
    Head,
    /// `POST`.
    Post,
    /// `PUT`.
    Put,
    /// `PATCH`.
    Patch,
    /// `DELETE`.
    Delete,
    /// Any other method.
    Other,
}

impl Method {
    /// The method a request line names. Methods are case-sensitive, so `get` is [`Method::Other`].
    #[must_use]
    pub fn parse(text: &str) -> Self {
        match text {
            "GET" => Self::Get,
            "HEAD" => Self::Head,
            "POST" => Self::Post,
            "PUT" => Self::Put,
            "PATCH" => Self::Patch,
            "DELETE" => Self::Delete,
            _ => Self::Other,
        }
    }
}

/// Header fields in the order they were added. Names are matched without regard to case.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Headers {
    entries: Vec<(String, String)>,
}

impl Headers {
    /// No headers.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a field; a name may be added more than once.
    pub fn push(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.entries.push((name.into(), value.into()));
    }

    /// The first value of `name`, if there is one.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        let found = self
            .entries
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name));
        found.map(|(_, v)| v.as_str())
    }

    /// Every value of `name`, in order.
    pub fn get_all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.entries
            .iter()
            .filter(move |(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Every field as `(name, value)`, in order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries.iter().map(|(n, v)| (n.as_str(), v.as_str()))
    }

    /// The bytes of every name and value together, which is what the header limit counts.
    #[must_use]
    pub fn total_bytes(&self) -> usize {
        self.entries
            .iter()
            .fold(0, |sum, (n, v)| sum.saturating_add(n.len() + v.len()))
    }
}

/// One request. The body is read as a stream and a blob is never held in memory.
#[derive(Debug)]
pub struct Request<B> {
    /// The method.
    pub method: Method,
    /// The path as it was on the request line, still percent-encoded, without the query.
    pub path: String,
    /// The query as it was on the request line, without the `?`.
    pub query: String,
    /// The header fields.
    pub headers: Headers,
    /// The body; empty for a request that has none.
    pub body: B,
}

impl Request<io::Empty> {
    /// A request with no headers and no body for `target`, a path with an optional `?query`.
    #[must_use]
    pub fn new(method: Method, target: &str) -> Self {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        Self {
            method,
            path: path.to_owned(),
            query: query.to_owned(),
            headers: Headers::new(),
            body: io::empty(),
        }
    }
}

impl<B> Request<B> {
    /// The same request with one more header field.
    #[must_use]
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push(name, value);
        self
    }

    /// The same request with `body` as its body.
    #[must_use]
    pub fn body<C: Read>(self, body: C) -> Request<C> {
        Request {
            method: self.method,
            path: self.path,
            query: self.query,
            headers: self.headers,
            body,
        }
    }
}

/// Part of a file in the store, read in order: the body of a blob download and the source of an upload being finished.
pub struct BlobReader<F> {
    file: F,
    pos: u64,
    end: u64,
}

impl<F: FsFile> BlobReader<F> {
    pub(crate) fn new(file: F, start: u64, len: u64) -> Self {
        Self {
            file,
            pos: start,
            end: start.saturating_add(len),
        }
    }

    /// The bytes still to read.
    #[must_use]
    pub fn remaining(&self) -> u64 {
        self.end.saturating_sub(self.pos)
    }
}

impl<F: FsFile> Read for BlobReader<F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let want = usize::try_from(self.remaining())
            .unwrap_or(usize::MAX)
            .min(buf.len());
        if want == 0 {
            return Ok(0);
        }
        let got = self
            .file
            .read_at(buf.get_mut(..want).unwrap_or_default(), self.pos)?;
        self.pos = self.pos.saturating_add(got as u64);
        Ok(got)
    }
}

impl<F> fmt::Debug for BlobReader<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlobReader")
            .field("pos", &self.pos)
            .field("end", &self.end)
            .finish_non_exhaustive()
    }
}

/// What a response carries after its headers.
#[derive(Debug)]
pub enum Body<F> {
    /// Nothing.
    Empty,
    /// A small document held in memory: a manifest, a list, an error.
    Bytes(Vec<u8>),
    /// A range of a blob, to be streamed from the store.
    Blob(BlobReader<F>),
}

impl<F: FsFile> Body<F> {
    /// How many bytes the body is.
    #[must_use]
    pub fn len(&self) -> u64 {
        match self {
            Self::Empty => 0,
            Self::Bytes(bytes) => bytes.len() as u64,
            Self::Blob(reader) => reader.remaining(),
        }
    }

    /// Whether there is no body to send.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The body as a stream, for a transport to copy to its socket.
    #[must_use]
    pub fn into_reader(self) -> Box<dyn Read + Send> {
        match self {
            Self::Empty => Box::new(io::empty()),
            Self::Bytes(bytes) => Box::new(io::Cursor::new(bytes)),
            Self::Blob(reader) => Box::new(reader),
        }
    }
}

/// One response.
#[derive(Debug)]
pub struct Response<F> {
    /// The status code.
    pub status: u16,
    /// The header fields. `Content-Length` is always among them and is the length a `GET` would send, also on a `HEAD`.
    pub headers: Headers,
    /// The body.
    pub body: Body<F>,
}

impl<F: FsFile> Response<F> {
    /// A response with no body.
    pub(crate) fn empty(status: u16) -> Self {
        Self {
            status,
            headers: Headers::new(),
            body: Body::Empty,
        }
    }

    /// A response whose body is `bytes` of type `content_type`.
    pub(crate) fn bytes(status: u16, content_type: &str, bytes: Vec<u8>) -> Self {
        let mut out = Self::empty(status).with("Content-Type", content_type);
        out.body = Body::Bytes(bytes);
        out
    }

    /// A response whose body is `value` as JSON.
    pub(crate) fn json(status: u16, value: &serde_json::Value) -> Self {
        Self::bytes(status, "application/json", value.to_string().into_bytes())
    }

    /// The same response with one more header field.
    pub(crate) fn with(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push(name, value);
        self
    }

    /// The first value of a header field.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)
    }
}
