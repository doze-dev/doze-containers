//! A container's files, through the agent: `docker cp` both ways, `export`, `diff`, `top`, `update`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use doze_containers_proto::guest::{Answer, Change, Op, PathStat, ProcessInfo};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_fs::fs::Fs;

use super::vm::VmHold;
use super::{Engine, fault};
use crate::agent::Duplex;

static TICKETS: AtomicU64 = AtomicU64::new(0);

pub(super) fn ticket(kind: &str) -> StreamTicket {
    StreamTicket(format!(
        "{kind}.{}.{}",
        std::process::id(),
        TICKETS.fetch_add(1, Ordering::Relaxed)
    ))
}

/// The agent names a container by its id; Docker names it as the client did (`Could not find the file /x in
/// container web`).
pub(super) fn as_given(name: &str, id: &str) -> impl Fn(Fault) -> Fault + use<> {
    let (ours, theirs) = (format!("in container {id}"), format!("in container {name}"));
    move |mut f| {
        f.message = f.message.replace(&ours, &theirs);
        f
    }
}

pub(super) fn unexpected(op: &str, answer: &Answer) -> Fault {
    fault(ErrorCode::Protocol, format!("`{op}` answered {answer:?}"))
}

impl<F: Fs> Engine<F> {
    /// The agent of the VM, woken and held: files of a container that is not running are on the data disk, only
    /// the agent reads that, and nothing else keeps the VM up meanwhile (a container that does not run holds
    /// nothing). The hold is the request's: it goes when the answer is whole.
    fn files_agent(self: &Arc<Self>, id: &str) -> Result<VmHold<F>, Fault> {
        self.because(format!("files of {}", id.get(..12).unwrap_or(id)));
        let hold = self.hold_vm()?;
        self.root_ready(hold, id)
    }

    /// The hold, once the VM holds a root for the container `id`.
    pub(super) fn root_ready(
        self: &Arc<Self>,
        hold: VmHold<F>,
        id: &str,
    ) -> Result<VmHold<F>, Fault> {
        let agent = hold.agent();
        // A container the VM does not hold a root for (created and never started, or not since the VM booted):
        // its root is prepared now, as Docker can copy into a created container (buildx's docker-container driver
        // puts its config into the builder before starting it). Two looks, not one: the guard of the first must be
        // gone before `inspect` takes the lock again.
        let held = self.lock().held.contains(id);
        if !held {
            let record = self.inspect(id)?;
            let image = self
                .lock()
                .store
                .images
                .iter()
                .find(|i| i.digest == record.image_digest)
                .cloned()
                .ok_or_else(|| {
                    fault(
                        ErrorCode::NotFound,
                        format!("Could not find the file in container {id}"),
                    )
                })?;
            self.prepare_root(agent, &record, &image)?;
        }
        Ok(hold)
    }

    /// What is at a path in a container.
    ///
    /// # Errors
    /// `not-found` in Docker's words.
    pub fn path_stat(self: &Arc<Self>, name: &str, path: &str) -> Result<PathStat, Fault> {
        let id = self.resolve(name)?;
        let given = as_given(name, &id);
        match self
            .files_agent(&id)?
            .agent()
            .call(Op::ArchiveStat {
                container: id,
                path: path.to_owned(),
            })
            .map_err(given)?
        {
            Answer::Path(stat) => Ok(stat),
            other => Err(unexpected("archive-stat", &other)),
        }
    }

    /// A path of a container as a tar archive: what is there, and the stream of the archive.
    ///
    /// # Errors
    /// `not-found` in Docker's words.
    pub fn archive_get(
        self: &Arc<Self>,
        name: &str,
        path: &str,
    ) -> Result<(PathStat, Box<dyn Duplex>), Fault> {
        let id = self.resolve(name)?;
        let hold = self.files_agent(&id)?;
        let stdio = ticket("cp");
        let given = as_given(name, &id);
        let stat = match hold
            .agent()
            .call(Op::ArchiveGet {
                container: id,
                path: path.to_owned(),
                stdio: stdio.clone(),
            })
            .map_err(given)?
        {
            Answer::Path(stat) => stat,
            other => return Err(unexpected("archive-get", &other)),
        };
        // The archive is read after this answer: the stream carries the hold on.
        let stream = hold.agent().open_stream(&stdio)?;
        Ok((stat, hold.stream(stream)))
    }

