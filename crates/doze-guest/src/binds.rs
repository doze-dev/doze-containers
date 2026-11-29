//! Bind mounts from the host: which directories of the host the VM can see, and where a host path is in them.
//!
//! In the VM a plan's bind source (`MountSource::HostPath`) is a path of the Mac, which the guest cannot open.
//! The engine attaches directories of the host to the VM as virtio-fs devices and tells the agent of each
//! (`share-add`); [`Shares::locate`] then finds a host path in the share that holds it, as a directory of the
//! agent's and a path beneath it. A path in no share is refused by name: nothing of the guest's own file
//! system can be bound by naming a host path.
//!
//! The engine's own socket is the one host path that is not a file to share: [`HostBind::Socket`].

use std::collections::BTreeMap;

use doze_containers_proto::guest::ShareSpec;
use doze_containers_proto::{ErrorCode, Fault};
use serde::{Deserialize, Serialize};

use crate::ids::inside;

/// The name of the file the agent makes and removes at once in the top directory of a share, to tell
/// watchers in containers that something in that directory went away (a `file-events` path that is gone).
/// Everywhere else it sets the directory's modification time to what it is, which the host does not allow on
/// the directory it shares. The engine's own watcher must pass over paths that end in this name.
pub const EVENT_FILE: &str = ".doze-file-event";

/// Where a bind mount's host source is, for the child that makes the mount.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostBind {
    /// In a share.
    Shared {
        /// The share's directory: as the agent decides it, relative to where it mounts shares (`tag` or
        /// `tag/name`); as the child gets it, a path of the agent's view.
        root: String,
        /// The path beneath the share's directory; empty for the directory itself.
        relative: String,
        /// The path on the host, for messages.
        host: String,
    },
    /// The engine's socket.
    Socket {
        /// As the agent decides it, the socket's path on the host; as the child gets it, the path of the
        /// agent's listening socket that stands for it.
        path: String,
    },
}

/// The host binds of one plan, by the mount's destination in the container.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HostBinds {
    /// Each host bind that is not simply a path of the agent's own view.
    #[serde(default)]
    pub binds: BTreeMap<String, HostBind>,
}

/// The shares the agent has been told of, by their directory on the host.
#[derive(Debug, Clone, Default)]
pub struct Shares {
    by_path: BTreeMap<String, ShareSpec>,
}

fn invalid(message: impl Into<String>) -> Fault {
    Fault::new(ErrorCode::Invalid, message)
}

/// A device tag or a directory's name inside a device: one path component of the agent's, so letters,
/// digits, `_`, `.` and `-` after a letter or digit, and no more than `most` bytes.
fn component(what: &str, text: &str, most: usize) -> Result<(), Fault> {
    let word = |b: u8| b.is_ascii_alphanumeric();
    let fine = match text.as_bytes() {
        [first, rest @ ..] => {
            text.len() <= most
                && word(*first)
                && rest
                    .iter()
                    .all(|b| word(*b) || matches!(b, b'_' | b'.' | b'-'))
        }
        [] => false,
    };
    if fine {
        Ok(())
    } else {
        Err(invalid(format!(
            "{text:?} is not a share's {what} (1 to {most} of [a-zA-Z0-9_.-])"
        )))
    }
}

/// A host path as the table keeps it: absolute, with no `.`, `..` or doubled slash.
fn host_path(path: &str) -> Result<String, Fault> {
    Ok(format!("/{}", inside(path)?))
}

/// The share's directory relative to where the agent mounts shares.
#[must_use]
pub fn share_root(spec: &ShareSpec) -> String {
    match &spec.name {
        Some(name) => format!("{}/{name}", spec.tag),
        None => spec.tag.clone(),
    }
}

