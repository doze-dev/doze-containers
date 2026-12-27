//! Starting a container: the VM woken, the network joined, the root prepared, the process started.

use std::sync::Arc;
use std::time::{Duration, Instant};

use doze_containers_proto::guest::{Answer, LayerSource, Op};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_fs::fs::Fs;
use doze_runspec::RunPlan;

use super::{Engine, fault, host, hostnet, hub};
use crate::agent::Agent;
use crate::state::{ContainerRecord, ImageRecord, Phase};
use crate::util::now_ms;

/// How long the last run gets to let go of its network and ports: a few requests to the agent.
const LEAVES: Duration = Duration::from_secs(10);
/// How long a start waits for the last processes of the run before to end, and how often it asks. They were killed.
const LAST_ENDS: Duration = Duration::from_secs(5);
const ENDING_LOOK: Duration = Duration::from_millis(20);

/// A start whose process runs, and whose record says so.
struct Begun {
    agent: Arc<dyn Agent>,
    record: ContainerRecord,
    ticket: StreamTicket,
    generation: u64,
}

impl<F: Fs> Engine<F> {
    /// `container.start`: wakes the VM if it sleeps, prepares the root, starts the process.
    ///
    /// # Errors
    /// `unchanged` if it runs already; `wake-failed`; the agent's fault for a process that could not be started,
    /// with Docker's exit code in it.
    pub fn start(self: &Arc<Self>, name: &str) -> Result<ContainerRecord, Fault> {
        self.start_since(name, self.came())
    }

    /// [`Engine::start`] for a request that came before.
    pub(super) fn start_since(
        self: &Arc<Self>,
        name: &str,
        came: super::Came,
    ) -> Result<ContainerRecord, Fault> {
        let id = self.resolve(name)?;
        let _kept = self.rouse_group(&id, super::Trigger::Start, came);
        let lock = self.container_lock(&id);
        let _one = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.start_locked(&id, false, came)
    }

    /// `DOZE_CONTAINERS_STAGES=1`: every start's stages go to the log, not only a cold one's (measurements).
    fn begin_stages(&self) {
        if std::env::var_os("DOZE_CONTAINERS_STAGES").is_some() {
            let mut stages = self
                .stages
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if stages.is_empty() {
                stages.push(("start", self.clock.now()));
            }
        }
    }

    /// The start itself, with the container's lock held. `by_policy` is a restart or a wake from sleep: the
    /// user's stop is then not forgotten by it. Refused if the engine was asked to stop since it `came`.
    pub(super) fn start_locked(
        self: &Arc<Self>,
        id: &str,
        by_policy: bool,
        came: super::Came,
    ) -> Result<ContainerRecord, Fault> {
        let gone = || fault(ErrorCode::NotFound, format!("No such container: {id}"));
        self.begin_stages();
        let (record, image) = {
            let inner = self.lock();
            let record = inner.store.containers.get(id).cloned().ok_or_else(gone)?;
            let image = inner
                .store
                .images
                .iter()
                .find(|i| i.digest == record.image_digest)
                .cloned();
            (record, image)
        };
        if matches!(record.phase, Phase::Running | Phase::Paused) && !record.asleep {
            return Err(fault(
                ErrorCode::Unchanged,
                "the container is already running",
            ));
        }
        let image = image.ok_or_else(|| {
            fault(
                ErrorCode::NotFound,
                format!("the image of {} is gone", record.name),
            )
        })?;
        let (request, fitted) = self.request_to_run_noting(&record);
        let plan = self.plan_for(id, &image, &request)?;
        self.say_fitted(id, fitted);
        let health = plan.process.health.clone();
        self.count_start(came)?;
        let begun = self.start_counted((&record, &image), plan, by_policy);
        self.lock().starting -= 1;
        self.changed.notify_all();
        let begun = begun?;
        self.after_started(
            &begun.agent,
            &begun.record,
            &begun.ticket,
            begun.generation,
            health,
        )
    }

