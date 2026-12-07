//! The engine's socket inside containers.
//!
//! A container that binds the engine's API socket (`-v /var/run/docker.sock:/var/run/docker.sock`) cannot be
//! given the socket itself: it is on the host, and a socket does not work across a shared directory. It gets
//! a Unix socket the agent listens on. Each connection made to it is kept, untouched, under a ticket of the
//! agent's making, and the engine is told with a `socket-connection` event; the engine then opens a stream
//! connection with that ticket and the two are one: bytes are copied both ways with nothing held, and the
//! end of one direction is passed on as a half-close. This is `dial` in the other direction.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Event, Frame};
use doze_containers_proto::{Fault, StreamTicket};

use crate::ids::Layout;
use crate::linux::channel::Channel;
use crate::linux::conn::Conn;
use crate::linux::host;
use crate::linux::hostports::Held;

/// How long a connection waits for the engine to come for it.
const UNCLAIMED: Duration = Duration::from_secs(30);
/// What every ticket made here begins with.
const PREFIX: &str = "engine-socket.";

struct Listening {
    path: PathBuf,
    /// Cleared when the engine no longer names the host path: connections are then closed as they arrive.
    active: Arc<AtomicBool>,
}

#[derive(Default)]
struct Inner {
    /// The listening socket of each host path.
    listening: BTreeMap<String, Listening>,
    waiting: HashMap<String, (Held, Instant)>,
    /// The two ends of every connection being copied, to close them all when the engine goes.
    live: Vec<(String, Conn, Held)>,
    next: u64,
    channel: Option<Arc<Channel>>,
}

/// The sockets that stand for the engine's, and the connections made to them.
#[derive(Clone)]
pub(crate) struct Sockets {
    inner: Arc<Mutex<Inner>>,
    /// Where the listening sockets are: `<state>/sockets`.
    dir: PathBuf,
    /// The containers' cgroups, as `/proc/<pid>/cgroup` names them (`/doze`).
    cgroups: String,
}

