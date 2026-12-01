//! A container's files, in and out: `archive-stat`, `archive-get`, `archive-put`, `export` and `changes`.
//!
//! A request is answered at once (the path is found, or it is not, in Docker's words) and what it found is
//! held under the request's ticket. The engine then opens a stream connection with the ticket, as it does
//! for a dialled connection, and the archive goes over it: out, ending with the tar end marker; or in, after
//! which the agent writes one line (an `ok` or an `err` frame with id 0) and closes. A ticket nobody comes
//! for is dropped after 30 seconds. `release` ends a container's transfers first, so nothing holds its root
//! open when it is unmounted.

mod changes;
mod get;
mod put;
mod scope;

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::os::fd::AsFd;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, Frame};
use doze_containers_proto::{ErrorCode, Fault, wire};
use doze_runspec::{MountSource, RunPlan};
use rustix::fs::{FileType, Mode, OFlags, StatVfsMountFlags, fstatvfs, open};

use crate::cpath::Asked;
use crate::ids::Layout;
use crate::linux::conn::Conn;
use crate::linux::rootfs::Stack;
use scope::Scope;

/// How long what a request found waits for the engine to come for it.
const UNCLAIMED: Duration = Duration::from_secs(30);
/// How long `release` waits for a container's transfers to let go of its files.
const LET_GO: Duration = Duration::from_secs(5);
/// The most of `/etc/passwd` or `/etc/group` that is read to find a user.
const MOST: u64 = 4 << 20;
/// The most a list of changes may be, as JSON, to go in one answer: under the protocol's line limit.
const ONE_ANSWER: usize = 900 * 1024;

enum Job {
    Get(get::Job),
    Put(put::Job),
    /// Bytes ready to send: a list of changes.
    Lines(Vec<u8>),
}

#[derive(Default)]
struct Inner {
    /// What waits for the engine, by ticket, with its container.
    waiting: HashMap<String, (Job, String, Instant)>,
    /// The connection of every transfer under way, by ticket, with its container.
    live: Vec<(String, String, Conn)>,
}

/// The transfers: promised and under way.
#[derive(Clone, Default)]
pub(crate) struct Transfers(Arc<(Mutex<Inner>, Condvar)>);

/// What a transfer goes over: a stream connection (or a stream session's end of its socket pair), or a stream
/// session's frames taken straight off the dial-port connection ([`crate::session::Framed`]).
pub(crate) trait Pipe {
    /// What the engine sent; 0 at its end.
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize>;
    /// Writes all of `bytes`.
    fn write_all(&self, bytes: &[u8]) -> io::Result<()>;
    /// The end of what this side sends.
    fn close_write(&self);
}

impl Pipe for Conn {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        Conn::read(self, buffer)
    }
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        Conn::write_all(self, bytes)
    }
    fn close_write(&self) {
        Conn::close_write(self);
    }
}

impl Pipe for crate::session::Framed<'_, Conn> {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        crate::session::Framed::read(self, buffer)
    }
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        crate::session::Framed::write_all(self, bytes)
    }
    fn close_write(&self) {
        crate::session::Framed::close_write(self);
    }
}

struct ToConn<'a>(&'a dyn Pipe);

