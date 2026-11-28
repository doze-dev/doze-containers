//! A process's standard streams: pipes, or a terminal, and the threads that carry them to and from the channel.

use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

use rustix::fs::{Mode, OFlags, openat};
use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, SocketFlags, SocketType, recvmsg, sendmsg, socketpair,
};
use rustix::pipe::{PipeFlags, pipe_with};
use rustix::pty::{OpenptFlags, ioctl_tiocgptpeer, unlockpt};

use crate::link::SharedSink;
use crate::mux::Channel;

/// The child's three descriptors, and the agent's ends of them.
pub(crate) struct Wiring {
    /// What becomes 0, 1 and 2 in the child.
    pub(crate) child: [OwnedFd; 3],
    /// Where the agent writes the process's input; `None` when its input is `/dev/null`.
    input: Option<OwnedFd>,
    /// What the agent reads the process's output from.
    outputs: Vec<(Channel, OwnedFd)>,
    /// The terminal's controlling end, for `resize`.
    terminal: Option<OwnedFd>,
    /// For a terminal: the socket the child sends it over (our end, the child's end).
    handover: Option<(OwnedFd, OwnedFd)>,
}

fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    Ok(pipe_with(PipeFlags::CLOEXEC)?)
}

/// Three pipes; standard input is `/dev/null` unless the spec keeps it open.
pub(crate) fn pipes(open_stdin: bool) -> io::Result<Wiring> {
    let (stdin, input) = if open_stdin {
        let (read, write) = pipe()?;
        (read, Some(write))
    } else {
        (File::open("/dev/null")?.into(), None)
    };
    let (out_read, out_write) = pipe()?;
    let (err_read, err_write) = pipe()?;
    Ok(Wiring {
        child: [stdin, out_write, err_write],
        input,
        outputs: vec![(Channel::Stdout, out_read), (Channel::Stderr, err_read)],
        terminal: None,
        handover: None,
    })
}

/// For a process with a terminal. The terminal has to come from the container's own `/dev/pts` (one from the
/// agent's would have no name inside, and `tty` would say "not a tty"), so the child opens it once it is inside
/// and sends the controlling end back over a socket. Until then its standard streams are `/dev/null`.
pub(crate) fn terminal() -> io::Result<Wiring> {
    let null = || File::open("/dev/null").map(OwnedFd::from);
    let (ours, theirs) = socketpair(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC,
        None,
    )?;
    Ok(Wiring {
        child: [null()?, null()?, null()?],
        input: None,
        outputs: Vec::new(),
        terminal: None,
        handover: Some((ours, theirs)),
    })
}

/// The child's half of the handover: opens a terminal in the container's `/dev/pts` (`pts` is that directory),
/// sends its controlling end to the agent, and returns the far end.
pub(crate) fn open_terminal(pts: BorrowedFd<'_>, socket: &OwnedFd) -> io::Result<OwnedFd> {
    let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC;
    let near = openat(pts, "ptmx", flags, Mode::empty())?;
    unlockpt(&near)?;
    let far = ioctl_tiocgptpeer(
        &near,
        OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC,
    )?;
    let fds = [near.as_fd()];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut ancillary = SendAncillaryBuffer::new(&mut space);
    ancillary.push(SendAncillaryMessage::ScmRights(&fds));
    sendmsg(
        socket,
        &[io::IoSlice::new(b"t")],
        &mut ancillary,
        SendFlags::empty(),
    )?;
    Ok(far)
}

fn receive_terminal(socket: &OwnedFd) -> io::Result<OwnedFd> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut ancillary = RecvAncillaryBuffer::new(&mut space);
    let mut byte = [0u8; 1];
    recvmsg(
        socket,
        &mut [io::IoSliceMut::new(&mut byte)],
        &mut ancillary,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    for message in ancillary.drain() {
        if let RecvAncillaryMessage::ScmRights(mut fds) = message
            && let Some(fd) = fds.next()
        {
            return Ok(fd);
        }
    }
    Err(io::Error::other("the child sent no terminal"))
}

