//! TCP ports inside a container that lead to the engine (`engine-ports`).
//!
//! A program that speaks only TCP (BuildKit, pushing to the engine's registry and pulling local images from it)
//! cannot use the engine's socket. For such a container the agent listens on `127.0.0.1:<port>` inside the
//! container's own network namespace: nothing on the host, on the VM's network or on any bridge listens, so
//! only the processes of that namespace can connect. Each connection is handed to the engine exactly as a
//! connection to the engine's socket is (`hostsock`), announced under the port's name.
//!
//! A listener lives no longer than its container's process: the container's listeners are closed when its
//! first process ends, when the engine sends it a new list, and with everything else when the agent ends. The
//! listening socket holds the namespace, so one left open would keep the namespace after the container.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use doze_containers_proto::Fault;
use doze_containers_proto::guest::EnginePort;

use crate::linux::host;
use crate::linux::hostsock::Sockets;

/// A connection a container made to the engine: to the engine's socket, or to one of its engine ports.
pub(crate) enum Held {
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl Held {
    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        Ok(match self {
            Self::Unix(s) => Self::Unix(s.try_clone()?),
            Self::Tcp(s) => Self::Tcp(s.try_clone()?),
        })
    }

    pub(crate) fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        match self {
            Self::Unix(s) => s.shutdown(how),
            Self::Tcp(s) => s.shutdown(how),
        }
    }
}

impl Read for Held {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Unix(s) => s.read(buffer),
            Self::Tcp(s) => s.read(buffer),
        }
    }
}

impl Write for Held {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self {
            Self::Unix(s) => s.write(bytes),
            Self::Tcp(s) => s.write(bytes),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// One port listened on.
struct Open {
    /// A second descriptor of the listening socket: shutting it wakes the thread that accepts.
    listener: TcpListener,
    closed: Arc<AtomicBool>,
}

impl Open {
    fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        // On Linux a shut listening socket fails the `accept` that waits on it (EINVAL).
        let _ = rustix::net::shutdown(&self.listener, rustix::net::Shutdown::Read);
    }
}

/// The engine ports of every running container.
#[derive(Clone, Default)]
pub(crate) struct Ports(Arc<Mutex<BTreeMap<String, Vec<Open>>>>);

impl Ports {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Vec<Open>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Listens on each port in the namespace of `pid`, after closing the container's ports before. All or
    /// nothing: a port that cannot be bound closes those just opened.
    pub(crate) fn set(
        &self,
        sockets: &Sockets,
        container: &str,
        pid: u32,
        ports: &[EnginePort],
    ) -> Result<(), Fault> {
        self.close(container);
        if ports.is_empty() {
            return Ok(());
        }
        let path = format!("/proc/{pid}/ns/net");
        let netns = File::open(&path).map_err(|e| host(format!("opening {path}"), e))?;
        let mut opened = Vec::new();
        for port in ports {
            let bound = crate::linux::net::inside(netns.as_fd(), || {
                TcpListener::bind((Ipv4Addr::LOCALHOST, port.port))
            });
            let listening = bound.and_then(|l| Ok((l.try_clone()?, l)));
            let (held, listener) = match listening {
                Ok(pair) => pair,
                Err(e) => {
                    opened.iter().for_each(Open::close);
                    let what = format!("listening on 127.0.0.1:{} in {container}", port.port);
                    return Err(host(what, e));
                }
            };
            let closed = Arc::new(AtomicBool::new(false));
            accept(
                listener,
                Arc::clone(&closed),
                sockets.clone(),
                container,
                &port.name,
            );
            opened.push(Open {
                listener: held,
                closed,
            });
        }
        self.lock().insert(container.to_owned(), opened);
        Ok(())
    }

    /// Closes the container's ports, if it has any.
    pub(crate) fn close(&self, container: &str) {
        if let Some(open) = self.lock().remove(container) {
            open.iter().for_each(Open::close);
        }
    }
}

/// The thread that takes a port's connections until it is closed.
fn accept(
    listener: TcpListener,
    closed: Arc<AtomicBool>,
    sockets: Sockets,
    container: &str,
    name: &str,
) {
    let (container, name) = (container.to_owned(), name.to_owned());
    let _ = std::thread::Builder::new()
        .name("engine-port".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            loop {
                let taken = listener.accept();
                if closed.load(Ordering::Relaxed) {
                    break;
                }
                match taken {
                    Ok((stream, _)) => {
                        sockets.arrived(&name, Held::Tcp(stream), Some(container.clone()))
                    }
                    // Out of descriptors, or a connection reset before it was taken: not the end.
                    Err(_) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
        });
}