    /// Counts a start in flight, if the engine was not asked to stop since it `came`: in one hold of the lock, for that
    /// stop waits for those that are counted. Before the VM's wake, so the wake knows a start waits on it (its stages run
    /// on into the start's). And the VM is held from here, before the agent is taken: the warm window does not end under a
    /// start in flight (`Engine::settle_vm`). The hold becomes the running process's, or is let go if there is none.
    fn count_start(&self, came: super::Came) -> Result<(), Fault> {
        let mut inner = self.lock();
        if !came.holds(&inner) {
            return Err(super::rouse::stopped_since());
        }
        inner.starting += 1;
        let _ = inner.vm.hold(now_ms());
        Ok(())
    }

    /// The start from the VM's wake until its record says that it runs, or why not.
    fn start_counted(
        self: &Arc<Self>,
        (record, image): (&ContainerRecord, &ImageRecord),
        plan: RunPlan,
        by_policy: bool,
    ) -> Result<Begun, Fault> {
        let id = record.id.as_str();
        let health = plan.process.health.clone();
        let agent = self.agent().inspect_err(|_| self.release_vm())?;
        self.refresh_clock(&agent);
        self.before_start();
        match self.networked(&agent, record, image, plan) {
            Ok((ticket, pid, embedded_dns)) => {
                let ready = self.ready_started(&*agent, record, health.as_ref());
                let recorded = self.record_started(id, (&ticket, pid), by_policy, ready);
                let (record, generation) = recorded.inspect_err(|_| self.release_vm())?;
                if let Some(runtime) = self.lock().runtime.get_mut(id) {
                    runtime.embedded_dns = embedded_dns;
                }
                Ok(Begun {
                    agent,
                    record,
                    ticket,
                    generation,
                })
            }
            Err(why) => {
                let recorded = self.record_failed(id, &why);
                self.release_vm();
                Err(recorded.err().unwrap_or(why))
            }
        }
    }

    /// A start that the agent refused: the record says why, and nobody waits on a process that never ran.
    fn record_failed(self: &Arc<Self>, id: &str, why: &Fault) -> Result<(), Fault> {
        let mut inner = self.lock();
        let mut record = inner
            .store
            .containers
            .get(id)
            .cloned()
            .ok_or_else(|| fault(ErrorCode::NotFound, format!("No such container: {id}")))?;
        record.error.clone_from(&why.message);
        record.exit_code = Some(i32::from(why.exit_code.unwrap_or(125)));
        super::written(
            inner.store.put_container(record.clone(), false),
            "a container's start",
        );
        self.changed.notify_all();
        drop(inner);
        // Whoever attached before the start is let go, as Docker lets them go; a `--rm` container that never ran
        // is removed, which is what its client waits for.
        self.hub(id).end();
        if record.auto_remove {
            let _ = self.forget(&record);
        }
        Ok(())
    }

    /// The ports to publish at this start: what was asked, every exposed port for `-P`, or, for a container
    /// that wakes from sleep, exactly the host ports its listeners already hold.
    fn ports_of(
        &self,
        record: &ContainerRecord,
        image: &ImageRecord,
    ) -> Vec<doze_runspec::PortMapping> {
        use doze_runspec::{HostPort, PortMapping};
        let kept: Vec<_> = self
            .lock()
            .runtime
            .get(&record.id)
            .map(|r| r.bound.clone())
            .unwrap_or_default();
        if !kept.is_empty() {
            return kept
                .iter()
                .filter(|p| p.host_ip.is_ipv4())
                .map(|p| PortMapping {
                    host_ip: Some(p.host_ip).filter(|ip| !ip.is_unspecified()),
                    host_port: HostPort::Fixed(p.host_port),
                    container_port: p.container_port,
                    protocol: p.protocol,
                })
                .collect();
        }
        let mut ports = record.request.ports.clone();
        let all = record
            .docker
            .as_ref()
            .and_then(|d| d.pointer("/HostConfig/PublishAllPorts"))
            .and_then(serde_json::Value::as_bool);
        if all == Some(true) {
            let exposed = self
                .image_config(image)
                .map(|c| c.config.exposed_ports.keys().cloned().collect::<Vec<_>>())
                .unwrap_or_default();
            for key in exposed.iter().chain(&record.request.expose) {
                if let Ok(more) = doze_runspec::parse_port_spec(key) {
                    ports.extend(
                        more.into_iter()
                            .filter(|m| {
                                !ports.iter().any(|p| {
                                    p.container_port == m.container_port && p.protocol == m.protocol
                                })
                            })
                            .collect::<Vec<_>>(),
                    );
                }
            }
        }
        ports
    }

