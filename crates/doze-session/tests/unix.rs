//! Reads that no end can pass by, and ends that arrive.
#![allow(clippy::unwrap_used)] // WHY: tests

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use doze_session::unix::Waited;
use doze_session::unix::{end, read, wait};

/// macOS loses an end only to a thread that goes to sleep in a read. A socket set not to block fails a plain read that finds
/// nothing, so this read slept somewhere else.
#[cfg(target_os = "macos")]
#[test]
fn a_read_waits_but_never_in_the_read() {
    let (ours, theirs) = UnixStream::pair().unwrap();
    ours.set_nonblocking(true).unwrap();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        (&theirs).write_all(b"x").unwrap();
        std::thread::sleep(Duration::from_millis(50));
        theirs.shutdown(Shutdown::Write).unwrap();
        theirs
    });
    let mut ours = Waited(ours);
    let mut got = [0u8; 4];
    assert_eq!(ours.read(&mut got).unwrap(), 1);
    assert_eq!(ours.read(&mut got).unwrap(), 0);
    drop(writer.join().unwrap());
}

#[test]
fn a_read_and_a_wait_keep_to_their_bounds() {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let bound = Duration::from_millis(30);
    let began = Instant::now();
    assert!(!wait(&ours, Some(bound)).unwrap());
    assert!(began.elapsed() >= bound);
    ours.set_read_timeout(Some(bound)).unwrap();
    let began = Instant::now();
    let refused = read(&ours, &mut [0u8; 1]).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::WouldBlock);
    assert!(began.elapsed() >= bound);
    // Bytes, and an end with nobody left to announce it, are seen at once.
    (&theirs).write_all(b"x").unwrap();
    theirs.shutdown(Shutdown::Write).unwrap();
    assert!(wait(&ours, None).unwrap());
    assert_eq!(read(&ours, &mut [0u8; 4]).unwrap(), 1);
    assert_eq!(read(&ours, &mut [0u8; 4]).unwrap(), 0);
}

#[test]
fn a_reader_that_waits_is_woken_by_an_end_from_either_side() {
    for by_peer in [true, false] {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let ending = if by_peer { &theirs } else { &ours }.try_clone().unwrap();
        let ender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            end(&ending);
        });
        ours.set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        assert_eq!(read(&ours, &mut [0u8; 1]).unwrap(), 0);
        ender.join().unwrap();
    }
}

/// macOS refuses a `shutdown` both ways once the peer has half-closed, and tells the peer nothing.
#[test]
fn a_peer_that_half_closed_first_sees_the_end_beside_an_open_duplicate() {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let kept = ours.try_clone().unwrap();
    theirs.shutdown(Shutdown::Write).unwrap();
    end(&ours);
    assert!(wait(&theirs, Some(Duration::from_secs(1))).unwrap());
    assert_eq!(read(&theirs, &mut [0u8; 1]).unwrap(), 0);
    drop(kept);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut theirs = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let mut ours = listener.accept().unwrap().0;
    let kept = ours.try_clone().unwrap();
    theirs.shutdown(Shutdown::Write).unwrap();
    assert_eq!(ours.read(&mut [0u8; 1]).unwrap(), 0);
    end(&ours);
    assert!(wait(&theirs, Some(Duration::from_secs(1))).unwrap());
    assert_eq!(theirs.read(&mut [0u8; 1]).unwrap(), 0);
    drop(kept);
}

/// Lets an end come as a reader goes to sleep, again and again: how often, or at which time the reader slept through it.
fn ends_at_the_entry(by_peer: bool, within: Duration) -> Result<usize, usize> {
    let (slot, go) = (
        Arc::new(std::sync::Mutex::new(None)),
        Arc::new(AtomicUsize::new(0)),
    );
    let (entering, done) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let over = Arc::new(AtomicBool::new(false));
    let reader = {
        let (slot, go, entering, done, over) = (
            slot.clone(),
            go.clone(),
            entering.clone(),
            done.clone(),
            over.clone(),
        );
        std::thread::spawn(move || {
            for round in 1.. {
                while go.load(Ordering::Acquire) < round {
                    if over.load(Ordering::Relaxed) {
                        return;
                    }
                    std::hint::spin_loop();
                }
                let socket: UnixStream = slot.lock().unwrap().take().unwrap();
                entering.store(round, Ordering::Release);
                assert_eq!(read(&socket, &mut [0u8; 8]).unwrap(), 0);
                done.store(round, Ordering::Release);
            }
        })
    };
    let (began, mut rounds) = (Instant::now(), 0);
    while began.elapsed() < within {
        rounds += 1;
        let (ours, theirs) = UnixStream::pair().unwrap();
        let ending = if by_peer {
            theirs.try_clone()
        } else {
            ours.try_clone()
        }
        .unwrap();
        *slot.lock().unwrap() = Some(ours);
        go.store(rounds, Ordering::Release);
        while entering.load(Ordering::Acquire) < rounds {
            std::hint::spin_loop();
        }
        // The first 2 us of the read, where the end is lost.
        let delay = Duration::from_nanos(rounds as u64 * 37 % 2000);
        let entered = Instant::now();
        while entered.elapsed() < delay {
            std::hint::spin_loop();
        }
        end(&ending);
        let ended = Instant::now();
        while done.load(Ordering::Acquire) < rounds {
            if ended.elapsed() > Duration::from_millis(100) {
                return Err(rounds);
            }
            std::hint::spin_loop();
        }
        drop(theirs);
    }
    over.store(true, Ordering::Relaxed);
    reader.join().unwrap();
    Ok(rounds)
}

/// The race itself, about 100,000 ends a second. With `DOZE_CONTAINERS_UNBOUNDED_READS=1` it fails within a moment.
#[test]
#[ignore = "stress: some million ends in 30 s, on two processors"]
fn no_end_is_slept_through_at_the_entry() {
    for by_peer in [true, false] {
        let ends = ends_at_the_entry(by_peer, Duration::from_secs(15));
        eprintln!("ends by the peer {by_peer}: {ends:?}");
        assert!(ends.is_ok(), "slept through: {ends:?}");
    }
}
