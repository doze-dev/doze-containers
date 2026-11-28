//! What `start` needs beyond the [`ProcessSpec`]: the plans `doze-runspec` makes that the guest protocol does not
//! carry yet.
//!
//! `doze-runspec` decides the mounts, the cgroup files, the capabilities, the limits and the `/etc` files on the
//! host, but `Op::Start` carries only a `ProcessSpec`, which has none of them. Until the protocol grows a field,
//! the engine puts a [`RunPlan`] as JSON in the spec's label [`PLAN_LABEL`], and the agent takes it out again (the
//! label never reaches the container). A spec without the label gets the plan of a default request: Docker's
//! defaults, decided by the same `doze-runspec` functions. The agent decides nothing itself.

use std::collections::BTreeMap;

use doze_containers_proto::{ErrorCode, Fault};
use doze_runspec::{
    Capability, CapabilitySets, CgroupPlan, ContainerRequest, DnsOverrides, HostsInputs, MountPlan,
    ProcessSpec, Ulimit,
};
use serde::{Deserialize, Serialize};

/// The label of a `ProcessSpec` that carries its [`RunPlan`].
pub const PLAN_LABEL: &str = "dev.doze.guest.plan";

/// The three generated files, as text.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EtcFiles {
    /// `/etc/hosts`
    pub hosts: String,
    /// `/etc/hostname`
    pub hostname: String,
    /// `/etc/resolv.conf`
    pub resolv_conf: String,
}

/// Everything decided on the host that the agent carries out at `start` (and, for the credentials, at `exec`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunPlan {
    /// The mounts, device nodes, masked and read-only paths.
    pub mounts: MountPlan,
    /// The cgroup v2 files.
    pub cgroup: CgroupPlan,
    /// The container's capabilities; spread over the five sets by `doze_runspec::capability_sets` once the user
    /// id is known (it is read from the image's `/etc/passwd`, which only the guest can see).
    pub capabilities: Vec<Capability>,
    /// The five sets, when the engine wants them exactly so and not by the rule above.
    #[serde(default)]
    pub capability_sets: Option<CapabilitySets>,
    /// Resource limits of the process.
    #[serde(default)]
    pub ulimits: Vec<Ulimit>,
    /// Kernel settings of the container's namespaces, already checked by `doze_runspec::check_sysctl`.
    #[serde(default)]
    pub sysctls: BTreeMap<String, String>,
    /// Extra groups, for `doze_runspec::resolve_user`.
    #[serde(default)]
    pub group_add: Vec<String>,
    /// The generated `/etc` files.
    #[serde(default)]
    pub files: EtcFiles,
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8_lossy(&bytes).into_owned()
}

impl RunPlan {
    /// The plan of a request, made with `doze-runspec`'s functions. `cpus` is how many CPUs the guest has.
    ///
    /// # Errors
    /// Whatever `mount_plan`, `cgroup_plan`, `capabilities`, `hosts_file` or `resolv_conf_file` refuse.
    pub fn from_request(
        request: &ContainerRequest,
        spec: &ProcessSpec,
        cpus: u32,
    ) -> Result<Self, doze_runspec::Error> {
        let hosts = doze_runspec::hosts_file(HostsInputs {
            hostname: &spec.hostname,
            domainname: &spec.domainname,
            addresses: &[],
            extra_hosts: &request.extra_hosts,
            host_gateway: &[],
            desktop_names: false,
            ipv6: false,
        })?;
        let dns = DnsOverrides {
            servers: &request.dns,
            search: &request.dns_search,
            options: &request.dns_options,
        };
        Ok(Self {
            mounts: doze_runspec::mount_plan(request, &spec.image_volumes)?,
            cgroup: doze_runspec::cgroup_plan(&request.resources, cpus)?,
            capabilities: doze_runspec::capabilities(
                request.privileged,
                &request.cap_add,
                &request.cap_drop,
            )?,
            capability_sets: None,
            ulimits: request.ulimits.clone(),
            sysctls: request.sysctls.clone(),
            group_add: request.group_add.clone(),
            files: EtcFiles {
                hosts: text(hosts),
                hostname: text(doze_runspec::hostname_file(&spec.hostname)),
                resolv_conf: text(doze_runspec::resolv_conf_file(b"", dns, false)?),
            },
        })
    }