    /// Waits until the container's last run is over: its process has gone (one put to sleep may take long to die), and it
    /// has let go of its network and its ports (`exits.rs`). It does so by the container's id, after its exit is on the
    /// record, and would take this start's.
    fn has_left(&self, record: &ContainerRecord) -> Result<(), Fault> {
        let left = |inner: &super::Inner<F>, r: &ContainerRecord| {
            let runtime = inner.runtime.get(&r.id);
            runtime.is_none_or(|r| r.ticket.is_none()) && !inner.ports_closing.contains(&r.id)
        };
        match self.wait_until(&record.id, LEAVES, left) {
            Some((_, false)) => Err(fault(
                ErrorCode::Internal,
                format!(
                    "the last run of {} has not ended and let go of its network",
                    record.name
                ),
            )),
            _ => Ok(()),
        }
    }

    /// The network first (addresses, published ports bound on the Mac), then the process; whatever fails, the
    /// network is as it was.
    fn networked(
        self: &Arc<Self>,
        agent: &Arc<dyn Agent>,
        record: &ContainerRecord,
        image: &ImageRecord,
        plan: RunPlan,
    ) -> Result<(StreamTicket, u32, bool), Fault> {
        let request = self.binds_to_start(&record.request)?;
        self.none_set_aside_writes(agent, &request)?;
        self.share_binds(agent, &request)?;
        self.note_bound(&record.id, &request);
        self.has_left(record)?;
        let net = self.net_join(agent, record, &self.ports_of(record, image))?;
        let embedded_dns = net.dns.is_some();
        let opened = self.open_ports(&record.id, &record.name, &net.published);
        let launched = opened.and_then(|()| {
            self.launch(
                agent,
                record,
                image,
                hostnet::with_net(plan, net, self.vm_router(), &record.request),
            )
        });
        match launched {
            Ok((ticket, pid)) => Ok((ticket, pid, embedded_dns)),
            Err(why) => {
                self.close_ports(&record.id);
                self.net_leave(&record.id);
                Err(why)
            }
        }
    }

    /// What follows a recorded start: its output carried, its health and sleep policies begun, and an exit that
    /// came before the record was made (a process that ended in its first milliseconds, as `true` on a fresh VM
    /// does) taken now.
    fn after_started(
        self: &Arc<Self>,
        agent: &Arc<dyn Agent>,
        record: &ContainerRecord,
        ticket: &StreamTicket,
        generation: u64,
        health: Option<doze_runspec::HealthConfig>,
    ) -> Result<ContainerRecord, Fault> {
        let id = record.id.as_str();
        self.spawn_pump(agent, id, ticket, record.request.tty);
        self.begin_watching(id, generation, health);
        let early = self.lock().early_exits.remove(&ticket.0);
        if let Some((code, oom)) = early {
            // On a thread of its own, as an exit from the agent is: this start holds the container's lock, and
            // an exit may need it (`--rm` removes the container). Taken here, it deadlocked (`dzc-test run --rm`,
            // 41 minutes, 14:21).
            let (engine, owner, ticket) = (Arc::clone(self), id.to_owned(), ticket.clone());
            let _ = std::thread::Builder::new()
                .name("exit".into())
                .stack_size(512 * 1024)
                .spawn(move || engine.exited(&owner, Some(&ticket), code, oom));
        }
        Ok(record.clone())
    }

