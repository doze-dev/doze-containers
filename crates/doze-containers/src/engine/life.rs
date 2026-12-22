//! A container's life once it exists: inspect and list, stop, wait, pause, rename, update and restart (making,
//! starting and removing one are `create`, `start` and `remove`).

use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use doze_containers_proto::guest::Op;
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::{Resources, RestartPolicy, parse_signal};

use super::{Engine, fault, host};
use crate::state::{ContainerRecord, Phase};

/// What `wait` waits for, as Docker's API names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitFor {
    /// Until it is not running (at once, if it is not).
    NotRunning,
    /// Until it next exits, even if it is not running now.
    NextExit,
    /// Until it is removed.
    Removed,
}

fn not_running(record: &ContainerRecord) -> Fault {
    fault(
        ErrorCode::Conflict,
        format!("Container {} is not running", record.id),
    )
}

impl<F: Fs> Engine<F> {
    /// One container, from stored state.
    ///
    /// # Errors
    /// `not-found`.
    pub fn inspect(&self, name: &str) -> Result<ContainerRecord, Fault> {
        let inner = self.lock();
        let id = super::resolve(&inner, name)?;
        inner
            .store
            .containers
            .get(&id)
            .cloned()
            .ok_or_else(|| fault(ErrorCode::NotFound, format!("No such container: {name}")))
    }

