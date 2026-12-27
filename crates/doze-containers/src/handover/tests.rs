//! The pool against a fake helper: connections handed over, used again, released, and a port nobody
//! listens on.

use std::io::{BufRead, BufReader, Read, Write};
use std::time::Duration;

use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

use super::{Handover, NEVER_MADE};

fn dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("dzc-handover-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    dir
}

/// The helper's socket is waited for in `poll` and not in the read, which could sleep through its end: a socket set not to
/// block fails a plain read that finds nothing.
#[cfg(target_os = "macos")]
#[test]
#[allow(clippy::unwrap_used)] // WHY: a test
fn the_helpers_answer_is_not_waited_for_in_a_read() {
    let (ours, helper) = std::os::unix::net::UnixStream::pair().unwrap();
    ours.set_nonblocking(true).unwrap();
    let answering = std::thread::spawn(move || {
        // The connection, and its number a moment later.
        for part in [&b"k"[..], &7u64.to_be_bytes()[..]] {
            std::thread::sleep(Duration::from_millis(50));
            (&helper).write_all(part).unwrap();
        }
        helper
    });
    assert!(matches!(super::answer(&ours), Some(super::Answer::Lost(7))));
    drop(answering.join().unwrap());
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

/// Set for the process that [`a_full_table_of_descriptors_does_not_end_the_road`] runs itself again in.
const FULL_TABLE: &str = "DOZE_TEST_FULL_TABLE";

/// The process has no descriptor left when connections come. On the Mac `recvmsg` fails then (EMFILE or EMSGSIZE) and on
/// Linux it gives the answer without its descriptor: either way the helper is told of each it lost, and once there are
/// descriptors again the next ones are taken. In a process of its own: the limit is all of the process's, and other tests
/// open files.
#[test]
#[allow(clippy::unwrap_used)] // WHY: a test
fn a_full_table_of_descriptors_does_not_end_the_road() {
    if std::env::var_os(FULL_TABLE).is_none() {
        let name = std::thread::current().name().unwrap().to_owned();
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--nocapture"])
            .env(FULL_TABLE, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&run.stdout).into_owned();
        let failed = String::from_utf8_lossy(&run.stderr).into_owned();
        assert!(run.status.success(), "{said}{failed}");
        assert!(said.contains("1 passed"), "it ran there: {said}");
        return;
    }
    let dir = dir("full");
    let path = dir.join("vsock.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let handover = Handover::open(&path, 10_242).unwrap();
    let socket = listener.accept().unwrap().0;
    // A road that has ended fails the test: nothing more would come.
    let patience = Some(Duration::from_secs(10));
    socket.set_read_timeout(patience).unwrap();
    let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut lines = BufReader::new(socket.try_clone().unwrap()).lines();
    assert_eq!(lines.next().unwrap().unwrap(), "10242 8");
    // No descriptor is left from here on: the limit is lowered, and what is free under it taken.
    let old = getrlimit(Resource::Nofile);
    let low = Rlimit {
        current: Some(64),
        ..old
    };
    setrlimit(Resource::Nofile, low).unwrap();
    let mut taken: Vec<_> = std::iter::from_fn(|| ours.try_clone().ok()).collect();
    assert!(taken.len() < 64, "the table is full");
    for number in 1..=8 {
        super::fake::hand(&socket, Some((&ours, number))).unwrap();
    }
    // The first is lost for want of a descriptor before there is room again. (The reader looks every 50 ms.)
    std::thread::sleep(Duration::from_millis(300));
    taken.clear();
    let mut lost = Vec::new();
    let mut whole = 0;
    while lost.is_empty() {
        let line = lines.next().unwrap().unwrap();
        match line.strip_prefix("c ") {
            Some(number) => lost.push(number.parse::<u64>().unwrap()),
            None => whole += 1,
        }
    }
    assert_eq!(
        lost.first(),
        Some(&1),
        "the helper is told: {lost:?}, {whole}"
    );
    super::fake::hand(&socket, Some((&ours, 9))).unwrap();
    let one = handover.take(Duration::from_secs(10)).unwrap();
    assert!(!lost.contains(&one.number), "{one:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A connection that comes without its descriptor, as Linux gives it to a process that has none left: the helper is told
/// that it is done with, and the ones after it are taken as ever.
#[test]
#[allow(clippy::unwrap_used)] // WHY: a test
fn a_connection_that_comes_without_its_descriptor_does_not_end_the_road() {
    let dir = dir("lost");
    let path = dir.join("vsock.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let (tell, told) = std::sync::mpsc::channel();
    let helper = std::thread::spawn(move || {
        let socket = listener.accept().unwrap().0;
        let mut lines = BufReader::new(socket.try_clone().unwrap()).lines();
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