    /// What every running process gets from the daemon that watches it, whether that daemon started it or found
    /// it running: its health check, its sleep rule and its readiness begun, and its first sample asked for. These live in
    /// memory only, so a daemon that takes a container over must begin them again or it has none.
    pub(crate) fn begin_watching(
        self: &Arc<Self>,
        id: &str,
        generation: u64,
        health: Option<doze_runspec::HealthConfig>,
    ) {
        self.begin_health(id, generation, health);
        self.begin_service(id);
        self.begin_ready(id, generation);
        self.first_sample(id, generation);
    }

    /// A process runs: the record says so and the start is announced. The start's hold on the VM is the
    /// process's from here: its exit lets it go.
    fn record_started(
        &self,
        id: &str,
        (ticket, pid): (&StreamTicket, u32),
        by_policy: bool,
        ready: super::ready::Run,
    ) -> Result<(ContainerRecord, u64), Fault> {
        let mut inner = self.lock();
        let Some(mut record) = inner.store.containers.get(id).cloned() else {
            return Err(fault(
                ErrorCode::NotFound,
                format!("No such container: {id}"),
            ));
        };
        record.phase = Phase::Running;
        record.asleep = false;
        record.exit_code = None;
        record.oom = false;
        record.error.clear();
        record.started_ms = Some(now_ms());
        record.finished_ms = None;
        record.stopped_by = None;
        record.killed_after_secs = None;
        record.ticket = Some(ticket.0.clone());
        if !by_policy {
            record.user_stopped = false;
            self.oom_restarted(&mut inner, id);
        }
        let runtime = inner.runtime.entry(id.to_owned()).or_default();
        runtime.generation += 1;
        runtime.ticket = Some(ticket.clone());
        runtime.pid = pid;
        runtime.started = Some(Instant::now());
        // A sample of an earlier run is not this one's.
        runtime.memory = None;
        // What the last run listened on is not what this one does, and its listeners at the container's name
        // closed with it: an answer equal to the old one must still open them again.
        runtime.listening = None;
        runtime.alone = super::listening::Alone::default();
        runtime.ready = ready;
        let generation = runtime.generation;
        inner.touched = true;
        inner
            .store
            .put_container(record.clone(), false)
            .map_err(host)?;
        Self::expect_output(&mut inner, id);
        self.emit_container(&mut inner, &record, "start");
        Ok((record, generation))
    }

    /// A layer file as the agent finds it: on the VM's layer share, or on a Linux host at its own path.
    pub(crate) fn layer_source(&self, file: &str) -> LayerSource {
        let path = if self.config.hosted {
            self.config.layers().join(file).display().to_string()
        } else {
            format!("/layers/{file}")
        };
        LayerSource::File { path }
    }

    /// The container's root in the guest (its layers mounted, its writable layer made), if the agent does not hold
    /// it already: before a start, and before `docker cp` into a container that was created and never started.
    pub(crate) fn prepare_root(
        &self,
        agent: &Arc<dyn Agent>,
        record: &ContainerRecord,
        image: &ImageRecord,
    ) -> Result<(), Fault> {
        if self.lock().held.contains(&record.id) {
            return Ok(());
        }
        let files: Vec<String> = image
            .layers
            .iter()
            .map(crate::state::LayerRecord::file_name)
            .collect();
        let layers = files.iter().map(|f| self.layer_source(f)).collect();
        // Recorded before the guest is asked: from now on these files stay on the Mac while the record does.
        {
            let mut inner = self.lock();
            if let Some(mut stored) = inner.store.containers.get(&record.id).cloned()
                && stored.layer_files != files
            {
                stored.layer_files.clone_from(&files);
                inner.store.put_container(stored, false).map_err(host)?;
            }
        }
        agent.call(Op::Prepare {
            container: record.id.clone(),
            layers,
            read_only: record.request.read_only_rootfs,
        })?;
        self.lock().held.insert(record.id.clone());
        Ok(())
    }

