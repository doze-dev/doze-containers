//! What a browser is shown while the service behind a port is not there yet, in place of a blank tab: a page that asks
//! again by itself in a second. Two moments have one: the VM or the container wakes ([`WAKING`]), and the container
//! runs while its program does not listen yet ([`STARTING`]). Any other client is held, untouched, until it is there.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;

use super::held::Place;
use super::session::ready;
use crate::engine::{Engine, fault};

/// The page of a wake: its title and what it says.
pub(super) const WAKING: (&str, &str) = ("Waking", "Doze is waking this service.");
/// The page of a program that has not begun to listen.
const STARTING: (&str, &str) = (
    "Starting",
    "This service is starting. It does not answer yet.",
);
/// How long the first bytes of a client that has sent none are waited for: a browser sends its request at once, and a
/// client that waits for the server to speak must not be kept from it.
const FIRST_BYTES: Duration = Duration::from_millis(20);
/// How often it is looked at whether the program listens by now.
const LOOK: Duration = Duration::from_millis(20);

/// Whether the first bytes of a connection are plainly a browser asking for a page: a `GET` whose head is whole
/// and says `Accept: text/html`.
pub(super) fn is_browser(first: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(first) else {
        return false;
    };
    let Some((head, _)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    let mut lines = head.split("\r\n");
    let get = lines
        .next()
        .is_some_and(|l| l.starts_with("GET ") && l.contains(" HTTP/1."));
    get && lines.any(|l| {
        l.split_once(':')
            .is_some_and(|(n, v)| n.eq_ignore_ascii_case("accept") && v.contains("text/html"))
    })
}

/// Answers the browser with the page; what the connection ends with.
pub(super) fn serve(mut client: &TcpStream, (title, says): (&str, &str)) -> Fault {
    let page = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" content=\"1\"><title>{title}</title><style>body{{font:16px system-ui;margin:20vh auto;max-width:28em;text-align:center;color:#444}}</style></head><body><p>{says}</p><p>This page refreshes by itself.</p></body></html>"
    );
    let head = format!(
        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: text/html; charset=utf-8\r\nRetry-After: 1\r\nRefresh: 1\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        page.len()
    );
    let _ = client
        .write_all(head.as_bytes())
        .and_then(|()| client.write_all(page.as_bytes()));
    fault(
        ErrorCode::Cancelled,
        format!("the page \"{title}\" was served"),
    )
}

impl<F: Fs> Engine<F> {
    /// While the container runs and a connection to `port` waits for its program, a browser is shown that it starts,
    /// once `waking_page_ms` have passed since it came. What else the client has sent joins `early`.
    ///
    /// # Errors
    /// `cancelled`: the page was served, and the connection is done with.
    pub(super) fn page_while_starting(
        self: &Arc<Self>,
        (id, port): (&str, u16),
        client: &TcpStream,
        (early, place): (&mut Vec<u8>, &Place<F>),
        came: Instant,
    ) -> Result<(), Fault> {
        if !self.keeps_waiting(id, port) {
            return Ok(());
        }
        if early.is_empty() {
            early.extend(first_bytes(client));
        } else {
            early.extend(ready(client));
        }
        if !early.is_empty() {
            place.has_sent();
        }
        if !is_browser(early) {
            return Ok(());
        }
        let most = Duration::from_millis(self.config.waking_page_ms);
        while self.keeps_waiting(id, port) {
            let left = most.saturating_sub(came.elapsed());
            if left.is_zero() {
                return if self.waits_after_a_look(id, port) {
                    Err(serve(client, STARTING))
                } else {
                    Ok(())
                };
            }
            std::thread::sleep(left.min(LOOK));
        }
        Ok(())
    }

    /// Whether a connection to `port` still waits once the agent was asked what listens now. After a container's first port
    /// it is asked seldom, and one that opened since would have its browser told that the service starts.
    fn waits_after_a_look(self: &Arc<Self>, id: &str, port: u16) -> bool {
        let agent = self.lock().agent.clone();
        if let Some(agent) = agent {
            self.look_listening(&*agent, &[id.to_owned()], true);
        }
        self.keeps_waiting(id, port)
    }
}

/// What the client sends within [`FIRST_BYTES`].
fn first_bytes(mut client: &TcpStream) -> Vec<u8> {
    let mut chunk = vec![0u8; 16 * 1024];
    let _ = client.set_read_timeout(Some(FIRST_BYTES));
    let read = client.read(&mut chunk).unwrap_or(0);
    let _ = client.set_read_timeout(None);
    chunk.truncate(read);
    chunk
}
