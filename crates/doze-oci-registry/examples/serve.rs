//! Serves a registry over HTTP/1.1 so that real clients can be pointed at it:
//! `cargo run -p doze-oci-registry --example serve -- <directory> <address:port> [options]`.
//!
//! Options, all for tests of a client's authentication (the crate's `testauth`):
//! `--auth basic|bearer`, `--account user:password:pull,repos:push,repos` (a repository list may be `*` or empty),
//! `--public repository`, `--token-secs N`, `--limit-after N[:retry-after-secs]`,
//! `--origin https://host:port` (how clients reach it, for the Bearer realm; default from the address), and
//! `--tls cert.pem key.pem` (HTTPS, which `docker push` wants of anything but this machine's own names).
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
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use doze_fs::fs::RealFs;
use doze_oci_registry::testauth::{Account, Scheme, TestAuth};
use doze_oci_registry::{Config, Headers, Method, Registry, Request, SystemClock};

/// The most bytes of a request line and its headers together.
const MAX_HEAD: usize = 32 * 1024;
/// The most bytes of an unread request body the server reads past to keep a connection; more than that and it closes.
const MAX_DRAIN: u64 = 1024 * 1024;

/// What the command line asked for beside the directory and the address.
#[derive(Default)]
struct Options {
    auth: Option<TestAuth>,
    origin: Option<String>,
    tls: Option<Arc<rustls::ServerConfig>>,
}

fn account(text: &str) -> Account {
    let mut parts = text.splitn(4, ':');
    let mut next = || parts.next().unwrap_or_default().to_owned();
    let list = |text: String| -> Vec<String> {
        text.split(',')
            .filter(|r| !r.is_empty())
            .map(str::to_owned)
            .collect()
    };
    Account {
        username: next(),
        password: next(),
        pull: list(next()),
        push: list(next()),
    }
}

fn tls(cert: &str, key: &str) -> Arc<rustls::ServerConfig> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let certs: Vec<_> = CertificateDer::pem_file_iter(cert)
        .expect("the certificate file")
        .map(|c| c.expect("a certificate"))
        .collect();
    let key = PrivateKeyDer::from_pem_file(key).expect("the key file");
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .expect("the certificate and its key");
    Arc::new(config)
}

fn options(args: &[String]) -> Options {
    let mut out = Options::default();
    let mut auth: Option<TestAuth> = None;
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let value = args
            .next()
            .unwrap_or_else(|| panic!("{flag} needs a value"));
        if flag == "--origin" {
            out.origin = Some(value.clone());
            continue;
        }
        if flag == "--tls" {
            let key = args.next().expect("--tls cert.pem key.pem");
            out.tls = Some(tls(value, key));
            continue;
        }
        if flag == "--auth" {
            auth = Some(TestAuth::new(match value.as_str() {
                "basic" => Scheme::Basic,
                "bearer" => Scheme::Bearer,
                other => panic!("--auth basic|bearer, not {other}"),
            }));
            continue;
        }
        let guard = auth
            .take()
            .unwrap_or_else(|| panic!("{flag} comes after --auth"));
        auth = Some(match flag.as_str() {
            "--account" => guard.account(account(value)),
            "--public" => guard.public(value),
            "--token-secs" => guard.token_secs(value.parse().expect("seconds")),
            "--limit-after" => {
                let (n, retry) = value
                    .split_once(':')
                    .map_or((value.as_str(), None), |(n, r)| (n, Some(r)));
                guard.limit_after(
                    n.parse().expect("a count"),
                    retry.map(|r| r.parse().expect("seconds")),
                );
                guard
            }
            other => panic!("unknown option {other}"),
        });
    }
    out.auth = auth;
    out
}

/// A connection, plain or encrypted.
trait Stream: Read + Write + Send {}
impl<S: Read + Write + Send> Stream for S {}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (dir, address, rest) = match args.as_slice() {
        [_, dir, address, rest @ ..] => (dir, address, rest),
        _ => panic!("usage: serve <directory> <address:port> [options]"),
    };
    let options = options(rest);
    let registry =
        Registry::open(RealFs, Path::new(dir), Config::default(), SystemClock).expect("open");
    let listener = TcpListener::bind(address).expect("bind");
    let scheme = if options.tls.is_some() {
        "https"
    } else {
        "http"
    };
    let at = listener.local_addr().unwrap();
    let origin = options
        .origin
        .clone()
        .unwrap_or_else(|| format!("{scheme}://{at}"));
    println!("serving {dir} on {scheme}://{at} (clients reach it at {origin})");
    let server = Arc::new(Server {
        registry,
        auth: options.auth,
        origin,
    });
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let server = server.clone();
        let tls = options.tls.clone();
        std::thread::spawn(move || {
            let served = stream
                .set_read_timeout(Some(Duration::from_secs(120)))
                .and_then(|()| stream.set_nodelay(true))
                .and_then(|()| match tls {
                    Some(config) => {
                        let session =
                            rustls::ServerConnection::new(config).map_err(io::Error::other)?;
                        connection(&server, rustls::StreamOwned::new(session, stream))
                    }
                    None => connection(&server, stream),
                });
            if let Err(e) = served
                && std::env::var_os("SERVE_LOG").is_some()
            {
                eprintln!("connection ended: {e}");
            }
        });
    }
}

/// The registry and the guard in front of it, if there is one.
struct Server {
    registry: Registry<RealFs>,
    auth: Option<TestAuth>,
    origin: String,
}

/// The start of one request: its line and its headers.
struct Head {
    method: String,
    target: String,
    headers: Headers,
    http10: bool,
}

/// Reads a request's line and headers. `None` if the client closed the connection between requests.
fn read_head<S: Stream>(reader: &mut BufReader<S>) -> io::Result<Option<Head>> {
    let bad = |why: &str| io::Error::new(io::ErrorKind::InvalidData, why.to_owned());
    let mut budget = MAX_HEAD;
    let mut line = |reader: &mut BufReader<S>| -> io::Result<Option<String>> {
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
enum BodyReader<'a, S: Stream> {
    Counted(io::Take<&'a mut BufReader<S>>),
    Chunked {
        reader: &'a mut BufReader<S>,
        left: u64,
        done: bool,
    },
}

impl<S: Stream> BodyReader<'_, S> {
    fn next_chunk(reader: &mut BufReader<S>) -> io::Result<u64> {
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

impl<S: Stream> Read for BodyReader<'_, S> {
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
        401 => "Unauthorized",
        403 => "Forbidden",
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
fn connection<S: Stream>(server: &Server, stream: S) -> io::Result<()> {
    let mut reader = BufReader::new(stream);
    loop {
        let head = match read_head(&mut reader) {
            Ok(Some(head)) => head,
            Ok(None) => return Ok(()),
            Err(e) => {
                let _ = reader.get_mut().write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                return Err(e);
            }
        };
        let header = |name: &str| head.headers.get(name).map(str::to_ascii_lowercase);
        let chunked = header("Transfer-Encoding").is_some_and(|v| v.contains("chunked"));
        let length = header("Content-Length").and_then(|v| v.parse::<u64>().ok());
        if header("Expect").is_some_and(|v| v == "100-continue") {
            reader
                .get_mut()
                .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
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
        let response = match &server.auth {
            Some(auth) => auth.handle(&server.registry, &server.origin, request),
            None => server.registry.handle(request),
        };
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
        let out = reader.get_mut();
        out.write_all(text.as_bytes())?;
        io::copy(&mut response.body.into_reader(), out)?;
        out.flush()?;
        if close {
            return Ok(());
        }
    }
}
