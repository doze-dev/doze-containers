//! A container's files as a person browses them (the app's Files tab): `container.files` and `container.read`. The
//! agent reads the container's root (running, asleep or exited alike, without starting it); the VM is woken for it
//! only when the request says `wake`, and while it is not awake the request is refused in words that say so
//! ([`ASLEEP`]), so that looking at a page never wakes anything.

use std::sync::Arc;

use doze_containers_proto::files::{ASLEEP, DirListing, FileChunk, ListDir, ReadFile};
use doze_containers_proto::guest::{Answer, Op};
use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::Fs;

use super::files::{as_given, unexpected};
use super::vm::VmHold;
use super::{Engine, fault};

impl<F: Fs> Engine<F> {
    /// The agent, held, with a root for `id`: woken for it only with `wake`.
    fn browse_agent(
        self: &Arc<Self>,
        name: &str,
        id: &str,
        wake: bool,
    ) -> Result<VmHold<F>, Fault> {
        let hold = if wake {
            self.because(format!("files of {}", id.get(..12).unwrap_or(id)));
            self.hold_vm()?
        } else {
            self.hold_awake_vm().ok_or_else(|| {
                fault(
                    ErrorCode::Conflict,
                    format!("{ASLEEP}: wake it to browse the files of {name}"),
                )
            })?
        };
        self.root_ready(hold, id)
    }

    /// The entries of a directory of a container.
    ///
    /// # Errors
    /// `conflict` ([`ASLEEP`]) while the VM sleeps and `wake` is not asked; the agent's refusal, in the
    /// container's name as given.
    pub fn browse_dir(
        self: &Arc<Self>,
        name: &str,
        path: &str,
        most: Option<u32>,
        wake: bool,
    ) -> Result<DirListing, Fault> {
        let id = self.resolve(name)?;
        let hold = self.browse_agent(name, &id, wake)?;
        let op = Op::ListDir(ListDir {
            container: id.clone(),
            path: path.to_owned(),
            most,
        });
        match hold.agent().call(op).map_err(as_given(name, &id))? {
            Answer::Files(listing) => Ok(listing),
            other => Err(unexpected("list-dir", &other)),
        }
    }

    /// Part of a regular file of a container.
    ///
    /// # Errors
    /// As [`Engine::browse_dir`].
    pub fn browse_read(
        self: &Arc<Self>,
        name: &str,
        path: &str,
        (offset, length): (u64, u32),
        wake: bool,
    ) -> Result<FileChunk, Fault> {
        let id = self.resolve(name)?;
        let hold = self.browse_agent(name, &id, wake)?;
        let op = Op::ReadFile(ReadFile {
            container: id.clone(),
            path: path.to_owned(),
            offset,
            length,
        });
        match hold.agent().call(op).map_err(as_given(name, &id))? {
            Answer::Chunk(chunk) => Ok(chunk),
            other => Err(unexpected("read-file", &other)),
        }
    }
}
