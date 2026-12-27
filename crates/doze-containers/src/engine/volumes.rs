//! Volumes and networks: what the engine keeps about them. A volume's bytes are on the VM's data disk, made by
//! the agent the first time a container that mounts it starts; its labels and options are here.

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

use doze_containers_proto::control::VolumeView;
use doze_containers_proto::guest::{Answer, Op};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;
use doze_runspec::{ContainerRequest, Mount};

use super::{Engine, Inner, fault, host};
use crate::agent::Agent;
use crate::state::{ContainerRecord, DockerEvent, NetworkRecord, Store, VolumeRecord, What};
use crate::util::{now_ms, random_hex};

/// The three networks every Docker engine has. They exist here in name.
pub(crate) fn default_networks<F: Fs>(store: &mut Store<F>) -> io::Result<()> {
    if !store.networks.is_empty() {
        return Ok(());
    }
    for (name, driver) in [("bridge", "bridge"), ("host", "host"), ("none", "null")] {
        let id = random_hex(32)?;
        store.networks.insert(
            name.to_owned(),
            NetworkRecord {
                name: name.to_owned(),
                id,
                driver: driver.to_owned(),
                created_ms: now_ms(),
            },
        );
    }
    store.save_networks()
}

/// Records a volume a container's request names, if it is not known yet; `anonymous`: one made for the
/// container, which goes with it when asked. Said here, before the one save: set afterwards it was in memory
/// only, and the next daemon read the volume as a named one that `rm -v` must keep.
pub(crate) fn remember<F: Fs>(inner: &mut Inner<F>, name: &str, anonymous: bool) -> io::Result<()> {
    if inner.store.volumes.contains_key(name) {
        return Ok(());
    }
    let record = VolumeRecord {
        name: name.to_owned(),
        labels: BTreeMap::new(),
        options: BTreeMap::new(),
        anonymous,
        created_ms: now_ms(),
        in_guest: false,
        ephemeral: false,
    };
    inner.store.volumes.insert(name.to_owned(), record);
    inner.store.save_volumes()
}

/// The label on an anonymous volume of a doze stack's container that says where the container mounts it: with the stack's
/// and the block's, what the stack finds its data by once the container is gone.
pub(crate) const PATH: &str = "dev.doze.path";

/// The labels the anonymous volume `name` of a container with this request has: whose it is, when a doze stack made the
/// container ([`stacks_own`]), so that no clean-up takes it; none for any other container, as under Docker.
fn owner<'a>(
    request: &'a ContainerRequest,
    name: &str,
) -> impl Iterator<Item = (&'static str, &'a str)> {
    let labelled = [labels::STACK, labels::BLOCK]
        .into_iter()
        .filter_map(|key| Some((key, request.labels.get(key)?.as_str())));
    let at = request.mounts.iter().find_map(|m| match m {
        Mount::Volume {
            name: Some(n),
            target,
            ..
        } if n == name => Some((PATH, target.as_str())),
        _ => None,
    });
    let owned = stacks_own(&request.labels);
    labelled.chain(at).filter(move |_| owned)
}

/// Gives the anonymous volumes of `record` their owner's labels, where they have none. Whether a volume changed that is
/// kept on disk.
pub(crate) fn own<F: Fs>(store: &mut Store<F>, record: &ContainerRecord) -> bool {
    let mut changed = false;
    for name in &record.anonymous_volumes {
        let Some(volume) = store.volumes.get_mut(name) else {
            continue;
        };
        for (key, value) in owner(&record.request, name) {
            if !volume.labels.contains_key(key) {
                volume.labels.insert(key.to_owned(), value.to_owned());
                changed |= !volume.ephemeral;
            }
        }
    }
    changed
}

