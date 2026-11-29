//! The requests about volumes, and `list`: the parts of the agent's rules that are not a container's life.

use doze_containers_proto::guest::{Answer, ContainerState, Listing, Op, ProcessListing};
use doze_containers_proto::{ErrorCode, Fault};

use super::{Agent, DONE, Phase, fault};
use crate::ids::check_volume_name;
use crate::runtime::Runtime;

impl<R: Runtime> Agent<R> {
    /// The four volume requests.
    pub(super) fn volume_op(&mut self, op: Op) -> Result<Answer, Fault> {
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
    pub(super) fn list(&mut self) -> Vec<Listing> {
        let mut all = Vec::with_capacity(self.containers.len());
        for (container, phase) in &self.containers {
            let state = match phase {
                Phase::Prepared => ContainerState::Prepared,
                Phase::Running { frozen: true, .. } => ContainerState::Paused,
                Phase::Running { .. } => ContainerState::Running,
                Phase::Exited => ContainerState::Exited,
            };
            let mut processes = Vec::new();
            for (pid, process) in self
                .processes
                .iter()
                .filter(|(_, p)| p.container == *container)
            {
                let (buffered_bytes, dropped_bytes) = self.runtime.stream(&process.ticket);
                processes.push(ProcessListing {
                    stdio: process.ticket.clone(),
                    pid: *pid,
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
