//! Making a container and starting it.

use std::sync::Arc;
use std::time::Instant;

use doze_containers_proto::guest::{Answer, LayerSource, Op};
use doze_containers_proto::{ErrorCode, Fault, StreamTicket};
use doze_fs::fs::Fs;
use doze_oci::ImageConfig;
use doze_runspec::{ContainerRequest, Facts, Host, Mount, RunPlan};

use super::{CreateSpec, Engine, binds, fault, host, hub};
use crate::agent::Agent;
use crate::state::{ContainerRecord, ImageRecord, Phase, images};
use crate::util::{made_up_name, now_ms, random_hex};

/// Docker's rule for a container's name.
fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
        && name.len() > 1
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// A runspec refusal as a fault: Docker answers these with 400 and the text.
pub(crate) fn refused(e: &doze_runspec::Error) -> Fault {
    match e {
        doze_runspec::Error::Unsupported(text) => fault(ErrorCode::Unsupported, text.clone()),
        doze_runspec::Error::Exec { message, exit_code } => {
            fault(ErrorCode::Invalid, message.clone()).with_exit_code(*exit_code)
        }
        other => fault(ErrorCode::Invalid, other.to_string()),
    }
}

/// The name of a new container: the one asked for, if it is a name and free, or one made up.
fn pick_name<F: Fs>(
    inner: &super::Inner<F>,
    id: &str,
    asked: Option<String>,
) -> Result<String, Fault> {
    let holder = |name: &str| {
        inner
            .store
            .containers
            .values()
            .find(|c| c.name == name)
            .map(|c| c.id.clone())
    };
    let Some(name) = asked else {
        let made = (0..)
            .map(|n| made_up_name(id, n))
            .find(|n| holder(n).is_none());
        return Ok(made.unwrap_or_else(|| id.to_owned()));
    };
    if !valid_name(&name) {
        let message =
            format!("Invalid container name ({name}), only [a-zA-Z0-9][a-zA-Z0-9_.-] are allowed");
        return Err(fault(ErrorCode::Invalid, message));
    }
    match holder(&name) {
        None => Ok(name),
        Some(by) => Err(fault(
            ErrorCode::Conflict,
            format!(
                "Conflict. The container name \"/{name}\" is already in use by container \"{by}\". You have to remove (or rename) that container to be able to reuse that name."
            ),
        )),
    }
}

impl<F: Fs> Engine<F> {
    /// An image's config, read from the blob store once and kept.
    pub(crate) fn image_config(&self, image: &ImageRecord) -> Result<Arc<ImageConfig>, Fault> {
        let key = image.config.to_string();
        if let Some(config) = self.lock().configs.get(&key) {
            return Ok(Arc::clone(config));
        }
        let bytes = self
            .blobs()
            .read(&image.config, doze_oci::MAX_CONFIG_BYTES)
            .map_err(host)?;
        let config = Arc::new(ImageConfig::parse(&bytes).map_err(host)?);
        self.lock().configs.insert(key, Arc::clone(&config));
        Ok(config)
    }

    pub(crate) fn plan_for(
        &self,
        id: &str,
        image: &ImageRecord,
        request: &ContainerRequest,
    ) -> Result<RunPlan, Fault> {
        let config = self.image_config(image)?;
        let host = Host {
            container_id: id.to_owned(),
            ..Host::default()
        };
        let facts = Facts {
            cpus: self.config.cpus,
            resolv_conf: b"",
            passwd_group: None,
        };
        RunPlan::new(&config, request, &host, facts).map_err(|e| refused(&e))
    }

    /// Anonymous volumes, as Docker has them: every volume mount without a name (`-v /path`) and every `VOLUME`
    /// of the image that nothing is mounted over gets a volume of its own under a name the engine draws (64 hex
    /// digits). The names are put in the request, so the plan and the agent see named volumes only; the list
    /// comes back for the container's record (`rm -v` removes them).
    fn name_anonymous(
        &self,
        image: &ImageRecord,
        request: &mut ContainerRequest,
    ) -> Result<Vec<String>, Fault> {
        let config = self.image_config(image)?;
        let mut named = Vec::new();
        for target in config.config.volumes.keys() {
            let covered = request
                .mounts
                .iter()
                .any(|m| m.target().trim_end_matches('/') == target.trim_end_matches('/'))
                || request.tmpfs.contains_key(target);
            if !covered {
                request.mounts.push(Mount::Volume {
                    name: None,
                    target: target.clone(),
                    read_only: false,
                    nocopy: false,
                    subpath: None,
                });
            }
        }
        for mount in &mut request.mounts {
            if let Mount::Volume {
                name: name @ None, ..
            } = mount
            {
                let drawn = random_hex(32).map_err(host)?;
                *name = Some(drawn.clone());
                named.push(drawn);
            }
        }
        Ok(named)
    }

