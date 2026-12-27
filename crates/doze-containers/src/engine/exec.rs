//! Running another process in a running container, and a terminal's size.

use std::sync::Arc;

use doze_containers_proto::control::Exec;
use doze_containers_proto::guest::{Answer, Op};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_fs::fs::Fs;

use super::{Engine, ExecState, fault, host};
use crate::agent::Duplex;
use crate::state::{DockerEvent, Phase, What};
use crate::util::{now_ms, random_hex};

/// Linux's hang-up signal: what a terminal that closes sends its shell.
const SIGHUP: i32 = 1;

/// The exit code of an exec whose container was removed: as of a process that a kill ended.
pub(super) const KILLED: i32 = 137;

/// A client's input that says when it ends (its last read gives nothing, or fails): an exec's, so that the end
/// of a terminal's client hangs up on the process ([`Engine::exec_hang_up`]). A detach (the detach keys) stops
/// reading without an end, and hangs up on nothing.
pub struct HangsUp<R> {
    input: R,
    ended: Option<Box<dyn FnOnce() + Send>>,
}

impl<R> std::fmt::Debug for HangsUp<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HangsUp")
            .field("ended", &self.ended.is_none())
            .finish_non_exhaustive()
    }
}

impl<R> HangsUp<R> {
    /// `input`, with `ended` run once when it ends.
    pub fn new(input: R, ended: Box<dyn FnOnce() + Send>) -> Self {
        Self {
            input,
            ended: Some(ended),
        }
    }
}

impl<R: std::io::Read> std::io::Read for HangsUp<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let read = self.input.read(buf);
        if matches!(read, Ok(0) | Err(_))
            && !buf.is_empty()
            && let Some(ended) = self.ended.take()
        {
            ended();
        }
        read
    }
}

/// An exec, as `docker exec inspect` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecView {
    /// Its id.
    pub id: String,
    /// The container's id.
    pub container: String,
    /// What it runs.
    pub spec: Exec,
    /// Whether it runs now.
    pub running: bool,
    /// Its process id in the guest, once started.
    pub pid: u32,
    /// Its exit code, once ended.
    pub exit_code: Option<i32>,
}

impl<F: Fs> Engine<F> {
    /// Makes an exec without starting it. A sleeping container is woken: asking to run something in it is a use
    /// of it.
    ///
    /// # Errors
    /// `not-found`; `conflict` if the container is not running, in Docker's words.
    pub fn exec_create(self: &Arc<Self>, spec: Exec) -> Result<String, Fault> {
        let id = self.inspect(&spec.container)?.id;
        let came = self.came();
        let _kept = self.rouse_group(&id, super::Trigger::Exec { tty: spec.tty }, came);
        self.exec_make(spec, came)
    }

    /// [`Engine::exec_create`] for the engine's own commands (a health probe), which leave the neighbours be.
    pub(super) fn exec_make(
        self: &Arc<Self>,
        spec: Exec,
        came: super::Came,
    ) -> Result<String, Fault> {
        let record = self.inspect(&spec.container)?;
        self.rouse_alone(&record.id, super::Trigger::Exec { tty: spec.tty }, came)?;
        self.exec_of_the_awake(spec, false)
    }

    /// An exec made without waking anything: a container that sleeps is refused, as one that does not run is. With
    /// `probe` it is the engine's own look, and no use of the container.
    pub(crate) fn exec_of_the_awake(&self, mut spec: Exec, probe: bool) -> Result<String, Fault> {
        let record = self.inspect(&spec.container)?;
        match record.phase {
            Phase::Running if !record.asleep => {}
            Phase::Paused => {
                return Err(fault(
                    ErrorCode::Conflict,
                    format!(
                        "Container {} is paused, unpause the container before exec",
                        record.id
                    ),
                ));
            }
            _ => {
                return Err(fault(
                    ErrorCode::Conflict,
                    format!("Container {} is not running", record.id),
                ));
            }
        }
        if spec.argv.is_empty() {
            return Err(fault(ErrorCode::Invalid, "No exec command specified"));
        }
        let id = random_hex(32).map_err(host)?;
        spec.container.clone_from(&record.id);
        let state = ExecState {
            container: record.id,
            spec,
            ticket: StreamTicket(format!("x-{}", id.get(..24).unwrap_or(&id))),
            running: false,
            pid: 0,
            exit_code: None,
            detach_keys: Vec::new(),
            made_ms: now_ms(),
            stdin: true,
            probe,
        };
        self.lock().execs.insert(id.clone(), state);
        Ok(id)
    }