    /// Every container, from stored state, newest first.
    #[must_use]
    pub fn list(&self) -> Vec<ContainerRecord> {
        let mut all: Vec<ContainerRecord> =
            self.lock().store.containers.values().cloned().collect();
        all.sort_by(|a, b| {
            b.created_ms
                .cmp(&a.created_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        all
    }

    /// Whether the container's process runs (asleep does not count).
    pub(crate) fn is_up(record: &ContainerRecord) -> bool {
        matches!(record.phase, Phase::Running | Phase::Paused) && !record.asleep
    }

    /// Waits until `done` says so about the container, or `patience` is over. `None`: the container is gone.
    pub(crate) fn wait_until(
        &self,
        id: &str,
        patience: Duration,
        done: impl Fn(&super::Inner<F>, &ContainerRecord) -> bool,
    ) -> Option<(ContainerRecord, bool)> {
        let until = Instant::now() + patience;
        let mut inner = self.lock();
        loop {
            let record = inner.store.containers.get(id)?.clone();
            let now = Instant::now();
            let finished = done(&inner, &record);
            if finished || now >= until {
                return Some((record, finished));
            }
            inner = self
                .changed
                .wait_timeout(inner, until - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// `container.stop`: the stop signal, then a kill after the grace.
    ///
    /// # Errors
    /// `unchanged` if it is not running.
    pub fn stop(
        self: &Arc<Self>,
        name: &str,
        grace_secs: Option<u32>,
    ) -> Result<ContainerRecord, Fault> {
        self.stop_by(name, grace_secs, None)
    }

    /// [`Engine::stop`], saying who stopped it (`ContainerView::stopped_by`) until it starts again: `by`, else the
    /// control client asking, else `the engine`.
    ///
    /// # Errors
    /// As [`Engine::stop`].
    pub fn stop_by(
        self: &Arc<Self>,
        name: &str,
        grace_secs: Option<u32>,
        by: Option<String>,
    ) -> Result<ContainerRecord, Fault> {
        // Always someone: a stop with no name reads to a stack's daemon as a crash.
        let by = Some(super::stacked::who(by));
        let id = self.resolve(name)?;
        let lock = self.container_lock(&id);
        let _one = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut record = self.inspect(&id)?;
        if record.asleep {
            return self.stop_sleeper(record, by);
        }
        if !Self::is_up(&record) {
            return Err(fault(
                ErrorCode::Unchanged,
                "the container is already stopped",
            ));
        }
        record = self.mark_stopping(&id, by)?;
        let Some(agent) = self.lock().agent.clone() else {
            self.exited(&id, None, 255, false);
            return self.inspect(&id);
        };
        // Frozen by the user's pause, or by the sleep policy before sleep (`dozing`): thawed first, or the stop
        // signal would wait in a frozen process until the grace ran out.
        let dozing = self
            .lock()
            .runtime
            .get_mut(&id)
            .is_some_and(|r| std::mem::take(&mut r.frozen));
        if record.phase == Phase::Paused || dozing {
            let _ = agent.call(Op::Thaw {
                container: id.clone(),
            });
        }
        let (signal, default_grace) = self.stop_rule(&record);
        let grace_secs = grace_secs.unwrap_or(default_grace);
        let grace = Duration::from_secs(u64::from(grace_secs));
        agent.call(Op::Signal {
            container: id.clone(),
            signal,
            all: false,
        })?;
        self.emit_kill(&record, signal);
        // Down, and its ports on the Mac let go: what `docker restart` binds again at once.
        let down = |inner: &super::Inner<F>, r: &ContainerRecord| {
            !Self::is_up(r) && !Self::holds_ports(inner, &r.id)
        };
        if let Some((_, false)) = self.wait_until(&id, grace, down) {
            self.forced(&id, grace_secs)?;
            agent.call(Op::Signal {
                container: id.clone(),
                signal: 9,
                all: true,
            })?;
            self.emit_kill(&record, 9);
            if let Some((_, false)) = self.wait_until(&id, Duration::from_secs(10), down) {
                return Err(fault(
                    ErrorCode::Internal,
                    format!("the container {} did not die of SIGKILL", record.name),
                ));
            }
        }
        self.inspect(&id)
    }

    /// Notes on the record of a container a stop is about to end with SIGKILL that its process did not end within
    /// `grace_secs` (`ContainerRecord::killed_after_secs`), before the kill, so the exit it makes is recorded with
    /// it: a stop someone asked for then reads as stopped, not as a kill.
    fn forced(&self, id: &str, grace_secs: u32) -> Result<(), Fault> {
        let mut inner = self.lock();
        let Some(mut record) = inner.store.containers.get(id).cloned() else {
            return Ok(());
        };
        if !Self::is_up(&record) {
            return Ok(());
        }
        record.killed_after_secs = Some(grace_secs);
        inner.store.put_container(record, false).map_err(host)
    }

    /// The signal that asks this container to stop and the seconds it then gets: the request's, the image's,
    /// or SIGTERM and ten.
    pub(super) fn stop_rule(&self, record: &ContainerRecord) -> (i32, u32) {
        let image = self
            .lock()
            .store
            .images
            .iter()
            .find(|i| i.digest == record.image_digest)
            .cloned();
        let config = image.and_then(|i| self.image_config(&i).ok());
        let from_image = config
            .as_ref()
            .map(|c| (c.config.stop_signal.clone(), c.config.stop_timeout));
        let name = record.request.stop_signal.clone().or_else(|| {
            from_image
                .as_ref()
                .map(|(s, _)| s.clone())
                .filter(|s| !s.is_empty())
        });
        let signal = name
            .and_then(|n| parse_signal(&n).ok())
            .map_or(15, |s| i32::from(s.number()));
        let secs = record
            .request
            .stop_timeout
            .or_else(|| from_image.and_then(|(_, t)| t))
            .unwrap_or(10);
        (signal, u32::try_from(secs).unwrap_or(10))
    }

    /// Docker's `kill` event: a signal was sent, whoever asked.
    pub(super) fn emit_kill(&self, record: &ContainerRecord, signal: i32) {
        let mut shown = record.clone();
        shown
            .request
            .labels
            .insert("signal".into(), signal.to_string());
        let mut inner = self.lock();
        self.emit_container(&mut inner, &shown, "kill");
    }

    /// `wait`: blocks until the container is as `what` says, and answers its exit code. `gone` is asked now and
    /// then; when it says the client has left, the wait ends with `cancelled`.
    ///
    /// # Errors
    /// `not-found`, `cancelled`.
    pub fn wait(&self, name: &str, what: WaitFor, gone: &dyn Fn() -> bool) -> Result<i32, Fault> {
        let id = self.resolve(name)?;
        let exits_before = self.lock().runtime.get(&id).map_or(0, |r| r.exits);
        loop {
            let done = |inner: &super::Inner<F>, r: &ContainerRecord| match what {
                WaitFor::NotRunning => !Self::is_up(r),
                WaitFor::NextExit => {
                    inner.runtime.get(&id).map_or(0, |r| r.exits) > exits_before && !Self::is_up(r)
                }
                WaitFor::Removed => false,
            };
            match self.wait_until(&id, Duration::from_millis(200), done) {
                None => return Ok(self.lock().departed.get(&id).copied().unwrap_or(0)),
                Some((record, true)) => return Ok(record.exit_code.unwrap_or(0)),
                Some((_, false)) => {}
            }
            if gone() {
                return Err(fault(ErrorCode::Cancelled, "the client went away"));
            }
        }
    }

    /// Notes that `id` is being stopped, and by whom, on its record as it is now: it may have ended by itself
    /// since the stop read it, and is then `unchanged`.
    fn mark_stopping(&self, id: &str, by: Option<String>) -> Result<ContainerRecord, Fault> {
        let stopping = self.change(id, false, |record, runtime| {
            if !Self::is_up(record) {
                return false;
            }
            record.user_stopped = true;
            record.stopped_by = by;
            if let Some(runtime) = runtime {
                runtime.stopping = true;
            }
            true
        })?;
        stopping.ok_or_else(|| fault(ErrorCode::Unchanged, "the container is already stopped"))
    }

    /// `pause` and `unpause`: the container's cgroup is frozen or thawed.
    ///
    /// # Errors
    /// `conflict`, in Docker's words, for a container in the wrong state.
    pub fn pause(self: &Arc<Self>, name: &str, pause: bool) -> Result<(), Fault> {
        let id = self.resolve(name)?;
        let lock = self.container_lock(&id);
        let _one = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let record = self.inspect(&id)?;
        let wrong = match (pause, record.phase, record.asleep) {
            (true, Phase::Running, false) | (false, Phase::Paused, false) => None,
            (true, Phase::Paused, false) => Some(format!("Container {id} is already paused")),
            (false, Phase::Running, false) => Some(format!("Container {id} is not paused")),
            _ => Some(format!("Container {id} is not running")),
        };
        if let Some(message) = wrong {
            return Err(fault(ErrorCode::Conflict, message));
        }
        let agent = self
            .lock()
            .agent
            .clone()
            .ok_or_else(|| not_running(&record))?;
        let asked = agent.call(if pause {
            Op::Freeze {
                container: id.clone(),
            }
        } else {
            Op::Thaw {
                container: id.clone(),
            }
        });
        match asked {
            Ok(_) => {}
            // It is so already: the sleep policy froze it before this pause (it reads `dozing`), and the agent
            // refuses a second freeze. The freeze that holds becomes the user's, below.
            Err(f) if f.code == ErrorCode::Unchanged => {}
            Err(f) => return Err(f),
        }
        // On the record as it is now: its process may have ended while the agent was asked.
        let changed = self.change(&id, false, |record, runtime| {
            if !Self::is_up(record) {
                return false;
            }
            record.phase = if pause { Phase::Paused } else { Phase::Running };
            // The freeze is the user's from here, and so is the thaw: it does not read `dozing`.
            if let Some(runtime) = runtime {
                runtime.frozen = false;
            }
            true
        })?;
        let Some(changed) = changed else {
            return Err(not_running(&record));
        };
        {
            let mut inner = self.lock();
            self.emit_container(
                &mut inner,
                &changed,
                if pause { "pause" } else { "unpause" },
            );
        }
        // Its sleep rule ran on while it was paused, and came to nothing (a paused container is not put to
        // sleep): the idle time starts again here, or no timer would be left and it would stay up, idle, until
        // its next use.
        if !pause {
            self.touch_service(&id);
        }
        Ok(())
    }

    /// `rename`.
    ///
    /// # Errors
    /// `conflict` for a name that is taken, `invalid` for one that is not a name.
    pub fn rename(&self, name: &str, new: &str) -> Result<(), Fault> {
        let new = new.strip_prefix('/').unwrap_or(new);
        let mut inner = self.lock();
        let id = super::resolve(&inner, name)?;
        if let Some(other) = inner.store.containers.values().find(|c| c.name == new) {
            let message = format!(
                "Conflict. The container name \"/{new}\" is already in use by container \"{}\". You have to remove (or rename) that container to be able to reuse that name.",
                other.id
            );
            return Err(fault(ErrorCode::Conflict, message));
        }
        let fine = new.len() > 1
            && new
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
        if !fine {
            return Err(fault(
                ErrorCode::Invalid,
                format!(
                    "Invalid container name ({new}), only [a-zA-Z0-9][a-zA-Z0-9_.-] are allowed"
                ),
            ));
        }
        let Some(mut record) = inner.store.containers.get(&id).cloned() else {
            return Err(fault(
                ErrorCode::NotFound,
                format!("No such container: {name}"),
            ));
        };
        let mut shown = record.clone();
        shown
            .request
            .labels
            .insert("oldName".into(), format!("/{}", record.name));
        record.name = new.to_owned();
        shown.name = new.to_owned();
        inner.store.put_container(record, true).map_err(host)?;
        self.emit_container(&mut inner, &shown, "rename");
        Ok(())
    }

    /// `update`: the restart policy and the limits are stored. A running container's cgroup is not changed (the
    /// agent has no request for it); the new limits apply from its next start, and the answer says so.
    ///
    /// # Errors
    /// `not-found`.
    pub fn update(
        &self,
        name: &str,
        restart: Option<RestartPolicy>,
        resources: Option<Resources>,
    ) -> Result<Vec<String>, Fault> {
        let mut inner = self.lock();
        let id = super::resolve(&inner, name)?;
        let Some(mut record) = inner.store.containers.get(&id).cloned() else {
            return Err(fault(
                ErrorCode::NotFound,
                format!("No such container: {name}"),
            ));
        };
        let mut warnings = Vec::new();
        if let Some(restart) = restart {
            record.request.restart = restart;
        }
        if let Some(resources) = resources {
            if Self::is_up(&record) && resources != record.request.resources {
                warnings.push(
                    "Doze Containers applies new limits at the container's next start".to_owned(),
                );
            }
            record.request.resources = resources;
        }
        inner
            .store
            .put_container(record.clone(), true)
            .map_err(host)?;
        self.emit_container(&mut inner, &record, "update");
        Ok(warnings)
    }

    /// `restart`: stop (if it runs), then start.
    ///
    /// # Errors
    /// What `stop` and `start` refuse, but for "already stopped".
    pub fn restart(
        self: &Arc<Self>,
        name: &str,
        grace_secs: Option<u32>,
    ) -> Result<ContainerRecord, Fault> {
        self.restart_by(name, grace_secs, None)
    }

    /// [`Engine::restart`], saying who stopped it between (as [`Engine::stop_by`]): until the start, its exit is a
    /// stop, not a crash.
    ///
    /// # Errors
    /// As [`Engine::restart`].
    pub fn restart_by(
        self: &Arc<Self>,
        name: &str,
        grace_secs: Option<u32>,
        by: Option<String>,
    ) -> Result<ContainerRecord, Fault> {
        match self.stop_by(name, grace_secs, by) {
            Ok(_) => {}
            Err(f) if f.code == ErrorCode::Unchanged => {}
            Err(f) => return Err(f),
        }
        let record = self.start(name)?;
        let mut inner = self.lock();
        self.emit_container(&mut inner, &record, "restart");
        Ok(record)
    }
}