    /// `container.create`: checked as far as it can be without the VM, and stored.
    ///
    /// # Errors
    /// `not-found` for an image that is not here, `conflict` for a name that is taken, `invalid` for a request
    /// Docker would refuse, in Docker's words.
    pub fn create(self: &Arc<Self>, spec: CreateSpec) -> Result<ContainerRecord, Fault> {
        let id = random_hex(32).map_err(host)?;
        let image = {
            let inner = self.lock();
            images::find(&inner.store.images, &spec.image).cloned()
        }
        .ok_or_else(|| {
            fault(
                ErrorCode::NotFound,
                format!("No such image: {}", spec.image),
            )
        })?;
        let mut spec = spec;
        let anonymous = self.name_anonymous(&image, &mut spec.request)?;
        binds::resolve(&mut spec.request, &spec.bind_must_exist)?;
        self.plan_for(&id, &image, &spec.request)?;
        let mut inner = self.lock();
        let name = pick_name(&inner, &id, spec.name)?;
        let record = ContainerRecord {
            id: id.clone(),
            name,
            image: spec.image,
            image_digest: image.digest,
            request: spec.request,
            sleep: spec.sleep,
            stack: spec.stack,
            auto_remove: spec.auto_remove,
            created_ms: now_ms(),
            phase: Phase::Created,
            asleep: false,
            exit_code: None,
            oom: false,
            error: String::new(),
            started_ms: None,
            finished_ms: None,
            restart_count: 0,
            user_stopped: false,
            ticket: None,
            bound: Vec::new(),
            anonymous_volumes: anonymous.clone(),
            docker: spec.docker,
            layer_files: Vec::new(),
        };
        // An acknowledged create survives a power cut, except a `--rm` one's (gone once it ran; its flush was 8 ms
        // of every `docker run --rm`).
        let durable = !record.auto_remove;
        inner
            .store
            .put_container(record.clone(), durable)
            .map_err(host)?;
        for name in &anonymous {
            if record.auto_remove {
                super::volumes::remember_brief(&mut inner, name);
                continue;
            }
            super::volumes::remember(&mut inner, name).map_err(host)?;
            if let Some(volume) = inner.store.volumes.get_mut(name) {
                volume.anonymous = true;
            }
        }
        for mount in &record.request.mounts {
            if let Mount::Volume {
                name: Some(name), ..
            } = mount
            {
                super::volumes::remember(&mut inner, name).map_err(host)?;
            }
        }
        self.emit_container(&mut inner, &record, "create");
        Ok(record)
    }

    /// `container.start`: wakes the VM if it sleeps, prepares the root, starts the process.
    ///
    /// # Errors
    /// `unchanged` if it runs already; `wake-failed`; the agent's fault for a process that could not be started,
    /// with Docker's exit code in it.
    pub fn start(self: &Arc<Self>, name: &str) -> Result<ContainerRecord, Fault> {
        let id = self.resolve(name)?;
        let lock = self.container_lock(&id);
        let _one = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.start_locked(&id, false)
    }

    /// `DOZE_CONTAINERS_STAGES=1`: every start's stages go to the log, not only a cold one's (measurements).
    fn begin_stages(&self) {
        if std::env::var_os("DOZE_CONTAINERS_STAGES").is_some() {
            let mut stages = self
                .stages
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if stages.is_empty() {
                stages.push(("start", Instant::now()));
            }
        }
    }

