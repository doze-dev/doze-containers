//! Project resolution: names, the default network, implied dependencies, profiles, start order and the
//! environment of a container. All pure functions of the model.

mod check;
mod dedupe;
mod env;
mod names;
mod order;
mod profiles;

use std::collections::BTreeMap;

use crate::model::{Condition, Dependency, Network, Project, ServiceNetwork};

pub(crate) use check::check;
pub(crate) use env::label_files;
pub use env::{container_environment, project_environment, project_environment_reporting};
pub use names::{normalize_project_name, project_name};

/// Fills in what Compose implies: the `default` network for services that name none, the dependencies that
/// `links`, `volumes_from` and `service:` namespaces stand for, build arguments without a value (taken from
/// the project environment, or dropped), and one entry per identity in the lists where a later entry replaces
/// an earlier one (two mounts on one target, the same port twice).
pub(crate) fn normalize(project: &mut Project, env: &BTreeMap<String, String>) {
    let mut uses_default = false;
    for service in project.services.values_mut() {
        dedupe::service(service);
        if let Some(build) = &mut service.build {
            for (name, value) in &mut build.args {
                if value.is_none() {
                    *value = env.get(name).cloned();
                }
            }
            build.args.retain(|_, value| value.is_some());
        }
        // A service run by a provider is not a container, and joins no network.
        if service.network_mode.is_none() && !service.other.contains_key("provider") {
            if service.networks.is_empty() {
                service
                    .networks
                    .insert("default".to_owned(), ServiceNetwork::default());
            }
            uses_default |= service.networks.contains_key("default");
        }
        let mut implied: Vec<(String, bool)> = Vec::new();
        for link in &service.links {
            let name = link.split_once(':').map_or(link.as_str(), |(name, _)| name);
            implied.push((name.to_owned(), true));
        }
        for namespace in [&service.network_mode, &service.ipc, &service.pid]
            .into_iter()
            .flatten()
        {
            if let Some(name) = namespace.strip_prefix("service:") {
                implied.push((name.to_owned(), true));
            }
        }
        for from in &service.volumes_from {
            if !from.starts_with("container:") {
                let name = from.split(':').next().unwrap_or(from);
                implied.push((name.to_owned(), false));
            }
        }
        for (name, restart) in implied {
            service.depends_on.entry(name).or_insert(Dependency {
                condition: Condition::ServiceStarted,
                restart,
                required: true,
            });
        }
    }
    if uses_default && !project.networks.contains_key("default") {
        let name = format!("{}_default", project.name);
        project.networks.insert(
            "default".to_owned(),
            Network {
                name,
                ..Network::default()
            },
        );
    }
}
