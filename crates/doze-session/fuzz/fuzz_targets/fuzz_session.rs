#![no_main]
//! Any bytes from the other side, in any cut, to a session with a window and to one without: no panic, no wait for ever,
//! and never more payload than came.

use std::io;
use std::sync::Mutex;

use doze_session::{Framed, Room, Wire};
use libfuzzer_sys::fuzz_target;

/// What the other side says, a few bytes at a time, and then its hang-up.
struct Said<'a>(Mutex<&'a [u8]>, usize);

impl Wire for Said<'_> {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut left = self.0.lock().unwrap();
        let (now, later) = left.split_at(buffer.len().min(self.1).min(left.len()));
        buffer[..now.len()].copy_from_slice(now);
        *left = later;
        Ok(now.len())
    }
    fn write_all(&self, _: &[u8]) -> io::Result<()> {
        Ok(())
    }
    fn close(&self) {}
}

fuzz_target!(|data: &[u8]| {
    let Some((&mode, said)) = data.split_first() else {
        return;
    };
    let room = (mode & 1 == 0).then_some(Room { send: 64, take: 256 });
    let first = said.len().min(usize::from(mode >> 5));
    let (first, rest) = said.split_at(first);
    let session = Framed::new(Said(Mutex::new(rest), usize::from(mode >> 1 & 15) + 1), first, room);
    if mode & 2 == 0 {
        // Waits for room, and so reads what comes.
        let _ = session.write_all(&[0; 1000]);
    }
    let (mut got, mut buffer) = (0, [0u8; 50]);
    while let Ok(n @ 1..) = session.read(&mut buffer) {
        got += n;
    }
    assert!(got <= said.len());
    let _ = session.finish();
});