    /// The start itself, with the container's lock held. `by_policy` is a restart or a wake from sleep: the
    /// user's stop is then not forgotten by it.
    pub(crate) fn start_locked(
        self: &Arc<Self>,
        id: &str,
        by_policy: bool,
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
        let plan = self.plan_for(id, &image, &record.request)?;
        let health = plan.process.health.clone();
        // Counted before the wake, so the wake knows a start waits on it (its stages run on into the start's).
        self.lock().starting += 1;
        let agent = match self.agent() {
            Ok(agent) => agent,
            Err(fault) => {
                let mut inner = self.lock();
                inner.starting = inner.starting.saturating_sub(1);
                return Err(fault);
            }
        };
        self.refresh_clock(&agent);
        self.before_start();
        let started = self.networked(&agent, &record, &image, plan);
        {
            let mut inner = self.lock();
            inner.starting = inner.starting.saturating_sub(1);
        }
        match started {
            Ok((ticket, pid, embedded_dns)) => {
                let (record, generation) = self.record_started(id, &ticket, pid, by_policy)?;
                if let Some(runtime) = self.lock().runtime.get_mut(id) {
                    runtime.embedded_dns = embedded_dns;
                }
                self.after_started(&agent, &record, &ticket, generation, health)
            }
            Err(why) => {
                let mut inner = self.lock();
                let mut record = inner.store.containers.get(id).cloned().ok_or_else(gone)?;
                record.error.clone_from(&why.message);
                record.exit_code = Some(i32::from(why.exit_code.unwrap_or(125)));
                let _ = inner.store.put_container(record.clone(), false);
                self.changed.notify_all();
                drop(inner);
                // Whoever attached before the start is let go, as Docker lets them go; a `--rm` container that
                // never ran is removed, which is what its client waits for.
                self.hub(id).end();
                if record.auto_remove {
                    let _ = self.forget(&record);
                }
                self.schedule_vm_tick();
                Err(why)
            }
        }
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

    /// The network first (addresses, published ports bound on the Mac), then the process; whatever fails, the
    /// network is as it was.
    fn networked(
        self: &Arc<Self>,
        agent: &Arc<dyn Agent>,
        record: &ContainerRecord,
        image: &ImageRecord,
        plan: RunPlan,
    ) -> Result<(StreamTicket, u32, bool), Fault> {
        self.share_binds(agent, &record.request)?;
        let net = self.net_join(agent, record, &self.ports_of(record, image))?;
        let embedded_dns = net.dns.is_some();
        let opened = self.open_ports(&record.id, &record.name, &net.published);
        let launched = opened.and_then(|()| self.launch(agent, record, image, plan.with_net(net)));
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
        self.begin_health(id, generation, health);
        self.begin_service(id);
        let early = self.lock().early_exits.remove(&ticket.0);
        if let Some((code, oom)) = early {
            // On a thread of its own, as an exit from the agent is: this start holds the container's lock, and
            // an exit may need it (`--rm` removes the container). Taken here, it deadlocked (`dzc run --rm`,
            // 41 minutes, 14:21).
            let (engine, owner, ticket) = (Arc::clone(self), id.to_owned(), ticket.clone());
            let _ = std::thread::Builder::new()
                .name("exit".into())
                .stack_size(512 * 1024)
                .spawn(move || engine.exited(&owner, Some(&ticket), code, oom));
        }
        Ok(record.clone())
    }

    /// A process runs: the record says so, the VM is held, and the start is announced.
    fn record_started(
        &self,
        id: &str,
        ticket: &StreamTicket,
        pid: u32,
        by_policy: bool,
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
        record.ticket = Some(ticket.0.clone());
        if !by_policy {
            record.user_stopped = false;
        }
        let runtime = inner.runtime.entry(id.to_owned()).or_default();
        runtime.generation += 1;
        runtime.ticket = Some(ticket.clone());
        runtime.pid = pid;
        runtime.started = Some(Instant::now());
        let generation = runtime.generation;
        let _ = inner.vm.hold(now_ms());
        inner.touched = true;
        inner
            .store
            .put_container(record.clone(), false)
            .map_err(host)?;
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
        self.guest_volumes(agent, &record.request)?;
        self.stage("volumes ready");
        let generation = self.lock().runtime.get(id).map_or(0, |r| r.generation) + 1;
        let ticket = Self::ticket_for(id, generation);
        let op = Op::Start {
            container: id.clone(),
            plan: Some(Box::new(plan)),
            stdio: ticket.clone(),
        };
        match agent.call(op)? {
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

    /// Writes the timed wake's stages to the daemon's log, each with the milliseconds it took, and ends the timing.
    #[allow(clippy::print_stderr)] // WHY: the daemon's log is its standard error
    fn log_stages(&self) {
        let stages = std::mem::take(
            &mut *self
                .stages
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let mut line = String::new();
        for pair in stages.windows(2) {
            if let [(_, before), (name, at)] = pair {
                line.push_str(&format!(
                    "{name} {:.1} ms; ",
                    at.duration_since(*before).as_secs_f64() * 1000.0
                ));
            }
        }
        if !line.is_empty() {
            eprintln!("cold start stages: {line}");
        }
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
        let run = hub.expect();
        if let Some(runtime) = self.lock().runtime.get_mut(id) {
            runtime.run = run;
        }
        let (Ok(log), Ok(stream)) = (self.logs.of(id), agent.open_stream(ticket)) else {
            hub.end();
            return;
        };
        let _ = std::thread::Builder::new()
            .name("pump".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let _ = hub::pump(stream, tty, &log, &hub);
            });
    }
}