impl Sockets {
    pub(crate) fn new(layout: &Layout) -> Self {
        let cgroups = layout.cgroups.strip_prefix("/sys/fs/cgroup");
        let cgroups =
            cgroups.map_or_else(|_| layout.cgroups.clone(), |rest| Path::new("/").join(rest));
        Self {
            inner: Arc::default(),
            dir: layout.state.join("sockets"),
            cgroups: cgroups.display().to_string(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The same sockets, with where their `socket-connection` events go.
    pub(crate) fn announced_on(self, channel: &Arc<Channel>) -> Self {
        self.lock().channel = Some(channel.clone());
        self
    }

    /// Listens for each host path that has no socket yet; the others named before stop taking connections.
    pub(crate) fn listen_for(&self, paths: &[String]) -> Result<(), Fault> {
        let what = "making a socket to stand for the engine's";
        std::fs::create_dir_all(&self.dir).map_err(|e| host(what, e))?;
        let mut inner = self.lock();
        for (path, listening) in &inner.listening {
            listening
                .active
                .store(paths.contains(path), Ordering::Relaxed);
        }
        for path in paths {
            if inner.listening.contains_key(path) {
                continue;
            }
            let at = self.dir.join(format!("{}.sock", inner.listening.len()));
            let _ = std::fs::remove_file(&at);
            let listener = UnixListener::bind(&at).map_err(|e| host(what, e))?;
            // Docker's own socket is root's, mode 660.
            std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o660))
                .map_err(|e| host(what, e))?;
            let active = Arc::new(AtomicBool::new(true));
            let listening = Listening {
                path: at,
                active: active.clone(),
            };
            inner.listening.insert(path.clone(), listening);
            let (sockets, path) = (self.clone(), path.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    if active.load(Ordering::Relaxed) {
                        let container = sockets.container_of(&stream);
                        sockets.arrived(&path, Held::Unix(stream), container);
                    }
                }
            });
        }
        Ok(())
    }

    /// The agent's listening socket for a host path, as a path of the agent's view.
    pub(crate) fn path_of(&self, host_path: &str) -> Option<String> {
        let inner = self.lock();
        let listening = inner.listening.get(host_path)?;
        Some(listening.path.display().to_string())
    }

    /// The container a connecting process is in: the first part of its cgroup under the containers' cgroups.
    fn container_of(&self, stream: &UnixStream) -> Option<String> {
        let pid = rustix::net::sockopt::socket_peercred(stream).ok()?.pid;
        let cgroup =
            std::fs::read_to_string(format!("/proc/{}/cgroup", pid.as_raw_nonzero())).ok()?;
        let line = cgroup.lines().find_map(|line| line.strip_prefix("0::"))?;
        let rest = line
            .strip_prefix(self.cgroups.as_str())?
            .strip_prefix('/')?;
        let id = rest.split('/').next()?;
        (!id.is_empty()).then(|| id.to_owned())
    }

    /// A connection to the engine came, to the socket or port called `socket`, from a process of `container`.
    pub(crate) fn arrived(&self, socket: &str, stream: Held, container: Option<String>) {
        let mut inner = self.lock();
        inner
            .waiting
            .retain(|_, (_, since)| since.elapsed() < UNCLAIMED);
        inner.next += 1;
        let ticket = format!("{PREFIX}{}", inner.next);
        inner
            .waiting
            .insert(ticket.clone(), (stream, Instant::now()));
        let channel = inner.channel.clone();
        drop(inner);
        let event = Event::SocketConnection {
            socket: socket.to_owned(),
            stdio: StreamTicket(ticket),
            container,
        };
        if let Some(channel) = channel {
            channel.event(&Frame::Event(event));
        }
    }

    /// Whether a connection waits under `ticket`.
    pub(crate) fn holds(&self, ticket: &str) -> bool {
        ticket.starts_with(PREFIX) && self.lock().waiting.contains_key(ticket)
    }

    /// The engine came with `ticket`: after `greeting`, `conn` and the container's connection are one.
    /// Returns `false` (and leaves `conn` alone) if nothing waits under that ticket. Blocks until both
    /// directions have ended.
    pub(crate) fn serve(&self, ticket: &str, conn: &Conn, greeting: &[u8]) -> bool {
        let Some((stream, _)) = self.lock().waiting.remove(ticket) else {
            return false;
        };
        let (Ok(from_engine), Ok(mut to_container), Ok(held), Ok(held_stream)) = (
            conn.try_clone(),
            stream.try_clone(),
            conn.try_clone(),
            stream.try_clone(),
        ) else {
            return true;
        };
        if conn.write_all(greeting).is_err() {
            return true;
        }
        self.lock()
            .live
            .push((ticket.to_owned(), held, held_stream));
        let upward = std::thread::spawn(move || {
            let mut buffer = vec![0u8; 64 * 1024];
            while let Ok(read) = from_engine.read(&mut buffer) {
                let bytes = buffer.get(..read).unwrap_or_default();
                if read == 0 || to_container.write_all(bytes).is_err() {
                    break;
                }
            }
            let _ = to_container.shutdown(Shutdown::Write);
        });
        let mut from_container = stream;
        let mut buffer = vec![0u8; 64 * 1024];
        while let Ok(read) = from_container.read(&mut buffer) {
            let bytes = buffer.get(..read).unwrap_or_default();
            if read == 0 || conn.write_all(bytes).is_err() {
                break;
            }
        }
        conn.close_write();
        let _ = upward.join();
        conn.close();
        let _ = from_container.shutdown(Shutdown::Both);
        self.lock().live.retain(|(live, _, _)| live != ticket);
        true
    }

    /// The engine has gone: every connection made to it is closed, at both ends. The listening sockets
    /// stay, for the engine that comes next.
    pub(crate) fn close_all(&self) {
        let mut inner = self.lock();
        inner.waiting.clear();
        for (_, conn, stream) in inner.live.drain(..) {
            conn.close();
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}
