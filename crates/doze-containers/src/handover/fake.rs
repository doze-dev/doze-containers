//! A helper's `vsock.sock` in a thread, for tests: each connection asked for is one end of a socket pair, handed
//! over with its number; the other end, the guest's, goes to `guest`. The numbers it is told are done with go to
//! `released`.

use std::io::{BufRead, BufReader, IoSlice, Write};
use std::mem::MaybeUninit;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

use doze_session::unix::Waited;
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};

pub(crate) struct Helper {
    pub(crate) path: PathBuf,
    pub(crate) guest: Receiver<UnixStream>,
    pub(crate) released: Receiver<u64>,
}

pub(crate) fn hand(socket: &UnixStream, made: Option<(&UnixStream, u64)>) -> std::io::Result<()> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    let mut bytes = vec![b'x'];
    let fds;
    if let Some((end, number)) = made {
        bytes = vec![b'k'];
        bytes.extend_from_slice(&number.to_be_bytes());
        fds = [std::os::fd::AsFd::as_fd(end)];
        control.push(SendAncillaryMessage::ScmRights(&fds));
    }
    sendmsg(
        socket,
        &[IoSlice::new(&bytes)],
        &mut control,
        SendFlags::empty(),
    )?;
    Ok(())
}

fn serve(
    client: UnixStream,
    make: bool,
    late: std::time::Duration,
    guest: &Sender<UnixStream>,
    released: &Sender<u64>,
) {
    let Ok(reading) = client.try_clone() else {
        return;
    };
    let mut number = 0u64;
    // Our end of every pair stays open here, as the real helper keeps the framework's descriptor until it is
    // told the connection is done with: a socket that is only in flight (SCM_RIGHTS), its sender's descriptor
    // closed, is now and then flushed by macOS's collector of descriptors in flight while other Unix
    // sockets close (its receiver then reads its end at once; measured with descriptors opened and closed
    // on other threads).
    let mut kept = std::collections::HashMap::new();
    for line in BufReader::new(Waited(reading)).lines() {
        let Ok(line) = line else { return };
        let words: Vec<&str> = line.split(' ').collect();
        match words.as_slice() {
            ["c", n] => {
                let n = n.parse().unwrap_or(0);
                kept.remove(&n);
                let _ = released.send(n);
            }
            [_, count] => {
                for _ in 0..count.parse().unwrap_or(0) {
                    number += 1;
                    if number > super::LOW as u64 {
                        std::thread::sleep(late);
                    }
                    let pair = if make { UnixStream::pair().ok() } else { None };
                    let sent = match &pair {
                        Some((ours, _)) => hand(&client, Some((ours, number))),
                        None => hand(&client, None),
                    };
                    if sent.is_err() {
                        return;
                    }
                    if let Some((ours, theirs)) = pair {
                        kept.insert(number, ours);
                        let _ = guest.send(theirs);
                    }
                }
            }
            _ => return,
        }
    }
    let _ = (&client).flush();
}

/// `make`: whether it makes connections, or fails every one (an agent without the port).
pub(crate) fn helper(dir: &Path, make: bool) -> Helper {
    helper_late(dir, make, std::time::Duration::ZERO)
}

/// As [`helper`], each connection after the first [`super::LOW`] handed over `late` after it was asked for (a
/// loaded machine's helper: a connection given back by then is idle before the new ones).
pub(crate) fn helper_late(dir: &Path, make: bool, late: std::time::Duration) -> Helper {
    let path = dir.join("vsock.sock");
    let listener = UnixListener::bind(&path).unwrap_or_else(|e| panic!("{e}"));
    let (guest, guest_end) = channel();
    let (released, released_end) = channel();
    std::thread::spawn(move || {
        // Side by side: an agent's link holds two connections to the helper.
        for client in listener.incoming().flatten() {
            let (guest, released) = (guest.clone(), released.clone());
            std::thread::spawn(move || serve(client, make, late, &guest, &released));
        }
    });
    Helper {
        path,
        guest: guest_end,
        released: released_end,
    }
}