    /// Unpacks `archive` into a directory of a container.
    ///
    /// # Errors
    /// What the agent refuses, in Docker's words.
    pub fn archive_put(
        self: &Arc<Self>,
        name: &str,
        path: &str,
        overwrite_guard: bool,
        chown: Option<String>,
        archive: &mut dyn std::io::Read,
    ) -> Result<(), Fault> {
        let id = self.resolve(name)?;
        let hold = self.files_agent(&id)?;
        let agent = hold.agent();
        let given = as_given(name, &id);
        let stdio = ticket("cp");
        let op = Op::ArchivePut {
            container: id,
            path: path.to_owned(),
            stdio: stdio.clone(),
            no_overwrite_dir_non_dir: overwrite_guard,
            chown,
        };
        agent.call(op).map_err(&given)?;
        let mut stream = agent.open_stream(&stdio)?;
        let io = |e: std::io::Error| {
            fault(
                ErrorCode::Internal,
                format!("the archive could not be sent: {e}"),
            )
        };
        // Read from the client and written to the agent at once, in large pieces (large frames).
        crate::util::copy_pipelined(archive, &mut stream, 256 * 1024, 4).map_err(io)?;
        stream.close_write();
        // One line back: `ok` or `err` with id 0. Read byte by byte, bounded: a peer that never answers must not
        // hold this thread for ever (macOS does not always wake a read when the peer shuts down).
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        let until = std::time::Instant::now() + std::time::Duration::from_secs(300);
        while line.len() < 64 * 1024
            && std::time::Instant::now() < until
            && matches!(stream.read(&mut byte), Ok(1))
            && byte != *b"\n"
        {
            line.push(byte[0]);
        }
        stream.close();
        match doze_containers_proto::wire::decode::<doze_containers_proto::guest::Frame>(&line) {
            Ok(doze_containers_proto::guest::Frame::Ok { .. }) => Ok(()),
            Ok(doze_containers_proto::guest::Frame::Err { fault, .. }) => Err(given(fault)),
            _ => Err(fault(
                ErrorCode::Internal,
                "the agent did not say whether the archive was unpacked",
            )),
        }
    }

    /// The whole root file system of a container, as a tar archive.
    ///
    /// # Errors
    /// What the agent refuses.
    pub fn export(self: &Arc<Self>, name: &str) -> Result<Box<dyn Duplex>, Fault> {
        let id = self.resolve(name)?;
        let hold = self.files_agent(&id)?;
        let stdio = ticket("export");
        hold.agent().call(Op::Export {
            container: id,
            stdio: stdio.clone(),
        })?;
        let stream = hold.agent().open_stream(&stdio)?;
        Ok(hold.stream(stream))
    }

    /// How a container's writable layer differs from its image.
    ///
    /// # Errors
    /// What the agent refuses.
    pub fn changes(self: &Arc<Self>, name: &str) -> Result<Vec<Change>, Fault> {
        let id = self.resolve(name)?;
        match self.files_agent(&id)?.agent().call(Op::Changes {
            container: id,
            stdio: None,
        })? {
            Answer::Changes(changes) => Ok(changes),
            other => Err(unexpected("changes", &other)),
        }
    }

    /// The processes of a running container.
    ///
    /// # Errors
    /// `conflict` for a container that is not running, in Docker's words.
    pub fn top(self: &Arc<Self>, name: &str) -> Result<Vec<ProcessInfo>, Fault> {
        let id = self.resolve(name)?;
        // The pid first: `pid_of` takes the engine's lock, which must not be held when it is asked.
        let running = self.pid_of(&id) != 0;
        let agent = self.lock().agent.clone().filter(|_| running);
        let agent = agent.ok_or_else(|| {
            fault(
                ErrorCode::Conflict,
                format!("container {id} is not running"),
            )
        })?;
        match agent.call(Op::Top { container: id })? {
            Answer::Processes(all) => Ok(all),
            other => Err(unexpected("top", &other)),
        }
    }

    /// New limits for a running container, as a new plan's cgroup files: the agent writes what differs.
    ///
    /// # Errors
    /// What the plan or the agent refuses.
    pub(crate) fn update_running(&self, id: &str) -> Result<Vec<String>, Fault> {
        let record = self.inspect(id)?;
        let image = self
            .lock()
            .store
            .images
            .iter()
            .find(|i| i.digest == record.image_digest)
            .cloned();
        let image =
            image.ok_or_else(|| fault(ErrorCode::NotFound, "the container's image is gone"))?;
        let plan = self.plan_for(id, &image, &self.request_to_run(&record))?;
        let running = self.pid_of(id) != 0;
        let Some(agent) = self.lock().agent.clone().filter(|_| running) else {
            return Ok(Vec::new());
        };
        let files = plan
            .cgroup
            .files
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        match agent.call(Op::Update {
            container: id.to_owned(),
            files,
        })? {
            Answer::Updated(written) => Ok(written),
            other => Err(unexpected("update", &other)),
        }
    }
}