impl Shares {
    /// Adds a share. Says whether it was new (`false`: the very same share is held already).
    ///
    /// # Errors
    /// A tag or name that is not one path component; a host path that is not absolute and clean; a host
    /// path held with another device or name; a device and name that already show another host path.
    pub fn add(&mut self, spec: &ShareSpec) -> Result<bool, Fault> {
        // A virtio-fs tag is at most 36 bytes with its NUL.
        component("tag", &spec.tag, 35)?;
        if let Some(name) = &spec.name {
            component("name", name, 255)?;
        }
        let path = host_path(&spec.host_path)?;
        let spec = ShareSpec {
            host_path: path.clone(),
            ..spec.clone()
        };
        if let Some(held) = self.by_path.get(&path) {
            if *held == spec {
                return Ok(false);
            }
            if share_root(held) != share_root(&spec) {
                let text = format!("{path} is already shared as {}", share_root(held));
                return Err(Fault::new(ErrorCode::Conflict, text));
            }
        }
        let root = share_root(&spec);
        let clash = |other: &&ShareSpec| {
            other.host_path != path
                && (share_root(other) == root
                    || (other.tag == spec.tag && other.name.is_none() != spec.name.is_none()))
        };
        if let Some(other) = self.by_path.values().find(clash) {
            let text = format!("the share {root} already shows {}", other.host_path);
            return Err(Fault::new(ErrorCode::Conflict, text));
        }
        self.by_path.insert(path, spec);
        Ok(true)
    }

    /// The share added for exactly this host path.
    #[must_use]
    pub fn get(&self, path: &str) -> Option<&ShareSpec> {
        self.by_path.get(&host_path(path).ok()?)
    }

    /// Forgets the share added for exactly this host path.
    pub fn remove(&mut self, path: &str) -> Option<ShareSpec> {
        self.by_path.remove(&host_path(path).ok()?)
    }

    /// Every share, by host path.
    pub fn iter(&self) -> impl Iterator<Item = &ShareSpec> {
        self.by_path.values()
    }

    /// Whether there is none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_path.is_empty()
    }

    /// The share that holds a host path, and the path beneath the share's directory (empty for the directory
    /// itself). Of two shares that hold it, the deeper one. `None` when no share does, or the path is not
    /// absolute and clean.
    #[must_use]
    pub fn locate(&self, path: &str) -> Option<(&ShareSpec, String)> {
        let path = host_path(path).ok()?;
        let mut best: Option<(&ShareSpec, String)> = None;
        for spec in self.by_path.values() {
            let Some(relative) = beneath(&spec.host_path, &path) else {
                continue;
            };
            let deeper = best
                .as_ref()
                .is_none_or(|(held, _)| held.host_path.len() < spec.host_path.len());
            if deeper {
                best = Some((spec, relative.to_owned()));
            }
        }
        best
    }

    /// The fault for a bind source that no share holds.
    #[must_use]
    pub fn outside(&self, path: &str) -> Fault {
        let shared: Vec<&str> = self.by_path.keys().map(String::as_str).collect();
        let shared = if shared.is_empty() {
            "nothing is shared".to_owned()
        } else {
            // A long list helps nobody: the first few, and how many more.
            let more = shared.len().saturating_sub(4);
            let first: Vec<&str> = shared.into_iter().take(4).collect();
            let more = if more == 0 {
                String::new()
            } else {
                format!(" and {more} more")
            };
            format!("shared: {}{more}", first.join(", "))
        };
        let text = format!(
            "invalid mount config for type \"bind\": bind source path {path} is not in a directory the host shares with the VM ({shared})"
        );
        invalid(text).with_exit_code(125)
    }
}

/// `path` relative to `directory` if it is the directory or under it, by whole components.
fn beneath<'a>(directory: &str, path: &'a str) -> Option<&'a str> {
    if directory == "/" {
        return path.strip_prefix('/');
    }
    let rest = path.strip_prefix(directory)?;
    if rest.is_empty() {
        Some(rest)
    } else {
        rest.strip_prefix('/')
    }
}

#[cfg(test)]
#[path = "binds_tests.rs"]
mod tests;
