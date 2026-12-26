//! Sessions on socket pairs whose buffers stand for the framework's: a stream nobody reads never fills them.

#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)] // WHY: tests

use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::time::Duration;

use doze_session::{Framed, Room, WINDOW, Windowed, Windows, Wire, windows_of};

const PATIENCE: Duration = Duration::from_secs(20);
const WIDE: Option<Room> = Some(Room {
    send: WINDOW,
    take: WINDOW,
});

/// A connection that counts what is on its way: written by this side and not read by the other.
struct Counted<'a> {
    socket: UnixStream,
    ours: &'a AtomicUsize,
    theirs: &'a AtomicUsize,
    most: &'a AtomicUsize,
}

impl Wire for Counted<'_> {
    fn read(&self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let n = Wire::read(&self.socket, buffer)?;
        self.theirs.fetch_sub(n, Ordering::SeqCst);
        Ok(n)
    }
    fn write_all(&self, bytes: &[u8]) -> std::io::Result<()> {
        let now = self.ours.fetch_add(bytes.len(), Ordering::SeqCst) + bytes.len();
        self.most.fetch_max(now, Ordering::SeqCst);
        Wire::write_all(&self.socket, bytes)
    }
    fn close(&self) {
        self.socket.close();
    }
}

/// Runs `test`, or fails: a session that hangs must not hang the suite.
fn within<T: Send + 'static>(what: &str, test: impl FnOnce() -> T + Send + 'static) -> T {
    let (tell, told) = channel();
    std::thread::spawn(move || tell.send(test()));
    told.recv_timeout(PATIENCE)
        .unwrap_or_else(|_| panic!("{what}: not over within {PATIENCE:?}"))
}

/// A pair with the room the framework's socket has: 512 KiB each way.
fn pair() -> (UnixStream, UnixStream) {
    let (a, b) = UnixStream::pair().unwrap();
    for end in [&a, &b] {
        rustix::net::sockopt::set_socket_send_buffer_size(end, 512 * 1024).unwrap();
        rustix::net::sockopt::set_socket_recv_buffer_size(end, 512 * 1024).unwrap();
    }
    (a, b)
}

#[test]
fn an_opening_line_says_the_window_and_one_without_has_none() {
    #[derive(serde::Serialize)]
    struct Line {
        proto: u32,
    }
    let line = doze_containers_proto::wire::encode(&Windowed {
        line: &Line { proto: 2 },
        windows: Windows::ASKED,
    })
    .unwrap();
    assert_eq!(line, b"{\"proto\":2,\"window\":262144,\"first\":4096}\n");
    assert_eq!(windows_of(&line), Some(Windows::ASKED));
    assert_eq!(windows_of(b"{\"proto\":2}"), None);
    assert_eq!(windows_of(b"no line"), None);
}

/// The defect: what one side sent with the other not reading was as much as the connection took.
#[test]
fn a_stream_nobody_reads_never_has_more_than_the_window_on_its_way() {
    let ((up, held_back), most) = within("a stream nobody reads", || {
        let (a, b) = pair();
        let (up, down, most) = (
            AtomicUsize::new(0),
            AtomicUsize::new(0),
            AtomicUsize::new(0),
        );
        let ours = Framed::new(
            Counted {
                socket: a,
                ours: &up,
                theirs: &down,
                most: &most,
            },
            &[],
            WIDE,
        );
        let theirs = Framed::new(
            Counted {
                socket: b,
                ours: &down,
                theirs: &up,
                most: &most,
            },
            &[],
            WIDE,
        );
        let stopped = std::thread::scope(|scope| {
            // Pieces of every size, single bytes among them: a header costs 4 bytes too.
            let writer = scope.spawn(|| {
                for n in 0..3000usize {
                    if ours.write_all(&vec![7u8; 1 + (n * n) % 5000]).is_err() {
                        return;
                    }
                }
            });
            std::thread::sleep(Duration::from_millis(300));
            let stopped = (up.load(Ordering::SeqCst), !writer.is_finished());
            // Read to the end, so that a writer without a window fails the test and does not hang it.
            let mut buffer = vec![0u8; 100_000];
            let closer = scope.spawn(|| {
                let _ = writer.join();
                ours.close_write();
            });
            while matches!(theirs.read(&mut buffer), Ok(1..)) {}
            closer.join().unwrap();
            stopped
        });
        (stopped, most.into_inner())
    });
    assert!(most <= WINDOW as usize, "{most} bytes on the way");
    assert!(held_back, "7 MB went where 256 KiB fit");
    assert!(up > WINDOW as usize / 2, "{up}: the window is used");
}

