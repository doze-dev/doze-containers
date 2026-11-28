//! The guest protocol's rules, with no system call in sight.
//!
//! An [`Agent`] is fed requests and exits; it answers with frames. It holds the only state the agent has: which
//! containers are prepared, which run, and which process belongs to which. Everything it does to the system goes
//! through a [`Runtime`].

use std::collections::BTreeMap;

use doze_containers_proto::guest::{Answer, Event, Frame, Op, Request};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_runspec::ProcessSpec;

use crate::ids::{check_container_id, check_ticket};
use crate::plan::{PLAN_LABEL, RunPlan};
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
    container: String,
    ticket: StreamTicket,
    first: bool,
}

/// The protocol's state and rules over a [`Runtime`].
#[derive(Debug)]
pub struct Agent<R> {
    runtime: R,
    containers: BTreeMap<String, Phase>,
    processes: BTreeMap<u32, Process>,
    shut_down: bool,
}

fn fault(code: ErrorCode, message: impl Into<String>) -> Fault {
    Fault::new(code, message)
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

const DONE: Answer = Answer::Done {};

impl<R: Runtime> Agent<R> {
    /// An agent with nothing prepared.
    pub fn new(runtime: R) -> Self {
        Self {
            runtime,
            containers: BTreeMap::new(),
            processes: BTreeMap::new(),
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

    /// Whether `pid` is a process this agent started and has not yet seen end.
    #[must_use]
    pub fn tracks(&self, pid: u32) -> bool {
        self.processes.contains_key(&pid)
    }

    /// The stream of a tracked process.
    #[must_use]
    pub fn ticket_of(&self, pid: u32) -> Option<&StreamTicket> {
        self.processes.get(&pid).map(|p| &p.ticket)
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
                spec,
                stdio,
            } => self.start(&container, *spec, stdio),
            Op::Exec {
                container,
                spec,
                stdio,
            } => self.exec(&container, *spec, stdio),
            Op::Signal {
                container,
                signal,
                all,
            } => {
                let pid = self.running(&container)?.0;
                if all {
                    self.runtime.signal_all(&container, signal)?;
                } else {
                    self.runtime.signal(pid, signal)?;
                }
                Ok(DONE)
            }
            Op::Freeze { container } => self.freeze(&container, true),
            Op::Thaw { container } => self.freeze(&container, false),
            Op::Release { container } => self.release(&container),
            Op::Resize { stdio, cols, rows } => {
                if !self.processes.values().any(|p| p.ticket == stdio) {
                    return Err(fault(ErrorCode::NotFound, "no process has that stream"));
                }
                self.runtime.resize(&stdio, cols, rows).map(|()| DONE)
            }
            Op::SetClock { unix_nanos } => self.runtime.set_clock(unix_nanos).map(|()| DONE),
            Op::Stats => self.stats(),
            Op::Shutdown => {
                // A shutdown goes ahead whatever the runtime says: the VM is about to be stopped anyway.
                let _ = self.runtime.shutdown();
                self.shut_down = true;
                Ok(DONE)
            }
        }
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
        if self.processes.values().any(|p| p.ticket == *ticket) {
            return Err(fault(ErrorCode::Invalid, "the stream ticket is in use"));
        }
        Ok(())
    }

    fn plan(&self, spec: &mut ProcessSpec) -> Result<RunPlan, Fault> {
        if spec.argv.is_empty() {
            return Err(fault(ErrorCode::Invalid, "no command specified"));
        }
        let plan = RunPlan::of(spec, self.runtime.cpus())?;
        spec.labels.remove(PLAN_LABEL);
        Ok(plan)
    }

    fn start(
        &mut self,
        container: &str,
        mut spec: ProcessSpec,
        stdio: StreamTicket,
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
        if self.processes.values().any(|p| p.container == container) {
            return Err(fault(
                ErrorCode::Conflict,
                format!("container {container} still has processes ending"),
            ));
        }
        self.free_ticket(&stdio)?;
        let plan = self.plan(&mut spec)?;
        let pid = self.runtime.start(container, &spec, &plan, &stdio)?;
        self.containers
            .insert(container.to_owned(), Phase::Running { pid, frozen: false });
        self.processes.insert(
            pid,
            Process {
                container: container.to_owned(),
                ticket: stdio,
                first: true,
            },
        );
        Ok(Answer::Started { pid })
    }

    fn exec(
        &mut self,
        container: &str,
        mut spec: ProcessSpec,
        stdio: StreamTicket,
    ) -> Result<Answer, Fault> {
        let (init, frozen) = self.running(container)?;
        if frozen {
            return Err(fault(
                ErrorCode::Conflict,
                format!("container {container} is paused, unpause the container before exec"),
            ));
        }
        self.free_ticket(&stdio)?;
        let plan = self.plan(&mut spec)?;
        let pid = self.runtime.exec(container, init, &spec, &plan, &stdio)?;
        self.processes.insert(
            pid,
            Process {
                container: container.to_owned(),
                ticket: stdio,
                first: false,
            },
        );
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

    fn release(&mut self, container: &str) -> Result<Answer, Fault> {
        match self.containers.get(container) {
            None => return Err(no_such(container)),
            Some(Phase::Running { .. }) => {
                return Err(fault(
                    ErrorCode::Conflict,
                    format!("container {container} is running: stop it before releasing it"),
                ));
            }
            Some(_) => {}
        }
        if self.processes.values().any(|p| p.container == container) {
            return Err(fault(
                ErrorCode::Conflict,
                format!("container {container} still has processes ending"),
            ));
        }
        self.runtime.release(container)?;
        self.containers.remove(container);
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

    /// Records that a process ended. For one this agent started, gives the `exited` event to send; for any other
    /// (an orphan that PID 1 reaped) gives nothing.
    pub fn exited(&mut self, pid: u32, status: ExitStatus) -> Option<Frame> {
        let process = self.processes.remove(&pid)?;
        let oom = process.first && self.runtime.oom(&process.container);
        if process.first {
            self.containers
                .insert(process.container.clone(), Phase::Exited);
        }
        Some(Frame::Event(Event::Exited {
            container: process.container,
            stdio: process.ticket,
            exit_code: status.exit_code(),
            oom,
        }))
    }
}
