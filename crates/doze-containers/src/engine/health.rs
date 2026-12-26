//! Health checks: `doze-runspec`'s state machine, fed by probes run as execs.

use std::io::Read;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use doze_containers_proto::ErrorCode;
use doze_containers_proto::control::Exec;
use doze_containers_proto::guest::Op;
use doze_fs::fs::Fs;
use doze_runspec::{Health, HealthConfig, HealthEvent, ProbeResult};

use super::Engine;
use crate::util::now_ms;

const SIGKILL: i32 = 9;
/// How long the end of a killed probe is waited for.
const KILLED: Duration = Duration::from_secs(1);
/// When a probe that met the same command being run for somebody else (`peers/back.rs`) is made instead.
const AGAIN: Duration = Duration::from_secs(1);

/// The exec of a command whose output is collected: no terminal, the container's own user and environment.
fn captured(id: &str, argv: Vec<String>) -> Exec {
    Exec {
        container: id.to_owned(),
        argv,
        env: Vec::new(),
        user: None,
        working_dir: None,
        tty: false,
    }
}

impl<F: Fs> Engine<F> {
    /// The daemon's own monotonic clock, as the health machine wants time: a duration since a fixed point.
    #[must_use]
    pub fn mono() -> Duration {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        START.get_or_init(Instant::now).elapsed()
    }

    /// A container started: if it has a health check, it is `starting` and its first probe is set.
    pub(crate) fn begin_health(
        self: &Arc<Self>,
        id: &str,
        generation: u64,
        config: Option<HealthConfig>,
    ) {
        let Some(config) = config else {
            return;
        };
        let health = Health::new(config, Self::mono());
        let wait = health.next_probe_in(Self::mono());
        if let Some(runtime) = self.lock().runtime.get_mut(id) {
            runtime.health = Some(health);
        }
        self.schedule_probe(id, generation, wait);
    }

    fn schedule_probe(self: &Arc<Self>, id: &str, generation: u64, wait: Duration) {
        let engine = Arc::clone(self);
        let id = id.to_owned();
        self.timers
            .after(wait, move || engine.probe(&id, generation));
    }

    /// One probe: an exec of the check's command, its output kept, its exit code (or its timeout) recorded. It is put off
    /// if the same command runs for somebody else just now: that says nothing of the container.
    pub(crate) fn probe(self: &Arc<Self>, id: &str, generation: u64) {
        let config = {
            let inner = self.lock();
            let Some(runtime) = inner
                .runtime
                .get(id)
                .filter(|r| r.generation == generation && r.ticket.is_some())
            else {
                return;
            };
            let Some(health) = &runtime.health else {
                return;
            };
            health.config().clone()
        };
        let start = Self::mono();
        let Some(result) = self.run_probe(id, generation, &config, start) else {
            return self.schedule_probe(id, generation, AGAIN);
        };
        let mut inner = self.lock();
        let Some(runtime) = inner
            .runtime
            .get_mut(id)
            .filter(|r| r.generation == generation)
        else {
            return;
        };
        let Some(health) = runtime.health.as_mut() else {
            return;
        };
        let events = health.probe_finished(result);
        let wait = health.next_probe_in(Self::mono());
        let record = inner.store.containers.get(id).cloned();
        for event in events {
            if let (HealthEvent::Status(_), Some(record)) = (&event, &record) {
                self.emit_container(&mut inner, record, &event.action());
            }
        }
        drop(inner);
        self.schedule_probe(id, generation, wait);
    }

    /// `None`: it was not made, for the same command is being run for somebody else.
    fn run_probe(
        self: &Arc<Self>,
        id: &str,
        generation: u64,
        config: &HealthConfig,
        start: Duration,
    ) -> Option<ProbeResult> {
        Some(
            match self.probed(id, generation, &config.argv, config.timeout) {
                Ok((Some(code), output)) => {
                    ProbeResult::finished(start, Self::mono(), code, &output)
                }
                Ok((None, output)) => {
                    ProbeResult::timed_out(start, Self::mono(), config.timeout, &output)
                }
                Err(why) if why.code == ErrorCode::InUse => return None,
                Err(why) => ProbeResult::finished(start, Self::mono(), -1, why.message.as_bytes()),
            },
        )
    }

    /// Runs a command in a container and collects what it writes: its exit code (`None` if it was still running
    /// after `patience`, and it runs on) and its output, both streams together.
    ///
    /// # Errors
    /// The container is not running, or the program cannot be run.
    pub fn capture(
        self: &Arc<Self>,
        id: &str,
        argv: Vec<String>,
        patience: Duration,
    ) -> Result<(Option<i32>, Vec<u8>), doze_containers_proto::Fault> {
        let exec = self.exec_make(captured(id, argv), self.came())?;
        self.capture_exec(exec, patience)
    }