impl Wiring {
    /// The child's descriptors moved above `floor`, as `sys::spawn` needs them: standard input, output and
    /// error, then (last) the socket for the terminal handover, or `/dev/null` when there is no terminal.
    pub(crate) fn child_above(&self, floor: i32) -> io::Result<Vec<OwnedFd>> {
        let above = |fd: &OwnedFd| Ok(rustix::io::fcntl_dupfd_cloexec(fd, floor)?);
        let mut fds: Vec<OwnedFd> = self.child.iter().map(above).collect::<io::Result<_>>()?;
        fds.push(match &self.handover {
            Some((_, theirs)) => above(theirs)?,
            None => above(&File::open("/dev/null")?.into())?,
        });
        Ok(fds)
    }

    /// After the clone: waits for the child to send its terminal, if it is to have one. A child that fails
    /// before it gets that far closes the socket, and its report says why; then there is simply no terminal.
    pub(crate) fn settle(&mut self) {
        let Some((ours, theirs)) = self.handover.take() else {
            return;
        };
        drop(theirs);
        let Ok(near) = receive_terminal(&ours) else {
            return;
        };
        let copy = |fd: &OwnedFd| rustix::io::fcntl_dupfd_cloexec(fd, 0);
        if let (Ok(input), Ok(output)) = (copy(&near), copy(&near)) {
            self.input = Some(input);
            self.outputs = vec![(Channel::Stdout, output)];
        }
        self.terminal = Some(near);
    }
}

/// The agent's side of a running process's streams.
pub(crate) struct Streams {
    input: Option<Sender<Vec<u8>>>,
    terminal: Option<OwnedFd>,
    pumps: Vec<JoinHandle<()>>,
}

fn pump_out(ticket: String, channel: Channel, from: OwnedFd, sink: SharedSink) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut from = File::from(from);
        let mut buffer = vec![0u8; crate::mux::CHUNK];
        loop {
            match from.read(&mut buffer) {
                // A terminal whose far end is closed reads as an error (EIO), which is its end of file.
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if sink
                        .output(&ticket, channel, buffer.get(..read).unwrap_or_default())
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
        let _ = sink.output_end(&ticket, channel);
    })
}

fn pump_in(into: OwnedFd, bytes: Receiver<Vec<u8>>) {
    std::thread::spawn(move || {
        let mut into = File::from(into);
        // The loop ends when the sender is dropped (the engine closed the input, or the process is gone);
        // dropping `into` then closes the process's standard input.
        for chunk in bytes {
            if into.write_all(&chunk).is_err() {
                break;
            }
        }
    });
}

impl Wiring {
    /// Starts the threads. The child's ends are closed here, so the agent sees the streams end when the process's
    /// own copies close.
    pub(crate) fn run(self, ticket: &str, sink: &SharedSink) -> Streams {
        let Wiring {
            child,
            input,
            outputs,
            terminal,
            handover,
        } = self;
        drop(handover);
        drop(child);
        let input = input.map(|fd| {
            let (sender, receiver) = channel();
            pump_in(fd, receiver);
            sender
        });
        let pumps = outputs
            .into_iter()
            .map(|(channel, fd)| pump_out(ticket.to_owned(), channel, fd, sink.clone()))
            .collect();
        Streams {
            input,
            terminal,
            pumps,
        }
    }
}

impl Streams {
    /// Queues bytes for the process's standard input. Bytes for a process with no input are dropped.
    pub(crate) fn write(&self, bytes: Vec<u8>) {
        if let Some(input) = &self.input {
            let _ = input.send(bytes);
        }
    }

    /// Closes the process's standard input once what is queued has been written.
    pub(crate) fn close_input(&mut self) {
        self.input = None;
    }

    /// Sets the terminal's size.
    pub(crate) fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        let Some(terminal) = &self.terminal else {
            return Err(io::Error::other("the process has no terminal"));
        };
        let size = rustix::termios::Winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        Ok(rustix::termios::tcsetwinsize(terminal.as_fd(), size)?)
    }

    /// Gives up the output threads, to be joined when the process has ended; the input closes.
    pub(crate) fn finish(mut self) -> Vec<JoinHandle<()>> {
        self.input = None;
        std::mem::take(&mut self.pumps)
    }
}
