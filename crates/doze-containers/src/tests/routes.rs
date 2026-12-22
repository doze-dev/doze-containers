//! How a request leaves under the settings, against real sockets on this machine's loopback: through a proxy by
//! `CONNECT` with its login, and to an insecure registry over plain HTTP when it does not speak TLS. Nothing
//! here leaves the machine.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use crate::proxy::Outward;
use crate::remote::{Wire, WireRequest};
use crate::transport::Https;

/// The settings a test gives the wire.
#[derive(Default)]
struct Told {
    /// The proxy for every host but this machine's.
    proxy: Option<String>,
    insecure: Vec<String>,
}

impl Outward for Told {
    fn proxy_for(&self, url: &str) -> Option<String> {
        self.proxy.clone().filter(|_| !url.contains("127.0.0.1"))
    }
    fn insecure(&self, host: &str) -> bool {
        self.insecure.iter().any(|h| h == host)
    }
}

fn wire(told: Told) -> Https {
    let https = Https::new();
    https.outward(Arc::new(told));
    https
}

/// A request's head, up to its empty line; empty when the peer sent something else or nothing.
fn head(stream: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    let mut byte = [0u8; 1];
    while !bytes.ends_with(b"\r\n\r\n") && bytes.len() < 8192 {
        match stream.read(&mut byte) {
            Ok(1) => bytes.push(byte[0]),
            _ => break,
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn get(https: &Https, url: &str) -> Result<(u16, String), String> {
    ask(https, "GET", url)
}

fn ask(https: &Https, method: &'static str, url: &str) -> Result<(u16, String), String> {
    let request = WireRequest {
        method,
        url,
        headers: Vec::new(),
        body: None,
    };
    let mut response = https.send(request).map_err(|e| e.to_string())?;
    let mut body = String::new();
    response.body.read_to_string(&mut body).unwrap();
    Ok((response.status, body))
}

/// A proxy that takes one connection: it answers the `CONNECT` with `answer`, and when that is a 200, the
/// request that comes through the tunnel itself. Every head it read is noted.
fn proxy(answer: &'static str) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let heads = Arc::new(Mutex::new(Vec::new()));
    let noted = Arc::clone(&heads);
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        noted.lock().unwrap().push(head(&mut stream));
        stream.write_all(answer.as_bytes()).unwrap();
        if answer.contains(" 200 ") {
            noted.lock().unwrap().push(head(&mut stream));
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\nthrough");
        }
    });
    (port, heads)
}

#[test]
fn a_request_goes_through_the_proxy_by_connect_with_its_login() {
    let (port, heads) = proxy("HTTP/1.1 200 Connection established\r\n\r\n");
    let https = wire(Told {
        proxy: Some(format!("http://ana:p%40ss@127.0.0.1:{port}")),
        ..Told::default()
    });
    // A name no resolver knows: the proxy is asked for it, this machine never looks it up.
    let answered = get(&https, "http://registry.corp.invalid/v2/").unwrap();
    assert_eq!(answered, (200, "through".to_owned()));
    let heads = heads.lock().unwrap();
    assert!(
        heads[0].starts_with("CONNECT registry.corp.invalid:80 HTTP/1.1\r\n"),
        "{}",
        heads[0]
    );
    // Basic, of `ana:p@ss`: the login as written, decoded.
    assert!(
        heads[0].contains("Proxy-Authorization: Basic YW5hOnBAc3M=\r\n"),
        "{}",
        heads[0]
    );
    assert!(
        heads[1].starts_with("GET /v2/ HTTP/1.1\r\n"),
        "{}",
        heads[1]
    );
    assert!(
        !heads[1].contains("Proxy-Authorization"),
        "the login is the proxy's alone: {}",
        heads[1]
    );
}

#[test]
fn a_proxy_that_refuses_is_an_error_without_its_password() {
    let (port, _) =
        proxy("HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n");
    let https = wire(Told {
        proxy: Some(format!("http://ana:hunter2@127.0.0.1:{port}")),
        ..Told::default()
    });
    let why = get(&https, "https://registry.corp.invalid/v2/").unwrap_err();
    assert!(why.contains("407"), "{why}");
    assert!(!why.contains("hunter2") && !why.contains("ana"), "{why}");
}

#[test]
fn a_host_the_settings_send_directly_does_not_meet_the_proxy() {
    // The proxy's port is one nothing listens at: a request that went to it would fail.
    let dead = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (port, connections) = plain_registry();
    let https = wire(Told {
        proxy: Some(format!("http://127.0.0.1:{dead}")),
        ..Told::default()
    });
    let answered = get(&https, &format!("http://127.0.0.1:{port}/v2/")).unwrap();
    assert_eq!(answered, (200, "plain".to_owned()));
    assert_eq!(*connections.lock().unwrap(), 1);
}

/// A registry that speaks plain HTTP only: a connection that begins with anything but a request (a TLS hello) is
/// closed. Counts its connections.
fn plain_registry() -> (u16, Arc<Mutex<u32>>) {
    plain_server(
        "",
        "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nplain",
    )
}

/// What Go's HTTP server (a registry's) says to a TLS hello before it closes the connection.
const NOT_TLS: &str = "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\n\r\n400 Bad Request";

/// A server that speaks plain HTTP only. A request (`GET`, `POST`) is answered with `answer`; a connection that
/// begins with anything else (a TLS hello) is told `to_hello` (nothing, for a server that just hangs up) and
/// closed. Counts its connections.
fn plain_server(to_hello: &'static str, answer: &'static str) -> (u16, Arc<Mutex<u32>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let connections = Arc::new(Mutex::new(0));
    let counted = Arc::clone(&connections);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            *counted.lock().unwrap() += 1;
            let mut first = [0u8; 4];
            if stream.read_exact(&mut first).is_ok() && (&first == b"GET " || &first == b"POST") {
                let _ = head(&mut stream);
                let _ = stream.write_all(answer.as_bytes());
            } else {
                let _ = stream.write_all(to_hello.as_bytes());
            }
        }
    });
    (port, connections)
}

