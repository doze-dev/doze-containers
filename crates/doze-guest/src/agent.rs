//! The guest protocol's rules, with no system call in sight.
//!
//! An [`Agent`] is fed requests and exits; it answers with frames. It holds the only state the agent has: which
//! containers are prepared, which run, and which process belongs to which. Everything it does to the system goes
//! through a [`Runtime`].

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use doze_containers_proto::guest::{
    Answer, ContainerState, Event, Frame, Listing, Op, ProcessListing, Request, SHUTDOWN_SECS,
    StopRule,
};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_runspec::{MountSource, RunPlan};

use crate::ids::{check_container_id, check_ticket, check_volume_name};
use crate::runtime::{ExitStatus, Runtime};

/// Where a container is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Its root is mounted; nothing runs.
    Prepared,
    /// Its first process runs.
    Running {
        /// The first process.
        pid: u32,
        /// Whether its cgroup is frozen.
        frozen: bool,
    },
    /// Its first process has ended; it can be started again or released.
    Exited,
}

#[derive(Debug)]
struct Process {
    /// Its number, which is its own until it is reaped; its ticket is its own for as long as it is here.
    pid: u32,
    container: String,
    ticket: StreamTicket,
    first: bool,
    /// How it is asked to end; what an exec's process gets is the container's end.
    stop: Option<StopRule>,
    /// It has ended and is no more; its exit is told once its last output is delivered.
    ended: bool,
}

/// As the number of a `signal` to a container's first process: the signal it is stopped by, from its `start`. For an
/// engine that has lost the container's record. No kernel has a signal of this number, so an agent that does not know
/// it answers with an error, and the engine sends SIGTERM. The container has the time of its `start` to end, and is then
/// killed, here: nobody else knows either.
pub const OWN_STOP: i32 = 1000;

/// The protocol's state and rules over a [`Runtime`].
#[derive(Debug)]
pub struct Agent<R> {
    runtime: R,
    containers: BTreeMap<String, Phase>,
    processes: Vec<Process>,
    /// How each container's first process last ended: the exit code and the out-of-memory flag.
    last_exit: BTreeMap<String, (i32, bool)>,
    /// The named volumes each container mounts, from the plan of its latest start.
    mounted: BTreeMap<String, BTreeSet<String>>,
    /// The networks that exist, by name.
    networks: BTreeMap<String, doze_containers_proto::guest::NetworkSpec>,
    /// The interfaces each running container has: (its name inside, the network).
    endpoints: BTreeMap<String, Vec<(String, String)>>,
    /// The host's shared directories, the engine's socket paths, and which container binds from which share.
    host: host::HostState,
    shut_down: bool,
}

fn fault(code: ErrorCode, message: impl Into<String>) -> Fault {
    Fault::new(code, message)
}

/// The named volumes a plan mounts, each checked by shape before it is ever a path.
fn named_volumes(plan: &RunPlan) -> Result<BTreeSet<String>, Fault> {
    let mut names = BTreeSet::new();
    for mount in &plan.mounts.mounts {
        if let MountSource::Volume {
            name: Some(name), ..
        } = &mount.source
        {
            check_volume_name(name)?;
            names.insert(name.clone());
        }
    }
    Ok(names)
}

fn no_such(container: &str) -> Fault {
    fault(
        ErrorCode::NotFound,
        format!("No such container: {container}"),
    )
}

fn not_running(container: &str) -> Fault {
    fault(
        ErrorCode::Conflict,
        format!("container {container} is not running"),
    )
}

fn still_ending(container: &str) -> Fault {
    fault(
        ErrorCode::Conflict,
        format!("container {container} still has processes ending"),
    )
}

const DONE: Answer = Answer::Done {};

mod host;
mod net;
mod ops;
mod unknown;
#[cfg(target_os = "linux")]
pub(crate) use unknown::refusal;

impl<R: Runtime> Agent<R> {
    /// An agent with nothing prepared.
    pub fn new(runtime: R) -> Self {
        Self {
            runtime,
            containers: BTreeMap::new(),
            processes: Vec::new(),
            last_exit: BTreeMap::new(),
            mounted: BTreeMap::new(),
            networks: BTreeMap::new(),

            endpoints: BTreeMap::new(),
            host: host::HostState::default(),
            shut_down: false,
        }
    }

