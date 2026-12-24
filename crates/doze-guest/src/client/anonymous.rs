//! Anonymous volumes, as the engine provides them.
//!
//! The agent does not name volumes. A plan from `doze-runspec` says `name: None` for a volume nobody named
//! (`docker run -v /data`, an image's `VOLUME`); the engine draws a name for it (64 hex digits, as Docker
//! does), makes the volume with `volume-create` and `"anonymous": true`, and writes the name into the plan it
//! sends. It keeps the name with the container, so that the container gets the same volume at every start and
//! so that it can name the volume in the `release` of a `docker rm -v`. This client does exactly that for
//! every `start` that goes through [`Client::call`], which is all a test needs to say nothing about it.

use std::io::Read as _;

use doze_containers_proto::guest::Op;
use doze_containers_proto::{ErrorCode, Fault};
use doze_runspec::MountSource;

use super::Client;

/// A name as Docker draws one for an anonymous volume: 32 random bytes in hex.
fn random_name() -> Result<String, Fault> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(|e| Fault::new(ErrorCode::Host, format!("reading /dev/urandom: {e}")))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

impl Client {
    /// A `start` with every volume of its plan named: the ones without a name are given the name this client
    /// drew for that container and path before, or a new one, whose volume is made first. Any other request
    /// is returned as it is.
    pub(super) fn with_named_volumes(&mut self, op: Op) -> Result<Op, Fault> {
        let Op::Start {
            container,
            plan: Some(mut plan),
            stop_signal: 15,
            stop_secs: 10,
            stdio,
        } = op
        else {
            return Ok(op);
        };
        for mount in &mut plan.mounts.mounts {
            let MountSource::Volume { name, .. } = &mut mount.source else {
                continue;
            };
            if name.is_some() {
                continue;
            }
            let known = self
                .anonymous
                .get(&container)
                .and_then(|volumes| volumes.get(&mount.destination))
                .cloned();
            *name = match known {
                Some(known) => Some(known),
                None => self.make_anonymous(&container, &mount.destination)?,
            };
        }
        Ok(Op::Start {
            container,
            plan: Some(plan),
            stop_signal: 15,
            stop_secs: 10,
            stdio,
        })
    }

    /// Makes a new anonymous volume for a container's path. `None` from an agent that has no data disk and so
    /// no volumes: it makes a directory for a volume without a name.
    fn make_anonymous(
        &mut self,
        container: &str,
        destination: &str,
    ) -> Result<Option<String>, Fault> {
        let name = random_name()?;
        let create = Op::VolumeCreate {
            name: name.clone(),
            uid: 0,
            gid: 0,
            mode: 0o755,
            anonymous: true,
        };
        match self.call_as_it_is(create) {
            Ok(_) => {}
            Err(fault) if fault.code == ErrorCode::Unsupported => return Ok(None),
            Err(fault) => return Err(fault),
        }
        self.anonymous
            .entry(container.to_owned())
            .or_default()
            .insert(destination.to_owned(), name.clone());
        Ok(Some(name))
    }

    /// The anonymous volumes this client made for a container, in the order of their paths: what the engine
    /// names in the `release` of a `docker rm -v`.
    #[must_use]
    pub fn anonymous_volumes(&self, container: &str) -> Vec<String> {
        let volumes = self.anonymous.get(container);
        volumes.map_or_else(Vec::new, |volumes| volumes.values().cloned().collect())
    }

    /// Forgets the anonymous volumes of a container, as the engine does when the container is removed (this
    /// client does at every `release` that is answered `done`): a new container of the same id gets new ones.
    pub fn forget_anonymous_volumes(&mut self, container: &str) {
        self.anonymous.remove(container);
    }
}
