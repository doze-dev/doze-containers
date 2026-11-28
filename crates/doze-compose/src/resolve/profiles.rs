//! Profiles: which services are on.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::{Error, ErrorKind};
use crate::model::{Project, Service};

/// Whether a service is on: it declares no profile, or one of its profiles is active. `*` activates all.
fn is_on(service: &Service, active: &BTreeSet<String>) -> bool {
    service.profiles.is_empty()
        || active.contains("*")
        || service.profiles.iter().any(|p| active.contains(p))
}

impl Project {
    /// Applies profiles and, optionally, a choice of services, the way `docker compose --profile P up [S...]` does.
    ///
    /// A service with profiles is off unless one of them is in `profiles`. A service named in `targets` turns
    /// its own profiles on (and with them any other service that has one of those profiles). A dependency does
    /// **not** turn a profile on: when a service that is on depends on one that is off, that is an error if the
    /// dependency is required. A dependency that is not required (`required: false`) stays listed, as in
    /// `docker compose config`, and [`Project::start_order`] passes over it while its service is off. With
    /// `targets`, only those services and what they depend on, directly or not, stay on.
    ///
    /// # Errors
    /// An [`Error`] when a target is not a service of the project, a required dependency is off, or the
    /// dependencies of the services that are on form a loop.
    pub fn select(&self, profiles: &[String], targets: &[String]) -> Result<Project, Error> {
        let fail =
            |path: String, message: String| Error::new("", &path, ErrorKind::Reference, message);
        let mut all: BTreeMap<String, Service> = self.services.clone();
        all.extend(self.disabled_services.clone());
        let mut active: BTreeSet<String> = profiles.iter().cloned().collect();
        for target in targets {
            let Some(service) = all.get(target) else {
                return Err(fail(String::new(), format!("no such service: {target:?}")));
            };
            active.extend(service.profiles.iter().cloned());
        }
        let (mut on, mut off): (BTreeMap<_, _>, BTreeMap<_, _>) =
            all.into_iter().partition(|(_, s)| is_on(s, &active));
        if !targets.is_empty() {
            let wanted = closure(&on, targets);
            let (kept, dropped): (BTreeMap<_, _>, BTreeMap<_, _>) =
                on.into_iter().partition(|(name, _)| wanted.contains(name));
            on = kept;
            off.extend(dropped);
        }
        let names: BTreeSet<String> = on.keys().cloned().collect();
        for (name, service) in &on {
            let missing = service
                .depends_on
                .iter()
                .find(|(d, how)| how.required && !names.contains(*d));
            if let Some((dependency, _)) = missing {
                let hint = match off.get(dependency).map(|s| s.profiles.join(", ")) {
                    Some(p) if !p.is_empty() => {
                        format!("; it is off, activate one of its profiles: {p}")
                    }
                    _ => String::new(),
                };
                let message =
                    format!("service {name:?} depends on {dependency:?}, which is not on{hint}");
                return Err(fail(
                    format!("services.{name}.depends_on.{dependency}"),
                    message,
                ));
            }
        }
        let mut project = self.clone();
        project.services = on;
        project.disabled_services = off;
        project.profiles = active.into_iter().collect();
        project.start_order()?;
        Ok(project)
    }
}

/// The targets and everything they depend on, among the services that are on.
fn closure(on: &BTreeMap<String, Service>, targets: &[String]) -> BTreeSet<String> {
    let mut wanted = BTreeSet::new();
    let mut queue: Vec<&str> = targets.iter().map(String::as_str).collect();
    while let Some(name) = queue.pop() {
        if !wanted.insert(name.to_owned()) {
            continue;
        }
        if let Some(service) = on.get(name) {
            queue.extend(service.depends_on.keys().map(String::as_str));
        }
    }
    wanted
}