    /// The runtime, for the parts of the agent that are not protocol (the reaper, the stream pumps).
    pub fn runtime(&mut self) -> &mut R {
        &mut self.runtime
    }

    /// Where a container is, if it is known.
    #[must_use]
    pub fn phase(&self, container: &str) -> Option<Phase> {
        self.containers.get(container).copied()
    }

    /// The known containers.
    pub fn containers(&self) -> impl Iterator<Item = (&str, Phase)> {
        self.containers
            .iter()
            .map(|(id, phase)| (id.as_str(), *phase))
    }

    /// The process with this number that this agent started, if it runs. One that was reaped has none any more.
    fn process(&self, pid: u32) -> Option<&Process> {
        self.processes.iter().find(|p| p.pid == pid && !p.ended)
    }

    /// Whether `pid` is a process this agent started and has not yet seen end.
    #[must_use]
    pub fn tracks(&self, pid: u32) -> bool {
        self.process(pid).is_some()
    }

    /// `pid` was reaped: nothing of it runs, and its number may be another's soon. If this agent started it, gives its
    /// ticket, for what is left to do: [`Agent::exited`], once its output is delivered.
    pub fn reaped(&mut self, pid: u32) -> Option<StreamTicket> {
        let mut running = self.processes.iter_mut().filter(|p| !p.ended);
        let process = running.find(|p| p.pid == pid)?;
        process.ended = true;
        Some(process.ticket.clone())
    }

    /// Whether `shutdown` has been answered: the caller powers off.
    #[must_use]
    pub fn is_shut_down(&self) -> bool {
        self.shut_down
    }

    /// Carries out one request and gives its one answer.
    pub fn handle(&mut self, request: Request) -> Frame {
        let id = request.id;
        let outcome = if self.shut_down {
            Err(fault(ErrorCode::Conflict, "the agent is shutting down"))
        } else {
            self.dispatch(request.op)
        };
        match outcome {
            Ok(answer) => Frame::Ok { id, answer },
            Err(fault) => Frame::Err { id, fault },
        }
    }

    fn dispatch(&mut self, op: Op) -> Result<Answer, Fault> {
        match op {
            Op::Prepare {
                container,
                layers,
                read_only,
            } => {
                check_container_id(&container)?;
                if self.containers.contains_key(&container) {
                    return Err(fault(
                        ErrorCode::Unchanged,
                        format!("container {container} is already prepared"),
                    ));
                }
                if layers.is_empty() {
                    return Err(fault(ErrorCode::Invalid, "an image with no layers"));
                }
                self.runtime.prepare(&container, &layers, read_only)?;
                self.containers.insert(container, Phase::Prepared);
                Ok(DONE)
            }
            Op::Start {
                container,
                plan,
                stop_signal: signal,
                stop_secs: grace_secs,
                stdio,
            } => self.start(&container, plan, stdio, StopRule { signal, grace_secs }),
            Op::Exec {
                container,
                plan,
                stdio,
            } => self.exec(&container, plan, stdio),
            Op::Signal {
                container,
                signal,
                all,
            } => self.signal(&container, signal, all),
            Op::Freeze { container } => self.freeze(&container, true),
            Op::Thaw { container } => self.freeze(&container, false),
            Op::Release { container, volumes } => self.release(&container, &volumes),
            Op::Resize { stdio, cols, rows } => {
                if !self.processes.iter().any(|p| p.ticket == stdio) {
                    return Err(fault(ErrorCode::NotFound, "no process has that stream"));
                }
                self.runtime.resize(&stdio, cols, rows).map(|()| DONE)
            }
            Op::SetClock { unix_nanos } => self.runtime.set_clock(unix_nanos).map(|()| DONE),
            Op::Stats => self.stats(),
            Op::List => Ok(Answer::Listed(self.list())),
            Op::Shutdown => Ok(self.shut_down()),
            // A held container's processes, limits and files.
            op if ops::is_ours(&op) => self.container_op(op),
            // The data disk's volumes, and its trim.
            op @ (Op::VolumeCreate { .. }
            | Op::VolumeRemove { .. }
            | Op::VolumePrune { .. }
            | Op::VolumeList { .. }
            | Op::Trim) => self.volume_op(op),
            op if host::about_host(&op) => self.host_op(op),
            op => self.net_op(op),
        }
    }