impl io::Write for ToConn<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write_all(bytes).map(|()| bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Reads and throws away what the engine still sends, to the end of its side of the connection.
fn drain(conn: &dyn Pipe) {
    let mut buffer = vec![0u8; 64 * 1024];
    while conn.read(&mut buffer).is_ok_and(|read| read > 0) {}
}

/// Unpacks as a container would be let write: without the blocks the data disk keeps in reserve for the
/// agent (`volume::without_the_reserve` has the reason). This thread serves one connection and ends.
fn put_down_the_reserve() {
    use rustix::thread::{CapabilitySet, capabilities, set_capabilities};
    if let Ok(mut sets) = capabilities(None) {
        sets.effective.remove(CapabilitySet::SYS_RESOURCE);
        let _ = set_capabilities(None, sets);
    }
}

impl Transfers {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn offer(&self, ticket: &str, container: &str, job: Job) -> Result<(), Fault> {
        let mut inner = self.lock();
        inner
            .waiting
            .retain(|_, (_, _, since)| since.elapsed() < UNCLAIMED);
        if inner.waiting.contains_key(ticket)
            || inner.live.iter().any(|(live, _, _)| live == ticket)
        {
            return Err(Fault::new(
                ErrorCode::Conflict,
                "the stream ticket is in use",
            ));
        }
        let held = (job, container.to_owned(), Instant::now());
        inner.waiting.insert(ticket.to_owned(), held);
        Ok(())
    }

    /// Whether something waits under `ticket`.
    pub(crate) fn holds(&self, ticket: &str) -> bool {
        self.lock().waiting.contains_key(ticket)
    }

    /// The engine came with `ticket`: after `greeting`, the archive goes over `conn`. Returns `false` (and
    /// leaves `conn` alone) if nothing waits under the ticket. Blocks until the transfer is over.
    pub(crate) fn serve(&self, ticket: &str, conn: &Conn, greeting: &[u8]) -> bool {
        let served = self.serve_over(ticket, conn, conn, greeting);
        if served {
            conn.close();
        }
        served
    }

    /// As [`Transfers::serve`], over `pipe`; `under` is the connection it is carried on, which is closed both
    /// ways to cut the transfer short (`release`, the engine gone). `under` is left open: the caller ends the
    /// stream.
    pub(crate) fn serve_over(
        &self,
        ticket: &str,
        pipe: &dyn Pipe,
        under: &Conn,
        greeting: &[u8],
    ) -> bool {
        let Some((job, container, _)) = self.lock().waiting.remove(ticket) else {
            return false;
        };
        let Ok(held) = under.try_clone() else {
            return true;
        };
        self.lock().live.push((ticket.to_owned(), container, held));
        if pipe.write_all(greeting).is_ok() {
            carry(&job, pipe);
        }
        // What the job held of the container is let go before anyone waiting for that is told.
        drop(job);
        self.lock().live.retain(|(live, _, _)| live != ticket);
        self.0.1.notify_all();
        true
    }

    /// The engine has gone: nothing waits for it any more, and what was under way ends.
    pub(crate) fn close_all(&self) {
        let mut inner = self.lock();
        inner.waiting.clear();
        for (_, _, conn) in &inner.live {
            conn.close();
        }
    }

    /// A container is being released: its transfers end, and this returns when they hold nothing of it.
    fn end(&self, container: &str) {
        let mut inner = self.lock();
        inner.waiting.retain(|_, (_, of, _)| of != container);
        for (_, _, conn) in inner.live.iter().filter(|(_, of, _)| of == container) {
            conn.close();
        }
        let began = Instant::now();
        while inner.live.iter().any(|(_, of, _)| of == container) && began.elapsed() < LET_GO {
            let waited = self.0.1.wait_timeout(inner, Duration::from_millis(100));
            inner = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

/// One transfer, on the connection the engine opened for it.
fn carry(job: &Job, conn: &dyn Pipe) {
    match job {
        Job::Get(job) => {
            // An archive that could not be finished is one without its end marker.
            let _ = get::write(job, ToConn(conn));
            conn.close_write();
            drain(conn);
        }
        Job::Lines(bytes) => {
            let _ = conn.write_all(bytes);
            conn.close_write();
            drain(conn);
        }
        Job::Put(job) => {
            put_down_the_reserve();
            let outcome = put::unpack(job, &mut |buffer| conn.read(buffer));
            if outcome.is_err() {
                // The engine may still be writing; its answer is read after its last byte.
                drain(conn);
            }
            let frame = match outcome {
                Ok(()) => Frame::Ok {
                    id: 0,
                    answer: Answer::Done {},
                },
                Err(fault) => Frame::Err { id: 0, fault },
            };
            if let Ok(line) = wire::encode(&frame) {
                let _ = conn.write_all(&line);
            }
            conn.close_write();
        }
    }
}

/// Which container a request is about, and how it is reached.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Target<'a> {
    pub(crate) layout: &'a Layout,
    pub(crate) container: &'a str,
    /// Its first process, when it runs.
    pub(crate) pid: Option<u32>,
    /// Whether it was prepared read-only.
    pub(crate) read_only: bool,
}

/// What the runtime keeps for copies: the transfers, and what each running container's plan mounted that
/// copy looks into.
#[derive(Default)]
pub(crate) struct Archive {
    pub(crate) transfers: Transfers,
    views: BTreeMap<String, Vec<String>>,
}

/// Whether `pid` is (still) a process of `container`: its cgroup is the container's, or one under it.
fn in_container(pid: u32, container: &str) -> bool {
    let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default();
    cgroup
        .lines()
        .filter_map(|line| line.strip_prefix("0::"))
        .any(|path| path.split('/').any(|part| part == container))
}

impl Archive {
    /// A container starts: the mounts of its plan that copy looks into, as Docker's does, are its volumes,
    /// its bind mounts from the host and the three generated files of `/etc`.
    pub(crate) fn started(&mut self, container: &str, plan: &RunPlan) {
        let seen = plan.mounts.mounts.iter().filter(|mount| {
            matches!(
                mount.source,
                MountSource::Volume { .. } | MountSource::HostPath(_) | MountSource::Generated(_)
            )
        });
        let destinations = seen.map(|mount| mount.destination.clone()).collect();
        self.views.insert(container.to_owned(), destinations);
    }

    /// A container is released: its transfers end before its root is unmounted.
    pub(crate) fn released(&mut self, container: &str) {
        self.views.remove(container);
        self.transfers.end(container);
    }

    fn scope(&self, target: Target<'_>) -> Result<Scope, Fault> {
        let Target {
            layout,
            container,
            pid,
            read_only,
        } = target;
        let Some(pid) = pid else {
            return Scope::open(&layout.root(container), container, &[], read_only);
        };
        let root = std::path::PathBuf::from(format!("/proc/{pid}/root"));
        let none = Vec::new();
        let destinations = self.views.get(container).unwrap_or(&none);
        let scope = Scope::open(&root, container, destinations, false)?;
        // The root was opened first: if the process is still the container's now, it was then.
        if !in_container(pid, container) {
            let message = format!("container {container} is not running");
            return Err(Fault::new(ErrorCode::Conflict, message));
        }
        Ok(scope)
    }

    /// `archive-stat`.
    pub(crate) fn stat(&self, target: Target<'_>, path: &str) -> Result<Answer, Fault> {
        let asked = Asked::new(path)?;
        let scope = self.scope(target)?;
        let found = scope.find(&asked.path, false)?;
        Ok(Answer::Path(scope.stat(&asked, &found)))
    }

    /// `archive-get`: the path is found now and read when the engine comes.
    pub(crate) fn get(
        &self,
        target: Target<'_>,
        path: &str,
        ticket: &str,
    ) -> Result<Answer, Fault> {
        let asked = Asked::new(path)?;
        let scope = self.scope(target)?;
        let found = scope.find(&asked.path, false)?;
        let stat = scope.stat(&asked, &found);
        let job = get::Job {
            scope,
            found,
            name: Some(asked.name().into_bytes()),
        };
        self.transfers
            .offer(ticket, target.container, Job::Get(job))?;
        Ok(Answer::Path(stat))
    }

    /// `export`: the container's root as the agent has it mounted, which has none of the container's
    /// mounts on it.
    pub(crate) fn export(&self, target: Target<'_>, ticket: &str) -> Result<Answer, Fault> {
        let root = target.layout.root(target.container);
        let scope = Scope::open(&root, target.container, &[], false)?;
        let found = scope.find("/", true)?;
        let job = get::Job {
            scope,
            found,
            name: None,
        };
        self.transfers
            .offer(ticket, target.container, Job::Get(job))?;
        Ok(Answer::Done {})
    }

    /// `archive-put`: the directory is found and checked now, and written into when the engine comes.
    pub(crate) fn put(
        &self,
        target: Target<'_>,
        path: &str,
        ticket: &str,
        (no_overwrite, chown): (bool, Option<&str>),
    ) -> Result<Answer, Fault> {
        let asked = Asked::new(path)?;
        let scope = self.scope(target)?;
        let found = scope.find(&asked.path, true)?;
        let invalid = |message: &str| Fault::new(ErrorCode::Invalid, message);
        if !found.meta.is_dir() {
            return Err(invalid("extraction point is not a directory"));
        }
        let on_root = scope.on_root(&found.meta);
        if found.covered {
            let message = format!(
                "{} is a mount of the container that copy does not write into (a tmpfs or a kernel file system)",
                asked.path
            );
            return Err(invalid(&message));
        }
        let mounted_read_only =
            fstatvfs(&found.fd).is_ok_and(|vfs| vfs.f_flag.contains(StatVfsMountFlags::RDONLY));
        if mounted_read_only || (scope.read_only_root() && on_root) {
            return Err(invalid(if on_root {
                "container rootfs is marked read-only"
            } else {
                "mounted volume is marked read-only"
            }));
        }
        let shown = asked.directory();
        let into = scope
            .canonical(&shown)
            .ok_or_else(|| invalid("too many levels of symbolic links"))?;
        let owner = chown.map(|user| owner(&scope, user)).transpose()?;
        let job = put::Job {
            scope,
            into,
            shown,
            no_overwrite,
            owner,
        };
        self.transfers
            .offer(ticket, target.container, Job::Put(job))?;
        Ok(Answer::Done {})
    }

    /// `changes`: in the answer, or on a stream when the request names one.
    pub(crate) fn changes(
        &self,
        container: &str,
        stack: &Stack,
        ticket: Option<&str>,
    ) -> Result<Answer, Fault> {
        let all = changes::changes(&stack.writable.join("upper"), &stack.lowers)?;
        let Some(ticket) = ticket else {
            let size: usize = all.iter().map(|change| change.path.len() + 32).sum();
            if size > ONE_ANSWER {
                let message = format!(
                    "the container has {} changes, more than one answer holds: ask again with a stream ticket",
                    all.len()
                );
                return Err(Fault::new(ErrorCode::Invalid, message));
            }
            return Ok(Answer::Changes(all));
        };
        let mut lines = Vec::new();
        for change in &all {
            lines.extend_from_slice(&wire::encode(change)?);
        }
        self.transfers.offer(ticket, container, Job::Lines(lines))?;
        Ok(Answer::Done {})
    }
}

/// A regular file of the container, read whole (to a bound): empty if it is not there or is anything else.
fn small_file(scope: &Scope, relative: &str) -> Vec<u8> {
    use std::io::Read as _;
    let Ok(fd) = scope.lookup(relative.as_bytes(), true) else {
        return Vec::new();
    };
    let regular = scope::meta_at(fd.as_fd(), b"")
        .is_ok_and(|meta| meta.kind() == FileType::RegularFile && scope.sees(&meta));
    if !regular {
        return Vec::new();
    }
    let path = format!("/proc/self/fd/{}", std::os::fd::AsRawFd::as_raw_fd(&fd));
    let Ok(file) = open(path, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty()) else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    let _ = std::fs::File::from(file).take(MOST).read_to_end(&mut bytes);
    bytes
}

/// The numbers of the user `user`, by the container's own `/etc/passwd` and `/etc/group`.
fn owner(scope: &Scope, user: &str) -> Result<(u32, u32), Fault> {
    let passwd = small_file(scope, "etc/passwd");
    let group = small_file(scope, "etc/group");
    let found = doze_runspec::resolve_user(user, &passwd, &group, &[])
        .map_err(|e| Fault::new(ErrorCode::Invalid, e.to_string()))?;
    Ok((found.uid, found.gid))
}
