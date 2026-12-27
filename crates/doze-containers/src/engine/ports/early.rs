//! What a client sends while its container wakes: the first of it is taken, to tell a browser from the rest and to go
//! with the session's line; all after that stays in the connection until there is somebody to carry it to.

use std::io::{ErrorKind, Read};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The most taken before the wake has ended.
const MOST: usize = 64 * 1024;
/// How often the wake is looked at.
const LOOK: Duration = Duration::from_millis(10);

/// What `client` sends until `done`, or for `within`, or until it stops sending; no more than [`MOST`].
pub(super) fn sent_meanwhile(client: &TcpStream, done: &AtomicBool, within: Duration) -> Vec<u8> {
    let began = Instant::now();
    let mut early = Vec::new();
    let mut chunk = [0u8; 4096];
    let _ = client.set_read_timeout(Some(LOOK));
    let mut reader = client;
    while !done.load(Ordering::Relaxed) && began.elapsed() < within {
        let room = chunk.len().min(MOST - early.len());
        if room == 0 {
            std::thread::sleep(LOOK);
            continue;
        }
        match reader.read(chunk.get_mut(..room).unwrap_or_default()) {
            Ok(0) => break,
            Ok(n) => early.extend_from_slice(chunk.get(..n).unwrap_or_default()),
            Err(e) => match e.kind() {
                ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted => {}
                _ => break,
            },
        }
    }
    let _ = client.set_read_timeout(None);
    early
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::io::Write;

    #[test]
    fn an_upload_into_a_sleeping_container_loses_nothing() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut theirs = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let ours = listener.accept().unwrap().0;
        let all: Vec<u8> = (0..700_000u32).map(|n| (n % 251) as u8).collect();
        let sending = all.clone();
        let sender = std::thread::spawn(move || theirs.write_all(&sending).unwrap());
        // The wake takes 300 ms, and the client sends all the while.
        let mut got = sent_meanwhile(&ours, &AtomicBool::new(false), Duration::from_millis(300));
        assert_eq!(got.len(), MOST);
        ours.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        (&ours).read_to_end(&mut got).unwrap();
        assert_eq!(got.len(), all.len());
        assert!(got == all, "in order");
        sender.join().unwrap();
    }
}