    /// Sends a signal to a container, its first process or `all` of them.
    ///
    /// Below zero nothing is sent: the engine asks whether that signal would reach the first process, by one short look.
    /// `done`: it may. The process: the kernel would throw it away. No process: this look could not tell. An agent that
    /// does not know of this has the kernel refuse such a number.
    fn signal(&mut self, container: &str, signal: i32, all: bool) -> Result<Answer, Fault> {
        let pid = self.running(container)?.0;
        if !all && !self.tracks(pid) {
            return Err(not_running(container));
        }
        if signal == OWN_STOP && !all {
            let first = self.processes.iter().find(|p| p.pid == pid);
            let own = first.and_then(|p| p.stop).unwrap_or_default();
            self.runtime.signal(pid, own.signal)?;
            let patience = Duration::from_secs(u64::from(own.grace_secs));
            return self
                .runtime
                .kill_after(container, pid, patience)
                .map(|()| DONE);
        }
        if signal < 0 {
            let look = signal.checked_neg();
            let unheard = look.and_then(|signal| self.runtime.unheard(pid, signal));
            return Ok(unheard.map_or(DONE, Answer::Processes));
        }
        if all {
            self.runtime.signal_all(container, signal)?;
        } else {
            self.runtime.signal(pid, signal)?;
        }
        Ok(DONE)
    }

    /// Ends what runs. A shutdown goes ahead whatever the runtime says: the VM is about to be stopped anyway.
    fn shut_down(&mut self) -> Answer {
        let patience = self.ask_to_end();
        let _ = self.runtime.shutdown(patience);
        self.shut_down = true;
        DONE
    }

    /// Sends every running container its own stop signal, thawed first if it is frozen. How long to wait for them: the
    /// longest of their times, and [`SHUTDOWN_SECS`] at the most.
    fn ask_to_end(&mut self) -> Duration {
        let mut longest = 0;
        for process in &self.processes {
            if let Some(stop) = process.stop.filter(|_| !process.ended) {
                let phase = self.containers.get(&process.container);
                if matches!(phase, Some(Phase::Running { frozen: true, .. })) {
                    let _ = self.runtime.freeze(&process.container, false);
                }
                let _ = self.runtime.signal(process.pid, stop.signal);
                longest = longest.max(stop.grace_secs);
            }
        }
        Duration::from_secs(u64::from(longest.min(SHUTDOWN_SECS)))
    }

    fn running(&self, container: &str) -> Result<(u32, bool), Fault> {
        match self.containers.get(container) {
            None => Err(no_such(container)),
            Some(Phase::Running { pid, frozen }) => Ok((*pid, *frozen)),
            Some(_) => Err(not_running(container)),
        }
    }

    fn free_ticket(&self, ticket: &StreamTicket) -> Result<(), Fault> {
        check_ticket(&ticket.0)?;
        if self.processes.iter().any(|p| p.ticket == *ticket) {
            return Err(fault(ErrorCode::Invalid, "the stream ticket is in use"));
        }
        Ok(())
    }

    /// The plan of a `start` or `exec`, which must be there and must run something.
    fn plan(plan: Option<Box<RunPlan>>, op: &str) -> Result<Box<RunPlan>, Fault> {
        let Some(plan) = plan else {
            return Err(fault(ErrorCode::Protocol, format!("{op} carries no plan")));
        };
        if plan.process.argv.is_empty() {
            return Err(fault(ErrorCode::Invalid, "no command specified"));
        }
        Ok(plan)
    }

    fn start(
        &mut self,
        container: &str,
        plan: Option<Box<RunPlan>>,
        stdio: StreamTicket,
        stop: StopRule,
    ) -> Result<Answer, Fault> {
        match self.containers.get(container) {
            None => return Err(no_such(container)),
            Some(Phase::Running { .. }) => {
                return Err(fault(
                    ErrorCode::Conflict,
                    format!("container {container} is already running"),
                ));
            }
            Some(Phase::Prepared | Phase::Exited) => {}
        }
        // An exec that has ended keeps no container down, however long its client takes to read what it printed.
        if self
            .processes
            .iter()
            .any(|p| p.container == container && !p.ended)
        {
            return Err(still_ending(container));
        }
        self.free_ticket(&stdio)?;
        let plan = Self::plan(plan, "start")?;
        let volumes = named_volumes(&plan)?;
        let interfaces = self.check_net(container, &plan)?;
        self.bind_sources(container, &plan)?;
        let pid = self.runtime.start(container, &plan, &stdio)?;
        self.endpoints.insert(container.to_owned(), interfaces);
        self.mounted.insert(container.to_owned(), volumes);
        self.containers
            .insert(container.to_owned(), Phase::Running { pid, frozen: false });
        self.processes.push(Process {
            pid,
            container: container.to_owned(),
            ticket: stdio,
            first: true,
            stop: Some(stop),
            ended: false,
        });
        Ok(Answer::Started { pid })
    }

