//! Serves a registry over plain HTTP/1.1 so that real clients can be pointed at it:
//! `cargo run -p doze-oci-registry --example serve -- <directory> <address:port>`.
//!
//! This is a test rig, not the engine's listener: blocking sockets from the standard library and a thread for each
//! connection. It does keep-alive, request bodies by `Content-Length` and by chunked transfer encoding,
//! `Expect: 100-continue`, `HEAD` with no body, and blob downloads streamed from the store. Set `SERVE_LOG=1` to print
//! a line for each request.
#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use doze_fs::fs::RealFs;
use doze_oci_registry::{Config, Headers, Method, Registry, Request, SystemClock};

/// The most bytes of a request line and its headers together.
const MAX_HEAD: usize = 32 * 1024;
/// The most bytes of an unread request body the server reads past to keep a connection; more than that and it closes.
const MAX_DRAIN: u64 = 1024 * 1024;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (dir, address) = match args.as_slice() {
        [_, dir, address] => (dir, address),
        _ => panic!("usage: serve <directory> <address:port>"),
    };
    let registry =
        Registry::open(RealFs, Path::new(dir), Config::default(), SystemClock).expect("open");
    let registry = Arc::new(registry);
    let listener = TcpListener::bind(address).expect("bind");
    println!("serving {dir} on http://{}", listener.local_addr().unwrap());
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let registry = registry.clone();
        std::thread::spawn(move || {
            if let Err(e) = connection(&registry, stream)
                && std::env::var_os("SERVE_LOG").is_some()
            {
                eprintln!("connection ended: {e}");
            }
        });
    }
}

/// The start of one request: its line and its headers.
struct Head {
    method: String,
    target: String,
    headers: Headers,
    http10: bool,
}

/// Reads a request's line and headers. `None` if the client closed the connection between requests.
fn read_head(reader: &mut BufReader<TcpStream>) -> io::Result<Option<Head>> {
    let bad = |why: &str| io::Error::new(io::ErrorKind::InvalidData, why.to_owned());
    let mut budget = MAX_HEAD;
    let mut line = |reader: &mut BufReader<TcpStream>| -> io::Result<Option<String>> {
        let mut raw = Vec::new();
        let got = reader
            .by_ref()
            .take(budget as u64 + 1)
            .read_until(b'\n', &mut raw)?;
        if got == 0 {
            return Ok(None);
        }
        if got > budget || raw.last() != Some(&b'\n') {
            return Err(bad("the request's head is too long or cut short"));
        }
        budget -= got;
        let text = String::from_utf8(raw).map_err(|_| bad("the head is not UTF-8"))?;
        Ok(Some(text.trim_end_matches(['\r', '\n']).to_owned()))
    };
    let Some(first) = line(reader)? else {
        return Ok(None);
    };
    let mut parts = first.split(' ');
    let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(bad("not a request line"));
    };
    let mut headers = Headers::new();
    loop {
        let text = line(reader)?.ok_or_else(|| bad("the head was cut short"))?;
        if text.is_empty() {
            break;
        }
        let (name, value) = text.split_once(':').ok_or_else(|| bad("not a header"))?;
        headers.push(name.trim(), value.trim());
    }
    Ok(Some(Head {
        method: method.to_owned(),
        target: target.to_owned(),
        headers,
        http10: version == "HTTP/1.0",
    }))
}

/// A request body: none, a counted number of bytes, or chunks.
enum BodyReader<'a> {
    Counted(io::Take<&'a mut BufReader<TcpStream>>),
    Chunked {
        reader: &'a mut BufReader<TcpStream>,
        left: u64,
        done: bool,
    },
}

impl BodyReader<'_> {
    fn next_chunk(reader: &mut BufReader<TcpStream>) -> io::Result<u64> {
        let mut line = String::new();
        reader.by_ref().take(1024).read_line(&mut line)?;
        let size = line.trim().split(';').next().unwrap_or_default();
        let size = u64::from_str_radix(size, 16).map_err(|_| io::Error::other("bad chunk size"))?;
        if size == 0 {
            // Trailers, then the empty line that ends the body.
            loop {
                let mut trailer = String::new();
                let got = reader.by_ref().take(8192).read_line(&mut trailer)?;
                if got == 0 || trailer.trim().is_empty() {
                    break;
                }
            }
        }
        Ok(size)
    }
}

