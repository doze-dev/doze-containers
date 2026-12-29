//! The fake VM's bind device and the fake agent's table of shares, as the real ones behave.
//!
//! The helper's `binds` op replaces the device's WHOLE set: a directory left out of a set is gone from the guest,
//! and a bind made from it is dead for good (bringing it back does not revive it). A fake that added and removed
//! one directory at a time hid exactly that from the engine's tests once.
//!
//! And the device shows the folder that was there when it was first told of a name, whatever takes its place on
//! the disk: the fake that went by paths alone hid a `git switch` from them.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use doze_containers_proto::guest::{Answer, ShareListing, ShareSpec};
use doze_containers_proto::{ErrorCode, Fault};
use doze_runspec::{MountSource, RunPlan};

#[derive(Default)]
pub struct Shares {
    /// What the bind device shows: a name for each host directory. Replaced whole by each `binds` op.
    pub device: BTreeMap<String, String>,
    /// The folder each name of the device shows, by its inode.
    opened: BTreeMap<String, Option<u64>>,
    /// How many times the device's set was replaced.
    pub sets: u32,
    /// The agent's table: each share it was told of, by host directory.
    pub told: BTreeMap<String, ShareSpec>,
    /// Directories the agent was told of that a later set left out: every bind made from one is dead.
    pub lost: BTreeSet<String>,
    /// The shares each container's last start binds from.
    used: BTreeMap<String, BTreeSet<String>>,
    /// An agent from before 0.1.11: a directory keeps the name it was given, and a container that has ended still
    /// holds its shares.
    pub old_agent: bool,
    /// A helper from before 0.1.13: it hands macOS the set as it is, and says yes whatever macOS makes of it.
    pub old_helper: bool,
}

fn inode(path: &str) -> Option<u64> {
    std::fs::metadata(path).ok().map(|m| m.ino())
}

impl Shares {
    /// The helper's `binds` op. macOS refuses the whole set for one path that leads to no folder it may read, and says
    /// nothing. The helper gives it another path for one it shows already.
    pub fn set(
        &mut self,
        dirs: &BTreeMap<String, String>,
        gone: &BTreeSet<String>,
    ) -> Result<bool, Fault> {
        for (name, dir) in dirs {
            if std::fs::read_dir(dir).is_ok() && !gone.contains(name) {
                continue;
            }
            if self.old_helper {
                return Ok(false);
            }
            if self.device.get(name) != Some(dir) {
                return Err(Fault::new(ErrorCode::Host, format!("{dir}: refused")));
            }
        }
        for (dir, spec) in &self.told {
            let shown = spec.name.as_ref().and_then(|n| dirs.get(n));
            if shown != Some(dir) {
                self.lost.insert(dir.clone());
            }
        }
        let opened = dirs.iter().map(|(name, dir)| {
            let held = self.device.get(name) == Some(dir);
            let was = self.opened.get(name).filter(|_| held);
            (name.clone(), was.copied().unwrap_or_else(|| inode(dir)))
        });
        self.opened = opened.collect();
        self.device.clone_from(dirs);
        self.sets += 1;
        Ok(!self.old_helper)
    }

    /// The agent's `share-add`: the directory must be there in the device under its name.
    pub fn add(&mut self, spec: ShareSpec) -> Result<Answer, Fault> {
        let shown = spec.name.as_ref().and_then(|n| self.device.get(n));
        if shown != Some(&spec.host_path) {
            return Err(Fault::new(
                ErrorCode::Invalid,
                format!("{} did not appear in the device", spec.host_path),
            ));
        }
        let held = self.told.get(&spec.host_path);
        if held == Some(&spec) {
            return Err(Fault::new(ErrorCode::Unchanged, "held already"));
        }
        if held.is_some() && self.old_agent {
            return Err(Fault::new(ErrorCode::Conflict, "already shared as another"));
        }
        self.lost.remove(&spec.host_path);
        self.told.insert(spec.host_path.clone(), spec);
        Ok(Answer::Done {})
    }

    fn users(&self, host_path: &str) -> Vec<String> {
        let using = self
            .used
            .iter()
            .filter(|(_, held)| held.contains(host_path));
        using.map(|(container, _)| container.clone()).collect()
    }

    /// The agent's `share-remove`; `running` are the containers that run.
    pub fn remove(&mut self, host_path: &str, running: &[String]) -> Result<Answer, Fault> {
        let mut users = self.users(host_path);
        users.retain(|c| self.old_agent || running.contains(c));
        if !users.is_empty() {
            return Err(Fault::new(ErrorCode::Conflict, "it is in use"));
        }
        self.told.remove(host_path);
        self.lost.remove(host_path);
        Ok(Answer::Done {})
    }

    /// The agent's `share-list`.
    pub fn list(&self) -> Answer {
        let listing = |spec: &ShareSpec| ShareListing {
            spec: spec.clone(),
            used_by: self.users(&spec.host_path),
        };
        Answer::Shares(self.told.values().map(listing).collect())
    }

    /// The binds of a start: each source beneath the deepest share that holds it, in the folder the device shows.
    pub fn bind(&mut self, container: &str, plan: Option<&RunPlan>) -> Result<(), Fault> {
        let mut used = BTreeSet::new();
        for mount in plan.iter().flat_map(|p| &p.mounts.mounts) {
            let MountSource::HostPath(source) = &mount.source else {
                continue;
            };
            let holds = |dir: &&String| Path::new(source).starts_with(dir);
            let deepest = self.told.keys().filter(holds).max_by_key(|dir| dir.len());
            // A Linux host's path, or one of the engine's sockets.
            let Some(dir) = deepest else { continue };
            let name = self.told.get(dir).and_then(|s| s.name.as_ref());
            let shown = name.and_then(|n| self.opened.get(n)).copied().flatten();
            if shown.is_none() || shown != inode(dir) || !Path::new(dir).is_dir() {
                return Err(Fault::new(
                    ErrorCode::Internal,
                    format!("bind source {source}: its share: operation not permitted"),
                ));
            }
            used.insert(dir.clone());
        }
        self.used.insert(container.to_owned(), used);
        Ok(())
    }

    /// A new VM: its device shows nothing and its agent knows nothing.
    pub fn reset(&mut self) {
        *self = Self {
            old_agent: self.old_agent,
            old_helper: self.old_helper,
            ..Self::default()
        };
    }
}
