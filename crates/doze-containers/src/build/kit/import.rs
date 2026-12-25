//! A finished build into the engine's store.
//!
//! The builder has pushed the image to a repository of the engine's registry of the build's own
//! (`doze-build/<id>`, tag `latest`). Its blobs are already in the engine's store, which the registry shares:
//! importing reads the manifest, converts the layers the engine does not have yet (`adopt_image`, as for a
//! `docker load`), records the image under the names the CLI asked for, and takes the
//! repository away again, so that what keeps the blobs from then on is the image, as for any other.

use std::io;
use std::path::Path;

use doze_containers_proto::{ErrorCode, Fault};
use doze_fs::fs::{Fs, read_file};
use doze_oci::Digest;
use doze_oci_registry::{Method, Registry, Request};

use super::PUSHED_REPOSITORY;
use super::solve::{Import, Made};
use crate::build::classic::INTERMEDIATE;
use crate::engine::{Engine, fault};

/// The repository in the engine's registry that one build pushes to, from the name the builder pushes as
/// (`127.0.0.1:PORT/doze-build/<id>:latest`).
fn repository(pushed: &str) -> Option<&str> {
    let (_, path) = pushed.split_once('/')?;
    path.strip_suffix(":latest")
        .filter(|name| is_a_builds(name))
}

/// Whether a repository is one that a build pushes to.
fn is_a_builds(name: &str) -> bool {
    let id = name
        .strip_prefix(PUSHED_REPOSITORY)
        .and_then(|rest| rest.strip_prefix('/'));
    id.is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
}

impl<F: Fs> Engine<F> {
    /// A connection the builder made to the engine's registry (its `127.0.0.1:`[`super::REGISTRY_PORT`]), served on a
    /// thread of its own with the builder's rules ([`super::registry::connection`]).
    pub(crate) fn serve_builder_registry(
        self: &std::sync::Arc<Self>,
        stdio: &doze_containers_proto::StreamTicket,
    ) {
        let Some(agent) = self.lock().agent.clone() else {
            return;
        };
        let engine = std::sync::Arc::clone(self);
        let stdio = stdio.clone();
        let _ = std::thread::Builder::new()
            .name("builder-registry".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                if let Ok(stream) = agent.open_stream(&stdio) {
                    let _ = super::registry::connection(&engine, stream);
                }
            });
    }

    /// Records the image a build pushed under its names: what Moby's exporter would have done.
    ///
    /// # Errors
    /// `not-found` when the builder pushed nothing there; a conversion's fault.
    pub fn builder_import(&self, import: &Import) -> Result<Made, Fault> {
        let missing = || fault(ErrorCode::NotFound, "the builder pushed no image");
        let repository = repository(&import.pushed).ok_or_else(missing)?;
        let head = Request::new(Method::Head, &format!("/v2/{repository}/manifests/latest")).header(
            "Accept",
            "application/vnd.oci.image.manifest.v1+json, application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.v2+json",
        );
        let answer = self.registry.handle(head);
        let digest: Digest = answer
            .header("Docker-Content-Digest")
            .and_then(|d| d.parse().ok())
            .ok_or_else(missing)?;
        let names = if import.names.is_empty() {
            vec![format!("{INTERMEDIATE}@{digest}")]
        } else {
            import.names.clone()
        };
        let mut made = None;
        let mut full = Vec::new();
        for name in &names {
            let record = self.adopt_image(name, &digest, "built")?;
            full.extend(
                record
                    .references
                    .iter()
                    .filter(|r| r.ends_with(name.as_str()))
                    .take(1)
                    .cloned(),
            );
            made = Some(record);
        }
        let record = made.ok_or_else(missing)?;
        self.forget_pushed(&import.pushed);
        Ok(Made {
            id: record.config.to_string(),
            names: if import.names.is_empty() {
                Vec::new()
            } else {
                full
            },
        })
    }

    /// Takes a build's repository away, with everything it links (an index holds more than the image taken from
    /// it), whether the build was imported or came to nothing. The blobs stay while an image names them.
    #[allow(clippy::print_stderr)] // WHY: the daemon's log says what the disk refused; the next engine tries again
    pub(crate) fn forget_pushed(&self, pushed: &str) {
        let gone = repository(pushed).map(|name| self.registry.remove_repository(name));
        if let Some(Err(why)) = gone {
            eprintln!("buildkit: {pushed} was not taken away: {why}");
        }
    }

    /// The repositories of builds that a killed engine never imported: no build outlives its engine, and what one
    /// pushed would be held for ever.
    pub(crate) fn forget_builds(fs: &F, store: &Path, registry: &Registry<F>) -> io::Result<()> {
        let repos = store.join("repos");
        for repo in fs.list_dir(&repos)? {
            let name = read_file(fs, &repos.join(&repo.name).join("name"))?.unwrap_or_default();
            let name = String::from_utf8(name).unwrap_or_default();
            if is_a_builds(&name) {
                registry
                    .remove_repository(&name)
                    .map_err(io::Error::other)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_builds_repository_is_its_own_and_nothing_else() {
        assert_eq!(
            repository("127.0.0.1:15000/doze-build/ab12:latest"),
            Some("doze-build/ab12")
        );
        assert_eq!(repository("127.0.0.1:15000/doze-build:latest"), None);
        assert_eq!(repository("127.0.0.1:15000/doze-build/../x:latest"), None);
        assert_eq!(repository("127.0.0.1:15000/library/alpine:latest"), None);
        assert_eq!(repository("127.0.0.1:15000/doze-build/ab12:v1"), None);
    }
}