    fn exec(
        &mut self,
        container: &str,
        plan: Option<Box<RunPlan>>,
        stdio: StreamTicket,
    ) -> Result<Answer, Fault> {
        let (init, frozen) = self.running(container)?;
        if !self.tracks(init) {
            return Err(not_running(container));
        }
        if frozen {
            return Err(fault(
                ErrorCode::Conflict,
                format!("container {container} is paused, unpause the container before exec"),
            ));
        }
        self.free_ticket(&stdio)?;
        let plan = Self::plan(plan, "exec")?;
        let pid = self.runtime.exec(container, init, &plan, &stdio)?;
        self.processes.push(Process {
            pid,
            container: container.to_owned(),
            ticket: stdio,
            first: false,
            stop: None,
            ended: false,
        });
        Ok(Answer::Started { pid })
    }

    fn freeze(&mut self, container: &str, want: bool) -> Result<Answer, Fault> {
        let (pid, frozen) = self.running(container)?;
        if frozen == want {
            let state = if want { "already paused" } else { "not paused" };
            return Err(fault(
                ErrorCode::Unchanged,
                format!("container {container} is {state}"),
            ));
        }
        self.runtime.freeze(container, want)?;
        self.containers
            .insert(container.to_owned(), Phase::Running { pid, frozen: want });
        Ok(DONE)
    }

    fn release(&mut self, container: &str, volumes: &[String]) -> Result<Answer, Fault> {
        // A name that is no volume's name refuses the whole request, before anything is undone.
        for name in volumes {
            check_volume_name(name)?;
        }
        match self.containers.get(container) {
            None => {
                // Not held, but something of it may be: the writable layer of a container that was removed
                // while this VM was off or asleep, or that an agent before this one prepared, is still on the
                // data disk, and so are the anonymous volumes the engine names. Those are cleared; the answer is
                // still that the agent holds no such container.
                check_container_id(container)?;
                self.runtime.forget(container);
                self.remove_anonymous(volumes);
                return Err(no_such(container));
            }
            Some(Phase::Running { .. }) => {
                return Err(fault(
                    ErrorCode::Conflict,
                    format!("container {container} is running: stop it before releasing it"),
                ));
            }
            Some(_) => {}
        }
        if self.processes.iter().any(|p| p.container == container) {
            // What is left (an exec whose output nobody reads) is killed, so that it ends in a moment: the engine asks again.
            let _ = self.runtime.signal_all(container, 9);
            return Err(still_ending(container));
        }
        self.runtime.release(container)?;
        self.containers.remove(container);
        self.last_exit.remove(container);
        self.mounted.remove(container);
        self.endpoints.remove(container);
        self.host.released(container);
        self.remove_anonymous(volumes);
        Ok(DONE)
    }

    fn stats(&mut self) -> Result<Answer, Fault> {
        let running: Vec<String> = self
            .containers
            .iter()
            .filter(|(_, phase)| matches!(phase, Phase::Running { .. }))
            .map(|(id, _)| id.clone())
            .collect();
        let mut all = Vec::with_capacity(running.len());
        for container in running {
            all.push(self.runtime.stats(&container)?);
        }
        Ok(Answer::Stats(all))
    }

    /// Records that a process ended, which [`Agent::reaped`] gave this ticket for, and gives the `exited` event to send.
    /// Not by its number: its output may have waited long for a reader, and another process have that number now.
    pub fn exited(&mut self, ticket: &StreamTicket, status: ExitStatus) -> Option<Frame> {
        let at = self.processes.iter().position(|p| p.ticket == *ticket)?;
        let process = self.processes.remove(at);
        let oom = process.first && self.runtime.oom(&process.container);
        let exit_code = status.exit_code();
        if process.first {
            self.containers
                .insert(process.container.clone(), Phase::Exited);
            self.last_exit
                .insert(process.container.clone(), (exit_code, oom));
            // Its network namespace went with it, and every interface in it.
            self.endpoints.remove(&process.container);
        }
        let (_, dropped_bytes) = self.runtime.stream(&process.ticket);
        Some(Frame::Event(Event::Exited {
            container: process.container,
            stdio: process.ticket,
            exit_code,
            oom,
            dropped_bytes,
        }))
    }
}