fn insecure_at(port: u16) -> (Https, String) {
    let https = wire(Told {
        insecure: vec![format!("127.0.0.1:{port}")],
        ..Told::default()
    });
    (https, format!("https://127.0.0.1:{port}/v2/"))
}

const CREATED: &str = "HTTP/1.1 202 Accepted\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";

#[test]
fn a_request_that_cannot_be_asked_twice_goes_plain_only_when_it_never_left() {
    // The server hung up on the hello: whether it had the request, the error does not say. A POST is not sent
    // again; a GET is.
    let (port, connections) = plain_server("", CREATED);
    let (https, url) = insecure_at(port);
    let why = ask(&https, "POST", &url).unwrap_err();
    assert!(!why.contains("over plain HTTP"), "{why}");
    assert_eq!(
        *connections.lock().unwrap(),
        1,
        "TLS was tried, and nothing after it"
    );
    assert_eq!(get(&https, &url).unwrap(), (202, "ok".to_owned()));
    assert_eq!(*connections.lock().unwrap(), 3);
    // Known as plain now: the POST goes there straight.
    assert_eq!(ask(&https, "POST", &url).unwrap(), (202, "ok".to_owned()));
    assert_eq!(*connections.lock().unwrap(), 4);
    // The server answered the hello with what is not TLS (as a registry's does): the handshake failed, the
    // request never left, and a POST may go plain.
    let (port, connections) = plain_server(NOT_TLS, CREATED);
    let (https, url) = insecure_at(port);
    assert_eq!(ask(&https, "POST", &url).unwrap(), (202, "ok".to_owned()));
    assert_eq!(*connections.lock().unwrap(), 2);
}

#[test]
fn plain_http_is_remembered_only_once_a_registry_answered_over_it() {
    // Something at that port that is no registry (a 404 page): answered, and TLS is tried again next time.
    let (port, connections) = plain_server(
        NOT_TLS,
        "HTTP/1.1 404 Not Found\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnone",
    );
    let (https, url) = insecure_at(port);
    assert_eq!(get(&https, &url).unwrap(), (404, "none".to_owned()));
    assert_eq!(get(&https, &url).unwrap().0, 404);
    assert_eq!(*connections.lock().unwrap(), 4, "TLS and plain HTTP, twice");
    // A registry asking for a login is a registry.
    let (port, connections) = plain_server(
        NOT_TLS,
        "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"r\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    let (https, url) = insecure_at(port);
    assert_eq!(get(&https, &url).unwrap().0, 401);
    assert_eq!(get(&https, &url).unwrap().0, 401);
    assert_eq!(*connections.lock().unwrap(), 3, "TLS once");
}

#[test]
fn an_insecure_registry_that_speaks_no_tls_is_reached_over_plain_http() {
    let (port, connections) = plain_registry();
    let url = format!("https://127.0.0.1:{port}/v2/");
    // Not listed: HTTPS or nothing.
    let strict = wire(Told::default());
    assert!(get(&strict, &url).is_err());
    assert_eq!(*connections.lock().unwrap(), 1);
    // Listed: TLS is tried, then plain HTTP at the same place.
    let https = wire(Told {
        insecure: vec![format!("127.0.0.1:{port}")],
        ..Told::default()
    });
    assert_eq!(get(&https, &url).unwrap(), (200, "plain".to_owned()));
    assert_eq!(
        *connections.lock().unwrap(),
        3,
        "one try over TLS, one over plain HTTP"
    );
    // And remembered: the next request does not try TLS again.
    assert_eq!(get(&https, &url).unwrap(), (200, "plain".to_owned()));
    assert_eq!(*connections.lock().unwrap(), 4);
}

#[test]
fn an_insecure_registry_that_is_not_there_says_both_tries() {
    let dead = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let https = wire(Told {
        insecure: vec![format!("127.0.0.1:{dead}")],
        ..Told::default()
    });
    let why = get(&https, &format!("https://127.0.0.1:{dead}/v2/")).unwrap_err();
    assert!(why.contains("and over plain HTTP"), "{why}");
}