    /// A probe's command, run in run `generation` of the container and no other: nothing is woken for it, a container
    /// that has ended or gone to sleep since is refused, and it is no use of the container. One that takes longer than
    /// `patience` is killed, and until it is gone the same command is not run again: `None`, as if this one had
    /// taken too long.
    ///
    /// # Errors
    /// The container is not running, or the program cannot be run; `in-use`: the same command is being run, and not
    /// for as long as `patience` yet.
    pub(crate) fn probed(
        self: &Arc<Self>,
        id: &str,
        generation: u64,
        argv: &[String],
        patience: Duration,
    ) -> Result<(Option<i32>, Vec<u8>), doze_containers_proto::Fault> {
        let begun = {
            let inner = self.lock();
            let same = inner.execs.values().filter(|e| e.probes(id, argv));
            same.map(|e| e.made_ms).min()
        };
        if let Some(begun) = begun {
            let runs = Duration::from_millis(now_ms().saturating_sub(begun));
            if runs >= patience {
                return Ok((None, Vec::new()));
            }
            let why = "the command is being run already";
            return Err(super::fault(ErrorCode::InUse, why));
        }
        let exec = self.exec_of_the_awake(captured(id, argv.to_vec()), true)?;
        let same = {
            let inner = self.lock();
            let run = inner.runtime.get(id);
            run.is_some_and(|r| r.generation == generation && r.ticket.is_some())
        };
        if !same {
            self.lock().execs.remove(&exec);
            return Err(super::fault(
                ErrorCode::Conflict,
                format!("Container {id} is not running"),
            ));
        }
        let owed = self.command_begins(id, generation);
        let found = self.capture_or_kill(&exec, patience);
        if owed {
            self.command_ended(id, generation);
        }
        found
    }

    fn capture_or_kill(
        self: &Arc<Self>,
        exec: &str,
        patience: Duration,
    ) -> Result<(Option<i32>, Vec<u8>), doze_containers_proto::Fault> {
        let found = self.capture_exec(exec.to_owned(), patience)?;
        if found.0.is_none() {
            self.exec_kill(exec);
            if self.wait_exec(exec, KILLED).is_some() {
                self.lock().execs.remove(exec);
            }
        }
        Ok(found)
    }

    /// Kills an exec that took too long.
    fn exec_kill(&self, exec: &str) {
        let (agent, ticket) = {
            let inner = self.lock();
            let running = inner.execs.get(exec).filter(|e| e.running);
            (inner.agent.clone(), running.map(|e| e.ticket.clone()))
        };
        if let (Some(agent), Some(stdio)) = (agent, ticket) {
            // Ended already, or the VM went: there is nothing to kill.
            let _ = agent.call(Op::SignalProcess {
                stdio,
                signal: SIGKILL,
            });
        }
    }

    fn capture_exec(
        self: &Arc<Self>,
        exec: String,
        patience: Duration,
    ) -> Result<(Option<i32>, Vec<u8>), doze_containers_proto::Fault> {
        let mut stream = match self.exec_start(&exec) {
            Ok(stream) => stream,
            Err(why) => {
                self.lock().execs.remove(&exec);
                return Err(why);
            }
        };
        stream.close_write();
        let raw = Arc::new(Mutex::new(Vec::new()));
        let (sink, closer) = (Arc::clone(&raw), stream.split());
        let reader = std::thread::Builder::new()
            .name("capture".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let mut chunk = [0u8; 8192];
                while let Ok(n) = stream.read(&mut chunk) {
                    let mut held = sink.lock().unwrap_or_else(PoisonError::into_inner);
                    if n == 0 || held.len() > 1 << 20 {
                        break;
                    }
                    held.extend_from_slice(chunk.get(..n).unwrap_or_default());
                }
            });
        let code = self.wait_exec(&exec, patience);
        match (code, closer, reader) {
            (Some(_), _, Ok(reader)) => {
                let _ = reader.join();
            }
            (_, Ok(closer), _) => closer.close(),
            _ => {}
        }
        // One that has ended is forgotten. One that still runs is kept: it holds the VM and counts as a use of
        // its container until the agent reports its exit, and that report must find it (forgotten here, its
        // hold on the VM was never given back and the idle time it stood in the way of never started again).
        if code.is_some() {
            self.lock().execs.remove(&exec);
        }
        let raw = raw.lock().unwrap_or_else(PoisonError::into_inner).clone();
        // Docker's frames: 8 bytes of header before each piece of output.
        let (mut output, mut rest) = (Vec::new(), raw.as_slice());
        while let Some(&[_, _, _, _, a, b, c, d]) = rest.get(..8) {
            let size = u32::from_be_bytes([a, b, c, d]) as usize;
            output.extend_from_slice(rest.get(8..8 + size).unwrap_or_default());
            rest = rest.get(8 + size..).unwrap_or_default();
        }
        Ok((code, output))
    }

    /// Waits for an exec's exit code for at most `patience`.
    fn wait_exec(&self, exec: &str, patience: Duration) -> Option<i32> {
        let until = Instant::now() + patience;
        let mut inner = self.lock();
        loop {
            let code = inner.execs.get(exec)?.exit_code;
            let now = Instant::now();
            if code.is_some() || now >= until {
                return code;
            }
            inner = self
                .changed
                .wait_timeout(inner, until - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// A container's health, as Docker words it, when it has a check and runs.
    #[must_use]
    pub fn health_of(&self, id: &str) -> Option<Health> {
        self.lock().runtime.get(id).and_then(|r| r.health.clone())
    }
}