/// The requests about volumes, and `list`: the parts of the rules that are not a container's life.
impl<R: Runtime> Agent<R> {
    /// The volume requests, and `trim`.
    fn volume_op(&mut self, op: Op) -> Result<Answer, Fault> {
        match op {
            Op::VolumeCreate {
                name,
                uid,
                gid,
                mode,
                anonymous,
            } => {
                check_volume_name(&name)?;
                self.runtime
                    .volume_create(&name, (uid, gid), mode, anonymous)
                    .map(|()| DONE)
            }
            Op::VolumeRemove { name } => self.volume_remove(&name).map(|()| DONE),
            Op::VolumePrune { names } => {
                let removed = names
                    .into_iter()
                    .filter(|name| self.volume_remove(name).is_ok());
                Ok(Answer::Pruned(removed.collect()))
            }
            Op::Trim => self.runtime.trim().map(|bytes| Answer::Trimmed { bytes }),
            Op::VolumeList { sizes } => {
                let (mut volumes, disk_bytes, disk_free_bytes) = self.runtime.volume_list(sizes)?;
                for volume in &mut volumes {
                    volume.used_by = self.users_of(&volume.name);
                }
                Ok(Answer::Volumes {
                    volumes,
                    disk_bytes,
                    disk_free_bytes,
                })
            }
            _ => Err(fault(ErrorCode::Internal, "not a volume request")),
        }
    }

    /// The containers held whose plan mounts the volume.
    fn users_of(&self, volume: &str) -> Vec<String> {
        let using = self
            .mounted
            .iter()
            .filter(|(_, volumes)| volumes.contains(volume));
        using.map(|(container, _)| container.clone()).collect()
    }

    /// Removes a volume no container mounts. In use is a container that mounts it and has not been released,
    /// running or not, as under Docker.
    fn volume_remove(&mut self, name: &str) -> Result<(), Fault> {
        check_volume_name(name)?;
        let users = self.users_of(name);
        if !users.is_empty() {
            let message = format!("remove {name}: volume is in use - [{}]", users.join(", "));
            return Err(fault(ErrorCode::Conflict, message));
        }
        self.runtime.volume_remove(name)
    }

    /// What `release` does with the volumes it names (`docker rm -v`): each one that was made anonymous and
    /// that no container still held mounts is removed. Anything else is left and is nobody's error, as under
    /// Docker, which removes a container whose volume another one uses without a word: a volume with a name
    /// is only ever removed by name.
    pub(super) fn remove_anonymous(&mut self, volumes: &[String]) {
        for name in volumes {
            if self.runtime.volume_anonymous(name) && self.users_of(name).is_empty() {
                let _ = self.runtime.volume_remove(name);
            }
        }
    }

    /// Everything held, for an engine that has been away: each container, how its first process last ended,
    /// and the processes that still run.
    fn list(&mut self) -> Vec<Listing> {
        let mut all = Vec::with_capacity(self.containers.len());
        for (container, phase) in &self.containers {
            let state = match phase {
                Phase::Prepared => ContainerState::Prepared,
                Phase::Running { frozen: true, .. } => ContainerState::Paused,
                Phase::Running { .. } => ContainerState::Running,
                Phase::Exited => ContainerState::Exited,
            };
            let mut processes = Vec::new();
            for process in self.processes.iter().filter(|p| p.container == *container) {
                let (buffered_bytes, dropped_bytes) = self.runtime.stream(&process.ticket);
                processes.push(ProcessListing {
                    stdio: process.ticket.clone(),
                    pid: process.pid,
                    first: process.first,
                    buffered_bytes,
                    dropped_bytes,
                });
            }
            let exited = matches!(phase, Phase::Exited)
                .then(|| self.last_exit.get(container).copied())
                .flatten();
            all.push(Listing {
                container: container.clone(),
                state,
                exited,
                processes,
            });
        }
        all
    }
}
