//! The pool against a fake helper: connections handed over, used again, released, and a port nobody
//! listens on.

use std::io::{Read, Write};
use std::time::Duration;

use super::{Handover, NEVER_MADE};

fn dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("dzc-handover-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    dir
}

#[test]
#[allow(clippy::unwrap_used)] // WHY: a test
fn a_connection_is_handed_over_used_again_after_a_whole_session_and_released_when_dropped() {
    let dir = dir("reuse");
    let helper = super::fake::helper(&dir, true);
    let handover = Handover::open(&helper.path, 10_242).unwrap();
    let first = handover.take(Duration::from_secs(5)).unwrap();
    // The helper made a few ahead; find the guest's end of the one taken by talking over it.
    let ends: Vec<_> = (0..super::LOW)
        .map(|_| helper.guest.recv_timeout(Duration::from_secs(5)).unwrap())
        .collect();
    first.stream().write_all(b"one").unwrap();
    let mut guest = None;
    for end in &ends {
        end.set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let mut got = [0u8; 3];
        if (&*end).read_exact(&mut got).is_ok() {
            assert_eq!(&got, b"one");
            guest = end.try_clone().ok();
        }
    }
    let mut guest = guest.unwrap();
    // Given back, it is the next one taken: the same guest end hears the next session.
    first.give_back();
    let second = handover.take(Duration::from_secs(5)).unwrap();
    second.stream().write_all(b"two").unwrap();
    let mut got = [0u8; 3];
    guest.read_exact(&mut got).unwrap();
    assert_eq!(&got, b"two");
    assert!(helper.released.try_recv().is_err(), "nothing released yet");
    // Dropped, the helper is told its number, and once it has closed its own the guest's end reads its end.
    drop(second);
    let number = helper
        .released
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    assert!(number >= 1);
    // (macOS refuses the option on a socket whose peer is gone; the read below needs none then.)
    let _ = guest.set_read_timeout(Some(Duration::from_secs(5)));
    assert_eq!(guest.read(&mut got).unwrap(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[allow(clippy::unwrap_used)] // WHY: a test
fn a_port_nobody_listens_on_is_taken_for_absent_at_once() {
    let dir = dir("absent");
    let helper = super::fake::helper(&dir, false);
    let handover = Handover::open(&helper.path, 10_242).unwrap();
    let began = std::time::Instant::now();
    assert!(handover.take(Duration::from_secs(10)).is_none());
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
    assert!(NEVER_MADE as usize <= 2 * super::LOW);
    assert!(
        Handover::open(&dir.join("none.sock"), 10_242).is_none(),
        "no helper"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A connection that comes without its descriptor, as when this process had none left to take it: the helper is told that
/// it is done with, and the ones after it are taken as ever.
#[test]
#[allow(clippy::unwrap_used)] // WHY: a test
fn a_connection_lost_for_want_of_a_descriptor_does_not_end_the_road() {
    use std::io::BufRead;
    let dir = dir("lost");
    let path = dir.join("vsock.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let (tell, told) = std::sync::mpsc::channel();
    let helper = std::thread::spawn(move || {
        let socket = listener.accept().unwrap().0;
        let mut lines = std::io::BufReader::new(socket.try_clone().unwrap()).lines();
        assert_eq!(lines.next().unwrap().unwrap(), "10242 8");
        for number in 1..=8u64 {
            (&socket).write_all(b"k").unwrap();
            (&socket).write_all(&number.to_be_bytes()).unwrap();
        }
        let mut lost = Vec::new();
        while lost.len() < 8 {
            let line = lines.next().unwrap().unwrap();
            if let Some(number) = line.strip_prefix("c ") {
                lost.push(number.parse::<u64>().unwrap());
            }
        }
        tell.send(lost).unwrap();
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        super::fake::hand(&socket, Some((&ours, 9))).unwrap();
        while lines.next().is_some_and(|line| line.is_ok()) {}
    });
    let handover = Handover::open(&path, 10_242).unwrap();
    let taken = handover.take(Duration::from_secs(10)).unwrap();
    assert_eq!(taken.number, 9);
    let lost = told.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(lost, (1..=8).collect::<Vec<_>>());
    drop((taken, handover));
    crate::testkit::joined(helper, "the helper");
    let _ = std::fs::remove_dir_all(&dir);
}