    /// Starts an exec and answers its stream: the process's output in the agent's framing (Docker's frames, or
    /// raw for a terminal), its input the other way.
    ///
    /// # Errors
    /// `not-found`; `conflict` if it was started before; the agent's fault if the program cannot be run, with
    /// Docker's exit code.
    pub fn exec_start(self: &Arc<Self>, exec: &str) -> Result<Box<dyn Duplex>, Fault> {
        let state = self.lock().execs.get(exec).cloned().ok_or_else(|| {
            fault(
                ErrorCode::NotFound,
                format!("No such exec instance: {exec}"),
            )
        })?;
        // Moby's words: Compose reads them on the stream of a second start (`docker/streams.rs`).
        if state.running {
            return Err(fault(
                ErrorCode::Conflict,
                format!("Error: Exec command {exec} is already running"),
            ));
        }
        if state.exit_code.is_some() {
            return Err(fault(
                ErrorCode::Conflict,
                format!("Error: Exec command {exec} has already run"),
            ));
        }
        let record = self.inspect(&state.container)?;
        let image = self
            .lock()
            .store
            .images
            .iter()
            .find(|i| i.digest == record.image_digest)
            .cloned()
            .ok_or_else(|| fault(ErrorCode::NotFound, "the container's image is gone"))?;
        let mut request = self.request_to_run(&record);
        request.command = Some(state.spec.argv.clone());
        request.entrypoint = Some(Vec::new());
        request.env.extend(state.spec.env.iter().cloned());
        request.tty = state.spec.tty;
        request.open_stdin = true;
        request.healthcheck = None;
        if state.spec.user.is_some() {
            request.user.clone_from(&state.spec.user);
        }
        if state.spec.working_dir.is_some() {
            request.working_dir.clone_from(&state.spec.working_dir);
        }
        let plan = self.plan_for(&record.id, &image, &request)?;
        let agent = self.lock().agent.clone().ok_or_else(|| {
            fault(
                ErrorCode::Conflict,
                format!("Container {} is not running", record.id),
            )
        })?;
        let op = Op::Exec {
            container: record.id.clone(),
            plan: Some(Box::new(plan)),
            stdio: state.ticket.clone(),
        };
        let pid = match agent.call(op) {
            Ok(Answer::Started { pid }) => pid,
            Ok(other) => {
                return Err(fault(
                    ErrorCode::Protocol,
                    format!("`exec` answered {other:?}"),
                ));
            }
            Err(why) => {
                if let Some(state) = self.lock().execs.get_mut(exec) {
                    state.exit_code = Some(i32::from(why.exit_code.unwrap_or(126)));
                }
                return Err(why);
            }
        };
        self.exec_began(exec, pid);
        agent.open_stream(&state.ticket)
    }

    /// An exec's process runs: it is marked running and holds the VM (a probe does not), unless it has ended already (its `exited`
    /// comes right after the answer to `exec`, on another thread).
    fn exec_began(&self, exec: &str, pid: u32) {
        let mut inner = self.lock();
        let ended = inner
            .execs
            .get(exec)
            .is_some_and(|state| state.exit_code.is_some());
        let mut used = false;
        if let Some(state) = inner.execs.get_mut(exec) {
            state.running = !ended;
            state.pid = pid;
            used = state.in_use();
        }
        if used {
            let _ = inner.vm.hold(now_ms());
        }
    }

    /// An exit the agent reported: `true` if it was an exec's.
    pub(crate) fn exec_exited(self: &Arc<Self>, ticket: &StreamTicket, code: i32) -> bool {
        let mut inner = self.lock();
        let Some((id, state)) = inner.execs.iter_mut().find(|(_, e)| e.ticket == *ticket) else {
            return false;
        };
        let (id, container) = (id.clone(), state.container.clone());
        let owner = container.clone();
        let was_used = state.in_use();
        state.running = false;
        state.exit_code = Some(code);
        if was_used {
            // Without deciding, as a container's exit: the tick set below stops a VM whose window is over.
            inner.vm.let_go(now_ms());
        }
        let attributes = [
            ("execID".to_owned(), id),
            ("exitCode".to_owned(), code.to_string()),
        ]
        .into();
        let docker = DockerEvent {
            kind: "container".into(),
            action: "exec_die".into(),
            id: container,
            attributes,
        };
        self.emit(
            &mut inner,
            What::ExecExited {
                stream: ticket.clone(),
                exit_code: code,
                container: was_used.then(|| owner.clone()),
            },
            Some(docker),
        );
        // Old execs are forgotten, the oldest finished first, and never one made in the last minute: a client asks
        // for an exec's exit code right after it ends. (It used to forget any finished one, and with 8 clients at
        // once 40 % of them were told "No such exec instance" for their own exec.)
        while inner.execs.len() > 256 {
            let minute_ago = now_ms().saturating_sub(60_000);
            let Some(oldest) = inner
                .execs
                .iter()
                .filter(|(_, e)| !e.running && e.made_ms < minute_ago)
                .min_by_key(|(_, e)| e.made_ms)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            inner.execs.remove(&oldest);
        }
        self.changed.notify_all();
        drop(inner);
        if was_used {
            self.exec_ended(&owner);
        }
        self.schedule_vm_tick();
        true
    }

