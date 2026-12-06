//! The fake VM's bind device and the fake agent's table of shares, as the real ones behave.
//!
//! The helper's `binds` op replaces the device's WHOLE set: a directory left out of a set is gone from the guest,
//! and a bind made from it is dead for good (bringing it back does not revive it). A fake that added and removed
//! one directory at a time hid exactly that from the engine's tests once.

use std::collections::{BTreeMap, BTreeSet};

use doze_containers_proto::guest::{Answer, ShareListing, ShareSpec};
use doze_containers_proto::{ErrorCode, Fault};

#[derive(Default)]
pub struct Shares {
    /// What the bind device shows: a name for each host directory. Replaced whole by each `binds` op.
    pub device: BTreeMap<String, String>,
    /// How many times the device's set was replaced.
    pub sets: u32,
    /// The agent's table: each share it was told of, by host directory.
    pub told: BTreeMap<String, ShareSpec>,
    /// Directories the agent was told of that a later set left out: every bind made from one is dead.
    pub lost: BTreeSet<String>,
}

impl Shares {
    /// The helper's `binds` op.
    pub fn set(&mut self, dirs: &BTreeMap<String, String>) {
        for (dir, spec) in &self.told {
            let shown = spec.name.as_ref().and_then(|n| dirs.get(n));
            if shown != Some(dir) {
                self.lost.insert(dir.clone());
            }
        }
        self.device.clone_from(dirs);
        self.sets += 1;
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
        if self.told.get(&spec.host_path) == Some(&spec) {
            return Err(Fault::new(ErrorCode::Unchanged, "held already"));
        }
        self.told.insert(spec.host_path.clone(), spec);
        Ok(Answer::Done {})
    }

    /// The agent's `share-remove`.
    pub fn remove(&mut self, host_path: &str) -> Answer {
        self.told.remove(host_path);
        self.lost.remove(host_path);
        Answer::Done {}
    }

    /// The agent's `share-list`.
    pub fn list(&self) -> Answer {
        let listing = |spec: &ShareSpec| ShareListing {
            spec: spec.clone(),
            used_by: Vec::new(),
        };
        Answer::Shares(self.told.values().map(listing).collect())
    }

    /// A new VM: its device shows nothing and its agent knows nothing.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}
