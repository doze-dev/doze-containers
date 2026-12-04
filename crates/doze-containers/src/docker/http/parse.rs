//! A request's head and body read from bytes, in pure functions: the tests cut the bytes anywhere.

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