    /// The VM died: every exec that ran in it has ended, and lets go of its hold on the VM. Nothing reports their
    /// exits (the agent that would is gone), and before, each kept its hold for good: the next VM never slept.
    pub(crate) fn execs_lost(&self, inner: &mut super::Inner<F>) {
        self.execs_over(inner, super::vm::LOST, |_| true);
    }

    /// The execs that run in a container of `which` have ended with `code`, whatever the agent still says of them: each is
    /// told, and lets go of its hold on the VM, once.
    pub(super) fn execs_over(
        &self,
        inner: &mut super::Inner<F>,
        code: i32,
        which: impl Fn(&str) -> bool,
    ) {
        let over: Vec<(StreamTicket, Option<String>)> = inner
            .execs
            .values_mut()
            .filter(|e| which(&e.container))
            .filter_map(|e| {
                let used = e.in_use().then(|| e.container.clone());
                std::mem::take(&mut e.running).then(|| {
                    e.exit_code = Some(code);
                    (e.ticket.clone(), used)
                })
            })
            .collect();
        for (stream, container) in over {
            if container.is_some() {
                inner.vm.let_go(now_ms());
            }
            let ended = What::ExecExited {
                stream,
                exit_code: code,
                container,
            };
            self.emit(inner, ended, None);
        }
    }

    /// The client of an exec with a terminal has gone (its input ended): the process is hung up on, as a terminal
    /// that closes hangs up on its shell (SIGHUP). Without this a shell whose client died (a killed terminal, a
    /// live view that crashed) waited for input that never came, and its container, held awake by a running
    /// exec, never slept again. An exec with no terminal is not touched: the end of its input is its stdin's end.
    pub fn exec_hang_up(&self, exec: &str) {
        let (agent, ticket) = {
            let inner = self.lock();
            let Some(state) = inner.execs.get(exec).filter(|e| e.spec.tty && e.running) else {
                return;
            };
            (inner.agent.clone(), state.ticket.clone())
        };
        if let Some(agent) = agent {
            // Ended already, or the VM went: nothing to hang up on.
            let _ = agent.call(Op::SignalProcess {
                stdio: ticket,
                signal: SIGHUP,
            });
        }
    }

    /// An exec, as it is now.
    ///
    /// # Errors
    /// `not-found`.
    pub fn exec_inspect(&self, exec: &str) -> Result<ExecView, Fault> {
        let inner = self.lock();
        let state = inner.execs.get(exec).ok_or_else(|| {
            fault(
                ErrorCode::NotFound,
                format!("No such exec instance: {exec}"),
            )
        })?;
        Ok(ExecView {
            id: exec.to_owned(),
            container: state.container.clone(),
            spec: state.spec.clone(),
            running: state.running,
            pid: state.pid,
            exit_code: state.exit_code,
        })
    }

    /// The agent's ticket of an exec: what the control protocol's `exec-exited` event names it by.
    #[must_use]
    pub fn exec_ticket(&self, exec: &str) -> Option<StreamTicket> {
        self.lock().execs.get(exec).map(|e| e.ticket.clone())
    }

    /// The keys that detach a client from an exec, and whether it takes the client's input: set at its creation.
    pub fn set_exec_attach(&self, exec: &str, keys: Vec<u8>, stdin: bool) {
        if let Some(state) = self.lock().execs.get_mut(exec) {
            state.detach_keys = keys;
            state.stdin = stdin;
        }
    }

    /// Whether an exec takes its client's input.
    #[must_use]
    pub fn exec_takes_input(&self, exec: &str) -> bool {
        self.lock().execs.get(exec).is_none_or(|e| e.stdin)
    }

    /// The same, read when the exec starts.
    #[must_use]
    pub fn exec_detach_keys(&self, exec: &str) -> Vec<u8> {
        self.lock()
            .execs
            .get(exec)
            .map(|e| e.detach_keys.clone())
            .unwrap_or_default()
    }

    /// The exec an agent ticket belongs to.
    #[must_use]
    pub fn exec_by_ticket(&self, ticket: &StreamTicket) -> Option<String> {
        self.lock()
            .execs
            .iter()
            .find(|(_, e)| e.ticket == *ticket)
            .map(|(id, _)| id.clone())
    }

    /// A terminal changed size: an exec's, or (with `exec` false) a container's own.
    ///
    /// # Errors
    /// `not-found`, or the agent refuses (the process has no terminal, or has ended).
    pub fn resize(&self, name: &str, exec: bool, cols: u16, rows: u16) -> Result<(), Fault> {
        let (agent, ticket) = {
            let inner = self.lock();
            let ticket = if exec {
                inner.execs.get(name).map(|e| e.ticket.clone())
            } else {
                let id = super::resolve(&inner, name)?;
                inner.runtime.get(&id).and_then(|r| r.ticket.clone())
            };
            (inner.agent.clone(), ticket)
        };
        let (Some(agent), Some(stdio)) = (agent, ticket) else {
            return Err(fault(ErrorCode::Conflict, format!("{name} is not running")));
        };
        agent.call(Op::Resize { stdio, cols, rows }).map(|_| ())
    }
}
