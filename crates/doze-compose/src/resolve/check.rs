//! Checks on the whole project: what a service refers to must exist.

use crate::error::{Error, ErrorKind};
use crate::model::{Project, Service};
use crate::volumes::MountKind;

/// Checks every reference from a service to something else in the project.
pub(crate) fn check(project: &Project, file: &str) -> Result<(), Error> {
    for (name, service) in &project.services {
        let at = |rest: &str| format!("services.{name}{rest}");
        let fail =
            |path: String, message: String| Error::new(file, &path, ErrorKind::Reference, message);
        if service.image.as_ref().is_none_or(String::is_empty)
            && service.build.is_none()
            && !service.other.contains_key("provider")
        {
            let message = "a service needs an `image` or a `build`".to_owned();
            return Err(Error::new(file, &at(""), ErrorKind::Value, message));
        }
        check_shape(service, file)?;
        for key in service.networks.keys() {
            if !project.networks.contains_key(key) {
                let message =
                    format!("network {key:?} is not defined under the top-level `networks`");
                return Err(fail(at(&format!(".networks.{key}")), message));
            }
        }
        for dependency in service.depends_on.keys() {
            if !project.services.contains_key(dependency) {
                let message =
                    format!("service {name:?} depends on {dependency:?}, which is not defined");
                return Err(fail(at(&format!(".depends_on.{dependency}")), message));
            }
        }
        for model in service
            .other
            .get("models")
            .map(crate::parse::model_names)
            .unwrap_or_default()
        {
            if !project.models.contains_key(&model) {
                let message =
                    format!("model {model:?} is not defined under the top-level `models`");
                return Err(fail(at(".models"), message));
            }
        }
        check_mounts(project, service, file)?;
    }
    Ok(())
}

fn check_mounts(project: &Project, service: &Service, file: &str) -> Result<(), Error> {
    let name = &service.name;
    let fail =
        |path: String, message: String| Error::new(file, &path, ErrorKind::Reference, message);
    for (i, mount) in service.volumes.iter().enumerate() {
        let Some(source) = mount
            .source
            .as_ref()
            .filter(|_| mount.kind == MountKind::Volume)
        else {
            continue;
        };
        if !project.volumes.contains_key(source) {
            let message = format!(
                "volume {source:?} is not defined under the top-level `volumes`; for a host directory, start the path with ./ or /"
            );
            return Err(fail(format!("services.{name}.volumes[{i}]"), message));
        }
    }
    for (i, secret) in service.secrets.iter().enumerate() {
        if !project.secrets.contains_key(&secret.source) {
            let message = format!(
                "secret {:?} is not defined under the top-level `secrets`",
                secret.source
            );
            return Err(fail(format!("services.{name}.secrets[{i}]"), message));
        }
    }
    for (i, config) in service.configs.iter().enumerate() {
        if !project.configs.contains_key(&config.source) {
            let message = format!(
                "config {:?} is not defined under the top-level `configs`",
                config.source
            );
            return Err(fail(format!("services.{name}.configs[{i}]"), message));
        }
    }
    if let Some(build) = &service.build {
        for (i, secret) in build.secrets.iter().enumerate() {
            if !project.secrets.contains_key(&secret.source) {
                let message = format!(
                    "secret {:?} is not defined under the top-level `secrets`",
                    secret.source
                );
                return Err(fail(format!("services.{name}.build.secrets[{i}]"), message));
            }
        }
    }
    Ok(())
}

/// Checks on one service that need nothing but the service.
fn check_shape(service: &Service, file: &str) -> Result<(), Error> {
    let name = &service.name;
    let at = |rest: &str| format!("services.{name}{rest}");
    if service.network_mode.is_some() && !service.networks.is_empty() {
        let message = "`network_mode` and `networks` cannot both be set".to_owned();
        return Err(Error::new(file, &at(""), ErrorKind::Value, message));
    }
    for (key, list) in [
        ("security_opt", &service.security_opt),
        ("volumes_from", &service.volumes_from),
    ] {
        let repeated = list
            .iter()
            .enumerate()
            .find(|(i, item)| list.iter().take(*i).any(|e| e == *item));
        if let Some((i, item)) = repeated {
            let message = format!("{item:?} is listed twice");
            return Err(Error::new(
                file,
                &at(&format!(".{key}[{i}]")),
                ErrorKind::Value,
                message,
            ));
        }
    }
    if let Some(container) = &service.container_name {
        // Compose's pattern, which is not anchored: somewhere, a letter or digit followed by one more
        // letter, digit, `_`, `.` or `-`.
        let bytes = container.as_bytes();
        let ok = bytes.windows(2).any(|pair| {
            let follows = |b: &u8| b.is_ascii_alphanumeric() || b"_.-".contains(b);
            pair.first().is_some_and(u8::is_ascii_alphanumeric) && pair.get(1).is_some_and(follows)
        });
        if !ok {
            let message = format!(
                "{container:?} is not a container name: it needs at least two letters or digits"
            );
            return Err(Error::new(
                file,
                &at(".container_name"),
                ErrorKind::Value,
                message,
            ));
        }
    }
    let replicas = service.deploy.as_ref().and_then(|d| d.replicas);
    if let (Some(scale), Some(replicas)) = (service.scale, replicas)
        && scale != replicas
    {
        let message =
            format!("`scale` ({scale}) and `deploy.replicas` ({replicas}) say different things");
        return Err(Error::new(file, &at(""), ErrorKind::Value, message));
    }
    if service.container_name.is_some() && replicas.or(service.scale).unwrap_or(1) > 1 {
        let message =
            "`container_name` fixes one name, so the service cannot run more than one container"
                .to_owned();
        return Err(Error::new(
            file,
            &at(".container_name"),
            ErrorKind::Value,
            message,
        ));
    }
    Ok(())
}