impl Read for BodyReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Counted(reader) => reader.read(buf),
            Self::Chunked { done: true, .. } => Ok(0),
            Self::Chunked { reader, left, done } => {
                if *left == 0 {
                    *left = Self::next_chunk(reader)?;
                    if *left == 0 {
                        *done = true;
                        return Ok(0);
                    }
                }
                let want = buf.len().min(usize::try_from(*left).unwrap_or(usize::MAX));
                let got = reader.read(&mut buf[..want])?;
                if got == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                *left -= got as u64;
                if *left == 0 {
                    let mut crlf = [0u8; 2];
                    reader.read_exact(&mut crlf)?;
                }
                Ok(got)
            }
        }
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        409 => "Conflict",
        413 => "Content Too Large",
        414 => "URI Too Long",
        416 => "Range Not Satisfiable",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        _ => "Internal Server Error",
    }
}

/// Serves requests on one connection until the client closes it or something makes carrying on unsafe.
/// One line for a request: for uploads, also what the client said it was sending and where the upload now stands.
fn log<F, S: ToString>(
    head: &Head,
    sent: [Option<S>; 3],
    response: &doze_oci_registry::Response<F>,
) {
    let sent = sent
        .map(|v| v.map_or("-".to_owned(), |v| v.to_string()))
        .join(" ");
    let stands = response
        .headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("Range"))
        .map_or("-".to_owned(), |(_, v)| v.to_string());
    println!(
        "{} {} -> {} [sent {sent}] [range {stands}]",
        head.method, head.target, response.status
    );
}

#[allow(clippy::too_many_lines)] // one request loop, read top to bottom
fn connection(registry: &Registry<RealFs>, stream: TcpStream) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(120)))?;
    stream.set_nodelay(true)?;
    let mut out = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    loop {
        let head = match read_head(&mut reader) {
            Ok(Some(head)) => head,
            Ok(None) => return Ok(()),
            Err(e) => {
                let _ = out.write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                return Err(e);
            }
        };
        let header = |name: &str| head.headers.get(name).map(str::to_ascii_lowercase);
        let chunked = header("Transfer-Encoding").is_some_and(|v| v.contains("chunked"));
        let length = header("Content-Length").and_then(|v| v.parse::<u64>().ok());
        if header("Expect").is_some_and(|v| v == "100-continue") {
            out.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        }
        let mut body = if chunked {
            BodyReader::Chunked {
                reader: &mut reader,
                left: 0,
                done: false,
            }
        } else {
            BodyReader::Counted(reader.by_ref().take(length.unwrap_or(0)))
        };
        let (path, query) = head.target.split_once('?').unwrap_or((&head.target, ""));
        let request = Request {
            method: Method::parse(&head.method),
            path: path.to_owned(),
            query: query.to_owned(),
            headers: head.headers.clone(),
            body: &mut body,
        };
        let response = registry.handle(request);
        // Whatever of the body the registry did not read is read past, if it is small, so the next request starts
        // in the right place; otherwise the connection ends with this response.
        let drained =
            io::copy(&mut body.by_ref().take(MAX_DRAIN + 1), &mut io::sink()).unwrap_or(u64::MAX);
        let close = head.http10
            || drained > MAX_DRAIN
            || header("Connection").is_some_and(|v| v == "close");
        if std::env::var_os("SERVE_LOG").is_some() {
            log(
                &head,
                ["Content-Range", "Content-Length", "Transfer-Encoding"].map(header),
                &response,
            );
        }
        let mut text = format!(
            "HTTP/1.1 {} {}\r\n",
            response.status,
            reason(response.status)
        );
        for (name, value) in response.headers.iter() {
            // A 204 has no body and says nothing of one.
            if response.status == 204 && name.eq_ignore_ascii_case("Content-Length") {
                continue;
            }
            text.push_str(&format!("{name}: {value}\r\n"));
        }
        if close {
            text.push_str("Connection: close\r\n");
        }
        text.push_str("\r\n");
        out.write_all(text.as_bytes())?;
        io::copy(&mut response.body.into_reader(), &mut out)?;
        out.flush()?;
        if close {
            return Ok(());
        }
    }
}