    /// Puts this plan into the spec's label, for the engine side.
    ///
    /// # Errors
    /// Never in practice: the plan is plain data.
    pub fn attach(&self, spec: &mut ProcessSpec) -> Result<(), Fault> {
        let json = serde_json::to_string(self)
            .map_err(|e| Fault::new(ErrorCode::Internal, e.to_string()))?;
        spec.labels.insert(PLAN_LABEL.to_owned(), json);
        Ok(())
    }

    /// The plan a spec carries, or the plan of a default request when it carries none.
    ///
    /// # Errors
    /// A label that is not a plan.
    pub fn of(spec: &ProcessSpec, cpus: u32) -> Result<Self, Fault> {
        match spec.labels.get(PLAN_LABEL) {
            Some(json) => serde_json::from_str(json).map_err(|e| {
                Fault::new(
                    ErrorCode::Invalid,
                    format!("the run plan does not parse: {e}"),
                )
            }),
            None => Self::from_request(&ContainerRequest::default(), spec, cpus)
                .map_err(|e| Fault::new(ErrorCode::Invalid, e.to_string())),
        }
    }
}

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
    },
    /// A running container: the child joins the namespaces of this process.
    Join {
        /// The container's first process, in the agent's process ids.
        pid: u32,
    },
}

/// What the agent hands the child it has cloned: everything needed to become the container's process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildConfig {
    /// A new container or an existing one.
    pub target: Target,
    /// What to run.
    pub spec: ProcessSpec,
    /// How.
    pub plan: RunPlan,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A spec as `resolve` would make it, without an image.
    pub(crate) fn spec(argv: &[&str]) -> ProcessSpec {
        let json = serde_json::json!({
            "argv": argv, "env": ["PATH=/bin"], "working_dir": "/", "user": "", "hostname": "box",
            "domainname": "", "tty": false, "open_stdin": false, "stop_signal": 15, "stop_timeout": null,
            "labels": {}, "exposed_ports": [], "image_volumes": [], "health": null, "init": false,
            "oom_score_adj": 0,
            "security": {"no_new_privileges": false, "seccomp": "Default", "system_paths_unconfined": false, "notes": []},
            "notes": []
        });
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn a_spec_without_a_plan_gets_dockers_defaults() {
        let plan = RunPlan::of(&spec(&["true"]), 2).unwrap();
        assert_eq!(plan.capabilities, Capability::defaults());
        assert!(plan.cgroup.files.is_empty());
        assert_eq!(plan.mounts.mounts.first().unwrap().destination, "/proc");
        assert_eq!(plan.files.hostname, "box\n");
        assert!(plan.files.hosts.starts_with("127.0.0.1\tlocalhost\n"));
        assert!(plan.files.resolv_conf.contains("nameserver"));
    }

    #[test]
    fn a_plan_travels_in_the_label_and_back() {
        let mut s = spec(&["true"]);
        let request = ContainerRequest {
            cap_drop: vec!["ALL".into()],
            resources: doze_runspec::Resources {
                memory: 64 << 20,
                pids_limit: Some(10),
                ..Default::default()
            },
            ..Default::default()
        };
        let plan = RunPlan::from_request(&request, &s, 2).unwrap();
        plan.attach(&mut s).unwrap();
        let back = RunPlan::of(&s, 2).unwrap();
        assert_eq!(back, plan);
        assert!(back.capabilities.is_empty());
        assert!(
            back.cgroup
                .files
                .contains(&("memory.max".to_owned(), (64 << 20).to_string()))
        );
        s.labels.insert(PLAN_LABEL.to_owned(), "{".to_owned());
        assert_eq!(RunPlan::of(&s, 2).unwrap_err().code, ErrorCode::Invalid);
    }

    #[test]
    fn a_child_config_round_trips() {
        let s = spec(&["sh", "-c", "echo hi"]);
        let config = ChildConfig {
            target: Target::Root {
                root: "/run/doze/c/a/root".into(),
                etc: "/run/doze/c/a/etc".into(),
                agent: "/doze-guest".into(),
            },
            plan: RunPlan::of(&s, 1).unwrap(),
            spec: s,
        };
        let json = serde_json::to_vec(&config).unwrap();
        assert_eq!(
            serde_json::from_slice::<ChildConfig>(&json).unwrap(),
            config
        );
    }
}