/// At the start: the volumes made before they were given labels get them, while their containers are there to say whose
/// they are.
pub(crate) fn own_all<F: Fs>(store: &mut Store<F>) -> io::Result<()> {
    let records: Vec<ContainerRecord> = store
        .containers
        .values()
        .filter(|c| stacks_own(&c.request.labels) && !c.anonymous_volumes.is_empty())
        .cloned()
        .collect();
    let changed = records.iter().filter(|r| own(store, r)).count();
    if changed > 0 {
        store.save_volumes()?;
    }
    Ok(())
}

/// An anonymous volume of a `--rm` container: it goes with its container, so it is kept in memory only
/// ([`VolumeRecord::ephemeral`]).
pub(crate) fn remember_brief<F: Fs>(inner: &mut Inner<F>, name: &str) {
    let record = VolumeRecord {
        name: name.to_owned(),
        labels: BTreeMap::new(),
        options: BTreeMap::new(),
        anonymous: true,
        created_ms: now_ms(),
        in_guest: false,
        ephemeral: true,
    };
    inner.store.volumes.insert(name.to_owned(), record);
}

fn valid(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
        && name.len() > 1
        && name.len() <= 255
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

pub(super) use super::removing::users;

use doze_containers_proto::labels;
/// Whether a doze stack owns this container or volume ([`doze_containers_proto::labels::stacks_own`]). No clean-up
/// removes one (Docker's `container prune`, `volume prune`, `disk.reclaim`): the stack makes it once and keeps its
/// data in it, stopped or asleep (an app may remove a stack's stopped containers as leftovers).
/// Removing one by name still works.
pub(crate) use doze_containers_proto::labels::stacks_own;

impl<F: Fs> Engine<F> {
    /// `volume.create`. The VM is not woken: the directory is made in the guest at the first start that mounts
    /// it. Making one that exists answers the one that exists, as Docker does.
    ///
    /// # Errors
    /// `invalid` for a name Docker would refuse, in its words, and for driver options the engine does not honour.
    pub fn volume_create(
        &self,
        name: Option<String>,
        labels: BTreeMap<String, String>,
        options: BTreeMap<String, String>,
    ) -> Result<VolumeRecord, Fault> {
        let anonymous = name.is_none();
        let name = match name {
            Some(name) => name,
            None => random_hex(32).map_err(host)?,
        };
        if !valid(&name) {
            let message = format!(
                "create {name}: \"{name}\" includes invalid characters for a local volume name, only \"[a-zA-Z0-9][a-zA-Z0-9_.-]\" are allowed. If you intended to pass a host directory, use absolute path"
            );
            return Err(fault(ErrorCode::Invalid, message));
        }
        super::binds::check_options(&self.config, &options)?;
        if !options.is_empty() {
            self.folders_are_used()?;
        }
        let mut inner = self.none_removing(std::slice::from_ref(&name))?;
        if let Some(known) = inner.store.volumes.get(&name) {
            return Ok(known.clone());
        }
        let record = VolumeRecord {
            name: name.clone(),
            labels,
            options,
            anonymous,
            created_ms: now_ms(),
            in_guest: false,
            ephemeral: false,
        };
        inner.store.volumes.insert(name.clone(), record.clone());
        inner.store.save_volumes().map_err(host)?;
        let docker = DockerEvent {
            kind: "volume".into(),
            action: "create".into(),
            id: name,
            attributes: [("driver".to_owned(), "local".to_owned())].into(),
        };
        self.emit(&mut inner, What::Other, Some(docker));
        Ok(record)
    }

    /// Every volume, with who mounts it. From stored state.
    #[must_use]
    pub fn volumes(&self) -> Vec<(VolumeRecord, Vec<String>)> {
        let inner = self.lock();
        inner
            .store
            .volumes
            .values()
            .map(|v| (v.clone(), users(&inner, &v.name)))
            .collect()
    }

    /// A volume as the control protocol shows it.
    #[must_use]
    pub fn volume_view(record: &VolumeRecord, used_by: Vec<String>) -> VolumeView {
        VolumeView {
            name: record.name.clone(),
            bytes: 0,
            used_by,
            anonymous: record.anonymous,
            labels: record.labels.clone(),
        }
    }

    /// `volume.remove`. If the volume has been made in the guest the VM is needed, and is woken.
    ///
    /// # Errors
    /// `not-found`; `conflict` while a container (running or not) mounts it, in Docker's words.
    pub fn volume_remove(self: &Arc<Self>, name: &str) -> Result<(), Fault> {
        let (record, _marked) = {
            let mut inner = self.lock();
            let record =
                inner.store.volumes.get(name).cloned().ok_or_else(|| {
                    fault(ErrorCode::NotFound, format!("get {name}: no such volume"))
                })?;
            let users = users(&inner, name);
            if !users.is_empty() {
                return Err(fault(
                    ErrorCode::Conflict,
                    format!("remove {name}: volume is in use - [{}]", users.join(", ")),
                ));
            }
            // From here a create that names it waits: it would be given a volume that goes a moment later.
            let marked = self.mark_removing(&mut inner, &[name.to_owned()], None);
            if marked.names.is_empty() {
                // Dropped with nothing marked: it takes no lock.
                return Err(fault(
                    ErrorCode::Conflict,
                    format!("remove {name}: the volume is being removed already"),
                ));
            }
            (record, marked)
        };
        // A disk that has gone has nothing of it: how a person starts afresh after losing one.
        if record.in_guest && self.vmm.missing_disk()?.is_none() {
            // Held for the request: a volume no container mounts keeps no VM up by itself.
            self.because(format!("volume rm {name}"));
            let hold = self.hold_vm()?;
            match hold.agent().call(Op::VolumeRemove {
                name: name.to_owned(),
            }) {
                Ok(_) => {}
                Err(f) if f.code == ErrorCode::NotFound => {}
                Err(f) => return Err(f),
            }
        }
        let mut inner = self.lock();
        Self::guest_has(&mut inner, name, false);
        inner.store.volumes.remove(name);
        inner.store.save_volumes().map_err(host)?;
        inner.store.volume_gone(name);
        self.need_over(&mut inner, super::needs::VOLUME_ELSEWHERE, name);
        let docker = DockerEvent {
            kind: "volume".into(),
            action: "destroy".into(),
            id: name.to_owned(),
            attributes: [("driver".to_owned(), "local".to_owned())].into(),
        };
        self.emit(&mut inner, What::Other, Some(docker));
        Ok(())
    }

    /// `volumes/prune`: removes the volumes no container mounts; `all` takes named ones too, as Docker's
    /// `--all` does, and `chosen` says, from their labels, which the client's filters take. Answers the names
    /// removed.
    ///
    /// # Errors
    /// What removing one refuses.
    pub fn volume_prune(
        self: &Arc<Self>,
        all: bool,
        chosen: &dyn Fn(&std::collections::BTreeMap<String, String>) -> bool,
    ) -> Result<Vec<String>, Fault> {
        let unused: Vec<String> = {
            let inner = self.lock();
            inner
                .store
                .volumes
                .values()
                .filter(|v| (all || v.anonymous) && users(&inner, &v.name).is_empty())
                .filter(|v| !crate::build::kit::is_managed(&v.labels) && chosen(&v.labels))
                .filter(|v| !stacks_own(&v.labels))
                .map(|v| v.name.clone())
                .collect()
        };
        self.remove_unused(unused)
    }

    /// Removes each of these volumes that is still there and still unused; what went, or came into use, since they were
    /// listed is passed over. Answers those removed.
    ///
    /// # Errors
    /// What removing one refuses for any other reason.
    pub(crate) fn remove_unused(
        self: &Arc<Self>,
        mut names: Vec<String>,
    ) -> Result<Vec<String>, Fault> {
        if let Some(aside) = self
            .lock()
            .store
            .aside
            .first()
            .filter(|_| !names.is_empty())
        {
            return Err(fault(
                ErrorCode::Conflict,
                format!(
                    "no volume was removed: the record of the container {} is damaged or gone, so which volumes it uses is not \
                     known. Remove volumes by name, or remove that container first (docker rm {})",
                    aside.id,
                    aside.id.get(..12).unwrap_or(&aside.id)
                ),
            ));
        }
        let mut why = None;
        names.retain(|name| {
            why.is_none()
                && match self.volume_remove(name) {
                    Ok(()) => true,
                    Err(f) if matches!(f.code, ErrorCode::Conflict | ErrorCode::NotFound) => false,
                    Err(f) => {
                        why = Some(f);
                        false
                    }
                }
        });
        why.map_or(Ok(names), Err)
    }

    /// Before a start: every named volume the request mounts exists in the guest.
    pub(crate) fn guest_volumes(
        &self,
        agent: &Arc<dyn Agent>,
        request: &ContainerRequest,
    ) -> Result<(), Fault> {
        for mount in &request.mounts {
            let Mount::Volume {
                name: Some(name), ..
            } = mount
            else {
                continue;
            };
            let (known, anonymous) = self
                .lock()
                .store
                .volumes
                .get(name)
                .map_or((false, false), |v| (v.in_guest, v.anonymous));
            if known && self.volume_is_there(agent, name)? {
                continue;
            }
            match agent.call(Op::VolumeCreate {
                name: name.clone(),
                uid: 0,
                gid: 0,
                mode: 0o755,
                anonymous,
            }) {
                Ok(_) => {}
                Err(f) if f.code == ErrorCode::Unchanged => {}
                Err(f) => return Err(f),
            }
            let mut inner = self.lock();
            Self::guest_has(&mut inner, name, true);
            remember(&mut inner, name, anonymous).map_err(host)?;
            let ephemeral = inner.store.volumes.get_mut(name).is_some_and(|volume| {
                volume.in_guest = true;
                volume.ephemeral
            });
            if !ephemeral {
                inner.store.save_volumes().map_err(host)?;
            }
        }
        Ok(())
    }

    /// What the guest's data disk holds, when the VM is awake to say (asleep, the last sizes are kept): asked by
    /// `disk.usage`, `volume.list` and a clean-up while it is awake, and once more before it sleeps. It was
    /// measured only for `docker system df`, and `dzc clean` asked to remove "1 volume, 0 B" that held 20 MB.
    pub fn refresh_disk(&self) {
        let Some(agent) = self.lock().agent.clone() else {
            return;
        };
        self.measure_volumes(agent.as_ref());
    }

    /// Asks `agent` what each volume holds, and keeps it.
    pub(crate) fn measure_volumes(&self, agent: &dyn crate::agent::Agent) {
        if let Ok(Answer::Volumes { volumes, .. }) = agent.call(Op::VolumeList { sizes: true }) {
            let mut inner = self.lock();
            let of_engine = |name: &String| {
                let volume = inner.store.volumes.get(name);
                volume.is_some_and(|v| crate::build::kit::is_managed(&v.labels))
            };
            let bytes_of = |engines: bool| -> u64 {
                let those = volumes.iter().filter(|v| of_engine(&v.name) == engines);
                those.filter_map(|v| v.bytes).sum()
            };
            let (theirs, engines) = (bytes_of(false), bytes_of(true));
            inner.volumes_bytes = theirs;
            inner.build_cache_bytes = engines;
            inner.volume_sizes = volumes
                .iter()
                .filter_map(|v| Some((v.name.clone(), v.bytes?)))
                .collect();
            // A measure is a change of the stock like any other: told if it moved.
            self.retell(&mut inner);
        }
    }

    /// Each volume's size as the agent last measured it.
    #[must_use]
    pub fn volume_sizes(&self) -> std::collections::HashMap<String, u64> {
        self.lock().volume_sizes.clone()
    }

    /// Every network, in name.
    #[must_use]
    pub fn networks(&self) -> Vec<NetworkRecord> {
        self.lock().store.networks.values().cloned().collect()
    }
}
