//! The `http:` probe: one request to the container's own port, from inside the VM.

use std::io::{Read, Write};
use std::time::Duration;

use doze_containers_proto::StreamTicket;
use doze_containers_proto::guest::Op;

use crate::agent::Agent;
use crate::engine::ports::next_dial;

/// The most a server may take to answer the probe's request.
const ANSWER_MOST: Duration = Duration::from_secs(5);

/// `GET path` on the container's port, from inside the VM.
pub(super) fn look_http(agent: &dyn Agent, id: &str, port: u16, path: &str) -> Result<(), String> {
    let ticket = StreamTicket(format!("d-{}-r{}", std::process::id(), next_dial()));
    let dial = Op::Dial {
        container: id.to_owned(),
        port,
        address: None,
        stdio: ticket.clone(),
        protocol: None,
        wait_ms: 0,
    };
    agent
        .call(dial)
        .map_err(|_| format!("port {port} does not accept connections"))?;
    let mut stream = agent.open_stream(&ticket).map_err(|f| f.message)?;
    let closer = stream.split().map_err(|e| e.to_string())?;
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: localhost:{port}\r\nUser-Agent: doze-ready\r\nAccept: */*\r\nConnection: close\r\n\r\n"
    );
    let (told, answer) = std::sync::mpsc::channel();
    let reader = std::thread::Builder::new()
        .name("ready-http".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut head = Vec::new();
            let mut chunk = [0u8; 64];
            if stream.write_all(request.as_bytes()).is_ok() {
                while head.len() < STATUS_BYTES {
                    match stream.read(&mut chunk) {
                        Ok(n) if n > 0 => {
                            head.extend_from_slice(chunk.get(..n).unwrap_or_default())
                        }
                        _ => break,
                    }
                }
            }
            let _ = told.send(head);
        });
    let head = reader
        .map_err(|e| e.to_string())
        .and_then(|_| answer.recv_timeout(ANSWER_MOST).map_err(|_| String::new()));
    closer.close();
    match head {
        Ok(head) => match status_of(&head) {
            Some(status @ 200..=399) if status < 400 => Ok(()),
            Some(status) => Err(format!("GET {path} on port {port} answered {status}")),
            None => Err(format!("GET {path} on port {port} did not answer http")),
        },
        Err(_) => Err(format!("GET {path} on port {port} did not answer in time")),
    }
}

/// `HTTP/1.1 200`: what is read of an answer.
const STATUS_BYTES: usize = 12;

/// The status of an HTTP/1 answer that begins so.
fn status_of(head: &[u8]) -> Option<u16> {
    let line = std::str::from_utf8(head.get(..STATUS_BYTES)?).ok()?;
    let (version, code) = line.split_once(' ')?;
    if !version.starts_with("HTTP/1.") {
        return None;
    }
    code.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::status_of;

    #[test]
    fn an_answers_status_is_read_from_its_first_bytes() {
        assert_eq!(status_of(b"HTTP/1.1 200 OK\r\n"), Some(200));
        assert_eq!(status_of(b"HTTP/1.0 503"), Some(503));
        for bad in [
            &b"HTTP/1.1 20"[..],
            b"SSH-2.0-OpenSSH",
            b"HTTP/1.1 abc",
            b"",
            b"\x16\x03\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00",
        ] {
            assert_eq!(status_of(bad), None, "{bad:?}");
        }
    }
}