/// `docker run -i … cat` with more than fits: the far side is one thread that writes back what it reads, and this side
/// writes on one thread and reads on another. In both directions' interest neither may wait for the other for ever.
#[test]
fn an_echo_of_far_more_than_the_window_comes_back_whole() {
    let sent: Vec<u8> = (0..8_000_000u32).map(|i| (i % 251) as u8).collect();
    let expected = sent.clone();
    let got = within("the echo", move || {
        let (a, b) = pair();
        let ours = Framed::new(a, &[], Some(Windows::ASKED.at_the_engine()));
        let theirs = Framed::new(b, &[], Some(Windows::ASKED.at_the_agent()));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut buffer = vec![0u8; 100_000];
                while let Ok(n @ 1..) = theirs.read(&mut buffer) {
                    theirs.write_all(&buffer[..n]).unwrap();
                }
                theirs.close_write();
                assert_eq!(theirs.finish(), Some(Vec::new()));
            });
            scope.spawn(|| {
                ours.write_all(&sent).unwrap();
                ours.close_write();
            });
            let (mut got, mut buffer) = (Vec::new(), vec![0u8; 70_000]);
            while let Ok(n @ 1..) = ours.read(&mut buffer) {
                got.extend_from_slice(&buffer[..n]);
            }
            assert_eq!(ours.finish(), Some(Vec::new()), "nothing is left over");
            got
        })
    });
    assert!(got == expected, "{} bytes came back", got.len());
}

/// Once a stream is read ahead, a reader that stops leaves nothing on the connection itself: the framework's socket is
/// empty, and what is held is no more than the window.
#[test]
fn a_reader_that_stops_leaves_the_connection_empty() {
    use std::sync::Arc;
    within("a reader that stops", || {
        let (a, b) = pair();
        let look = a.try_clone().unwrap();
        let ours = Arc::new(Framed::new(a, &[], Some(Windows::ASKED.at_the_engine())));
        let theirs = Arc::new(Framed::new(b, &[], Some(Windows::ASKED.at_the_agent())));
        let writer = {
            let theirs = Arc::clone(&theirs);
            std::thread::spawn(move || theirs.write_all(&vec![1u8; 4_000_000]))
        };
        assert!(ours.read(&mut [0u8; 2000]).unwrap() > 0);
        let ahead = {
            let ours = Arc::clone(&ours);
            std::thread::spawn(move || ours.read_ahead())
        };
        ours.widen(WINDOW);
        ours.tell();
        std::thread::sleep(Duration::from_millis(300));
        assert!(!writer.is_finished(), "the writer is held back");
        assert_eq!(rustix::io::ioctl_fionread(&look).unwrap(), 0);
        // It reads on: all of it comes.
        let (mut got, mut buffer) = (0, vec![0u8; 50_000]);
        while got < 3_000_000 {
            got += ours.read(&mut buffer).unwrap();
        }
        ours.cut();
        ahead.join().unwrap();
        assert!(writer.join().unwrap().is_err(), "a cut wakes the writer");
    });
}

/// A side from before windows: plain frames each way, nothing held back and no word added.
#[test]
fn without_windows_the_connection_carries_plain_frames() {
    let (a, mut b) = UnixStream::pair().unwrap();
    let ours = Framed::new(a, b"\0\0\0\x02hi\0\0\0\0next", None);
    ours.write_all(b"out").unwrap();
    let mut buffer = [0u8; 16];
    assert_eq!(ours.read(&mut buffer).unwrap(), 2);
    assert_eq!(ours.finish(), Some(b"next".to_vec()));
    let mut wrote = [0u8; 11];
    std::io::Read::read_exact(&mut b, &mut wrote).unwrap();
    assert_eq!(&wrote, b"\0\0\0\x03out\0\0\0\0");
    drop(ours);
    assert_eq!(std::io::Read::read(&mut b, &mut buffer).unwrap(), 0);
}

/// A connection that hands over a few bytes at a time.
struct Dribble(UnixStream, usize);

impl Wire for Dribble {
    fn read(&self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let n = buffer.len().min(self.1);
        Wire::read(&self.0, &mut buffer[..n])
    }
    fn write_all(&self, bytes: &[u8]) -> std::io::Result<()> {
        Wire::write_all(&self.0, bytes)
    }
    fn close(&self) {
        self.0.close();
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(24))]
    /// Whatever the cuts, two sessions after one another on a connection carry their bytes and leave nothing.
    #[test]
    fn sessions_follow_one_another_whatever_the_cuts(
        cut in 1usize..9,
        room in 5u32..200,
        up in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..3000),
        down in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..3000),
    ) {
        within("two sessions", move || {
            let (a, b) = UnixStream::pair().unwrap();
            let (a, b) = (Dribble(a, cut), Dribble(b, cut));
            let room = Some(Room { send: room, take: room });
            for _ in 0..2 {
                std::thread::scope(|scope| {
                    for (end, out, want) in [(&a, &up, &down), (&b, &down, &up)] {
                        scope.spawn(move || {
                            let side = Framed::new(end, &[], room);
                            std::thread::scope(|s| {
                                s.spawn(|| {
                                    side.write_all(out).unwrap();
                                    side.close_write();
                                });
                                let (mut got, mut buffer) = (Vec::new(), [0u8; 97]);
                                while let Ok(n @ 1..) = side.read(&mut buffer) {
                                    got.extend_from_slice(&buffer[..n]);
                                }
                                assert_eq!(&got, want);
                            });
                            assert_eq!(side.finish(), Some(Vec::new()));
                        });
                    }
                });
            }
        });
    }
}
