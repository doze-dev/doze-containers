//! What the agent hands the child it has cloned.
//!
//! The plan itself is `doze_runspec::RunPlan`: everything was decided on the host and arrives in `start` and
//! `exec` as one typed value. The agent adds only where things are on its side: the prepared root, the directory
//! of generated files, its own binary.

use doze_runspec::RunPlan;
use serde::{Deserialize, Serialize};

/// Where the process of a [`ChildConfig`] goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Target {
    /// A new container: the child is already in new namespaces, and makes this directory its root.
    Root {
        /// The prepared root, in the agent's view.
        root: String,
        /// The directory, in the agent's view, that holds the generated files (`hosts`, `hostname`,
        /// `resolv.conf`).
        etc: String,
        /// The agent's own binary, in the agent's view: what a container that asked for an init gets bound
        /// read-only at `doze_runspec::INIT_PATH`.
        agent: String,
        /// The directory of volumes on the data disk, in the agent's view; empty when there is no data disk.
        #[serde(default)]
        volumes: String,
    },
    /// A running container: the child joins the namespaces of this process.
    Join {
        /// The container's first process, in the agent's process ids.
        pid: u32,
    },
}

/// Everything the child needs to become the container's process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildConfig {
    /// A new container or an existing one.
    pub target: Target,
    /// What to run and how, as the engine sent it.
    pub plan: RunPlan,
    /// For a container that shares another's network (`--network container:X`): X's first process, in the
    /// agent's process ids. The child joins that network namespace before anything else.
    #[serde(default)]
    pub join_net: Option<u32>,
    /// Where the host sources of the plan's bind mounts are, for those that are not simply paths of the
    /// agent's own view: in a share, or the engine's socket. By the mount's destination.
    #[serde(default)]
    pub host: crate::binds::HostBinds,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use doze_oci::ImageConfig;
    use doze_runspec::{ContainerRequest, Facts, Host};

    /// A plan as the engine would make it for `request`, from an image with no configuration of its own.
    pub(crate) fn plan_of(request: &ContainerRequest) -> RunPlan {
        let host = Host {
            container_id: "box".into(),
            ..Host::default()
        };
        let facts = Facts {
            cpus: 2,
            ..Facts::default()
        };
        RunPlan::new(&ImageConfig::default(), request, &host, facts).unwrap()
    }

    /// The plan of a default request that runs `argv`.
    pub(crate) fn plan(argv: &[&str]) -> RunPlan {
        let command = Some(argv.iter().map(|a| (*a).to_owned()).collect());
        plan_of(&ContainerRequest {
            command,
            ..ContainerRequest::default()
        })
    }

    #[test]
    fn a_child_config_round_trips() {
        let config = ChildConfig {
            target: Target::Root {
                root: "/run/doze/c/a/root".into(),
                etc: "/run/doze/c/a/etc".into(),
                agent: "/doze-guest".into(),
                volumes: "/data/volumes".into(),
            },
            plan: plan(&["sh", "-c", "echo hi"]),
            join_net: None,
            host: crate::binds::HostBinds::default(),
        };
        let json = serde_json::to_vec(&config).unwrap();
        assert_eq!(
            serde_json::from_slice::<ChildConfig>(&json).unwrap(),
            config
        );
    }
}
