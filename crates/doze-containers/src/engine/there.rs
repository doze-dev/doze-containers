//! Whether what the records say is on the guest's disk is there. A disk or a volume that has gone is never made again in
//! silence: a database that starts on an empty one makes itself anew, and all looks well.

use std::collections::BTreeSet;
use std::sync::Arc;

use doze_containers_proto::guest::{Answer, Op};
use doze_containers_proto::labels::is_managed;
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;

use super::{Engine, Inner, fault};
use crate::agent::Agent;

/// Something the records say was put on the guest's disk, in words; none, and a new disk loses nothing. The engine's own
/// (the builder's cache) does not count: it is made again by the next build.
fn put_there<F: Fs>(inner: &Inner<F>) -> Option<String> {
    let mut volumes = inner.store.volumes.values();
    let mut containers = inner.store.containers.values();
    volumes
        .find(|v| v.in_guest && !is_managed(&v.labels))
        .map(|v| format!("the volume {}", v.name))
        .or_else(|| {
            containers
                .find(|c| c.started_ms.is_some() && !is_managed(&c.request.labels))
                .map(|c| format!("the files of the container {}", c.name))
        })
}

impl<F: Fs> Engine<F> {
    /// Before a boot: the data disk is there, or nothing was ever put on one.
    ///
    /// # Errors
    /// `wake-failed` for a disk that has gone with data on it, naming the file and what to do.
    pub(super) fn disk_is_there(&self) -> Result<(), Fault> {
        let Some(disk) = self.vmm.missing_disk()? else {
            return Ok(());
        };
        let Some(what) = put_there(&self.lock()) else {
            return Ok(());
        };
        let mut why = fault(
            ErrorCode::WakeFailed,
            format!(
                "the engine's disk is missing: {}. It held {what}, so no empty one is made in its place",
                disk.display()
            ),
        );
        why.hint = Some(
            "put the file back where it was (from a backup, or from where it was moved), and start again. If it is gone \
             for good, remove the containers and volumes that were on it (docker rm, docker volume rm)"
                .to_owned(),
        );
        Err(why)
    }

    /// Before a start: whether the volume `name`, which the guest was told to make once, is there. The guest is asked for
    /// its volumes once a boot, and again before one is said to have gone: what it answered before may be older than the
    /// volume. `false` for one of the engine's own (the builder's cache), which is made again.
    ///
    /// # Errors
    /// `host` for a volume that has gone, by name and with what to do; the guest's own, when it cannot say.
    pub(super) fn volume_is_there(
        &self,
        agent: &Arc<dyn Agent>,
        name: &str,
    ) -> Result<bool, Fault> {
        let known = self.lock().guest_volumes.clone();
        if known.is_some_and(|names| names.contains(name)) {
            return Ok(true);
        }
        let volumes = match agent.call(Op::VolumeList { sizes: false })? {
            Answer::Volumes { volumes, .. } => volumes,
            other => {
                return Err(fault(
                    ErrorCode::Protocol,
                    format!("`volume.list` answered {other:?}"),
                ));
            }
        };
        let names: BTreeSet<String> = volumes.into_iter().map(|v| v.name).collect();
        let there = names.contains(name);
        let own = {
            let mut inner = self.lock();
            inner.guest_volumes = Some(Arc::new(names));
            let record = inner.store.volumes.get(name);
            record.is_some_and(|v| is_managed(&v.labels))
        };
        if there || own {
            return Ok(there);
        }
        let mut why = fault(
            ErrorCode::Host,
            format!(
                "the volume {name} was on the engine's disk and is not there now: nothing is started on an empty one in its place"
            ),
        );
        why.hint = Some(format!(
            "if the engine's disk was replaced, stop the engine and put the one with the data back. To start with an \
             empty volume, remove this one first: the containers that mount it, then docker volume rm {name}"
        ));
        Err(why)
    }

    /// The guest made a volume, or removed it: what [`Engine::volume_is_there`] knows follows.
    pub(super) fn guest_has(inner: &mut Inner<F>, name: &str, has: bool) {
        if let Some(names) = &mut inner.guest_volumes {
            let names = Arc::make_mut(names);
            if has {
                names.insert(name.to_owned());
            } else {
                names.remove(name);
            }
        }
    }
}
