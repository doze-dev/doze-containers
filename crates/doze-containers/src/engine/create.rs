//! Making a container: its name, its anonymous volumes, its plan checked, its record stored.

use std::sync::Arc;

use doze_containers_proto::control::Sleep;
use doze_containers_proto::labels::SLEEP as SLEEP_LABEL;
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_oci::ImageConfig;
use doze_runspec::{ContainerRequest, Facts, Host, Mount, RunPlan};

use super::{CreateSpec, Engine, Inner, binds, fault, host};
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
        Some(by) => Err(name_taken(
            &name,
            &by,
            &format!("dzc rm {name}, or take another --name"),
        )),
    }
}

/// The name belongs to another container: Docker's words, and what to do.
pub(super) fn name_taken(name: &str, by: &str, instead: &str) -> Fault {
    let mut taken = fault(
        ErrorCode::Conflict,
        format!(
            "Conflict. The container name \"/{name}\" is already in use by container \"{by}\". You have to remove (or rename) that container to be able to reuse that name."
        ),
    );
    taken.hint = Some(instead.to_owned());
    taken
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
            cpus: self.vm_size().cpus,
            resolv_conf: b"",
            passwd_group: None,
        };
        let gateway = self
            .config
            .hosted
            .then(|| super::hosted::host_gateway(&self.lock().store.net.state))
            .flatten();
        let request = &super::hostnet::without_gateway(request, gateway);
        let plan = RunPlan::new(&config, request, &host, facts).map_err(|e| refused(&e))?;
        Ok(match self.root_to_trust(&request.labels) {
            Some(root) => plan.trusting(&root),
            None => plan,
        })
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
    pub fn create(self: &Arc<Self>, mut spec: CreateSpec) -> Result<ContainerRecord, Fault> {
        let id = random_hex(32).map_err(host)?;
        let missing = || {
            fault(
                ErrorCode::NotFound,
                format!("No such image: {}", spec.image),
            )
        };
        let image = images::find(&self.lock().store.images, &spec.image).cloned();
        let image = image.ok_or_else(missing)?;
        spec.sleep = labelled_sleep(spec.sleep, &spec.request)?;
        let anonymous = self.name_anonymous(&image, &mut spec.request)?;
        binds::resolve(&self.config, &mut spec.request, &spec.bind_must_exist)?;
        let proxy_env = self.proxy_names(&image, &spec.request);
        let plan = self.plan_for(&id, &image, &spec.request)?;
        super::ready::named(&spec.request, None, plan.process.health.is_some())?;
        let volumes: Vec<String> = super::removing::named(&spec.request).cloned().collect();
        let mut inner = self.none_removing(&volumes)?;
        // Removed since it was looked up: nothing kept it for a container that was not there yet.
        if !inner.store.images.iter().any(|i| i.digest == image.digest) {
            return Err(missing());
        }
        let name = pick_name(&inner, &id, spec.name)?;
        let record = ContainerRecord {
            id: id.clone(),
            ready: None,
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
            anonymous_volumes: anonymous,
            proxy_env,
            docker: spec.docker,
            layer_files: Vec::new(),
            slept_ms: None,
            last_memory_bytes: None,
            wakes: 0,
            last_wake: None,
            stopped_by: Default::default(),
            killed_after_secs: None,
        };
        // An acknowledged create survives a power cut, except a `--rm` one's (gone once it ran; its flush was 8 ms
        // of every `docker run --rm`).
        let durable = !record.auto_remove;
        inner
            .store
            .put_container(record.clone(), durable)
            .map_err(host)?;
        remember_volumes(&mut inner, &record)?;
        self.emit_container(&mut inner, &record, "create");
        Ok(record)
    }
}

/// The volumes `record` uses, kept: its anonymous ones marked as such, or as gone with it for a `--rm` container.
fn remember_volumes<F: Fs>(inner: &mut Inner<F>, record: &ContainerRecord) -> Result<(), Fault> {
    for name in &record.anonymous_volumes {
        if record.auto_remove {
            super::volumes::remember_brief(inner, name);
            continue;
        }
        super::volumes::remember(inner, name, true).map_err(host)?;
    }
    for mount in &record.request.mounts {
        if let Mount::Volume {
            name: Some(name), ..
        } = mount
        {
            super::volumes::remember(inner, name, false).map_err(host)?;
        }
    }
    if super::volumes::own(&mut inner.store, record) {
        inner.store.save_volumes().map_err(host)?;
    }
    Ok(())
}

/// The rule `asked` for or, when that leaves it to the engine, the one the container's label gives: seconds of
/// idleness, or `never`. Read here, so a Docker client's create and doze's own say the same with the same label.
fn labelled_sleep(asked: Sleep, request: &ContainerRequest) -> Result<Sleep, Fault> {
    let (Sleep::Default, Some(said)) = (asked, request.labels.get(SLEEP_LABEL)) else {
        return Ok(asked);
    };
    if said == "never" {
        return Ok(Sleep::Never);
    }
    said.parse().map(Sleep::After).map_err(|_| {
        fault(
            ErrorCode::Invalid,
            format!("the label {SLEEP_LABEL} is seconds or `never`"),
        )
    })
}