    /// Prepare (if the agent does not hold the root already), the volumes, then `start`.
    fn launch(
        &self,
        agent: &Arc<dyn Agent>,
        record: &ContainerRecord,
        image: &ImageRecord,
        plan: RunPlan,
    ) -> Result<(StreamTicket, u32), Fault> {
        let id = &record.id;
        self.prepare_root(agent, record, image)?;
        self.stage("root prepared (layers mounted)");
        let request = self.as_binds(&record.request);
        self.guest_volumes(agent, &request)?;
        self.fill_folders(agent, record)?;
        self.stage("volumes ready");
        let generation = self.lock().runtime.get(id).map_or(0, |r| r.generation) + 1;
        let ticket = Self::ticket_for(id, generation);
        let stop = self.stop_rule(record);
        let op = Op::Start {
            container: id.clone(),
            plan: Some(Box::new(plan)),
            stop_signal: stop.signal,
            stop_secs: stop.grace_secs,
            stdio: ticket.clone(),
        };
        match Self::ask_to_start(agent, op)? {
            Answer::Started { pid } => {
                self.stage("process started");
                self.log_stages();
                Ok((ticket, pid))
            }
            other => Err(fault(
                ErrorCode::Protocol,
                format!("`start` answered {other:?}"),
            )),
        }
    }

    /// Asks the agent for a start, again while something of the last run is still ending: the kernel ends what a
    /// container's first process leaves behind a moment after it, and a start may come in between.
    fn ask_to_start(agent: &Arc<dyn Agent>, op: Op) -> Result<Answer, Fault> {
        let until = Instant::now() + LAST_ENDS;
        loop {
            match agent.call(op.clone()) {
                // One with an exit code is about what the start asks for.
                Err(why)
                    if why.code == ErrorCode::Conflict
                        && why.exit_code.is_none()
                        && Instant::now() < until =>
                {
                    std::thread::sleep(ENDING_LOOK);
                }
                answer => return answer,
            }
        }
    }

    /// Says in the container's own log that its CPU limits were brought within the VM, once for each container
    /// while this daemon lives (a sleeper is started at every wake).
    fn say_fitted(&self, id: &str, fitted: Option<String>) {
        let Some(said) = fitted else {
            return;
        };
        if !self.lock().cpu_fit_said.insert(id.to_owned()) {
            return;
        }
        self.say_in_log(id, &said);
    }

    /// The process that the record names from here on will have its output carried ([`Engine::spawn_pump`]). In the same
    /// hold of the lock: its exit may come at once, and has to find the number of its own run.
    pub(super) fn expect_output(inner: &mut super::Inner<F>, id: &str) {
        let run = inner.hubs.entry(id.to_owned()).or_default().expect();
        inner.runtime.entry(id.to_owned()).or_default().run = run;
    }

    /// One thread per running process carries its stream: output to the log and the attached, input back.
    pub(crate) fn spawn_pump(
        self: &Arc<Self>,
        agent: &Arc<dyn Agent>,
        id: &str,
        ticket: &StreamTicket,
        tty: bool,
    ) {
        let hub = self.hub(id);
        let run = self.lock().runtime.get(id).map_or(0, |r| r.run);
        let (Ok(log), Ok(stream)) = (self.logs.of(id), agent.open_stream(ticket)) else {
            hub.end_of(run);
            return;
        };
        let _ = std::thread::Builder::new()
            .name("pump".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let _ = hub::pump(stream, tty, &log, &hub, run);
            });
    }
}
