//! Logins: the one a request carries for its registry, and `POST /auth`, which checks one.

use doze_containers_proto::Fault;
use doze_dockerapi::ApiError;
use doze_fs::fs::Fs;
use serde_json::json;

use super::Exchange;
use super::http::Head;

/// A fault as one line for a client: what happened, and in brackets what to do about it.
pub(crate) fn said(fault: &Fault) -> String {
    match &fault.hint {
        Some(hint) => format!("{} ({hint})", fault.message),
        None => fault.message.clone(),
    }
}

/// The login a request carries for the registry it is about (`X-Registry-Auth`), or none.
pub(crate) fn login(head: &Head) -> Result<doze_dockerapi::body::RegistryAuth, ApiError> {
    let header = head.header("x-registry-auth").unwrap_or_default();
    Ok(doze_dockerapi::body::decode_registry_auth(header)?.credentials())
}

/// The logins a build carries for its base images (`X-Registry-Config`: registry to login), by registry host.
pub(crate) fn build_logins(
    head: &Head,
) -> Result<std::collections::BTreeMap<String, doze_dockerapi::body::RegistryAuth>, ApiError> {
    let header = head.header("x-registry-config").unwrap_or_default();
    let sent = doze_dockerapi::body::decode_registry_config(header)?;
    Ok(sent
        .iter()
        .map(|(registry, config)| (registry_of(registry), config.credentials()))
        .filter(|(_, login)| !login.is_anonymous())
        .collect())
}

/// `GET /images/search` (`docker search`): refused in words. It asks Docker Hub's search index, which is a
/// service of Docker's and no part of a registry's API; the engine talks to registries only.
pub(super) fn refuse_search(head: &Head) -> Result<(), ApiError> {
    let path = head.target.split('?').next().unwrap_or_default();
    if head.method != "GET" || !path.ends_with("/images/search") {
        return Ok(());
    }
    Err(ApiError::NotImplemented(
        "Doze Containers does not search for images: `docker search` asks Docker Hub's index, which is not \
         part of a registry; search on the registry's own site, then `docker pull` the name"
            .to_owned(),
    ))
}

/// Swarm mode and plugins: their calls (`docker swarm init`, `docker service`, `node`, `secret`, `config`,
/// `plugin`) are refused in the one shape every refusal has, not with a bare `page not found` (audit
/// 2026-12-09: `docker swarm init` said only that).
pub(super) fn refuse_unserved(head: &Head) -> Result<(), ApiError> {
    let path = head.target.split('?').next().unwrap_or_default();
    let path = path.strip_prefix("/v1.").map_or(path, |rest| {
        rest.trim_start_matches(|c: char| c.is_ascii_digit())
    });
    let family = path
        .trim_start_matches('/')
        .split('/')
        .next()
        .unwrap_or_default();
    let refusal = match family {
        "swarm" | "services" | "nodes" | "tasks" | "secrets" | "configs" => {
            "swarm mode (services, nodes, secrets, configs): it runs containers on this machine, and `docker compose` runs several together"
        }
        "plugins" => {
            "Docker plugins: volumes, networks and logs are its own, with nothing to plug in"
        }
        _ => return Ok(()),
    };
    Err(ApiError::NotImplemented(format!(
        "Doze Containers does not do {refusal}"
    )))
}

/// The registry a login names: `serveraddress` is a host, or a URL of one (Docker's own registry is named by
/// the URL of its old index).
fn registry_of(address: &str) -> String {
    let host = address
        .split_once("://")
        .map_or(address, |(_, rest)| rest)
        .split('/')
        .next()
        .unwrap_or_default();
    match host {
        "" | "docker.io" | "index.docker.io" | "registry-1.docker.io" => {
            "registry-1.docker.io".to_owned()
        }
        other => other.to_owned(),
    }
}

/// `POST /auth`, which `docker login` calls: the login is checked against the registry (a `GET` of its
/// `/v2/`, the challenge answered), and that is all. The engine keeps nothing: the client stores the login
/// and sends it with each request that needs it. A registry that hands out an identity token has it passed on.
pub(super) fn auth<F: Fs>(x: &mut Exchange<'_, F>) -> Result<(), ApiError> {
    // a body that does not parse is not quoted back: the parser names the value it stopped at, and here that
    // may be a password
    let config: doze_dockerapi::body::AuthConfig =
        doze_dockerapi::body::parse_body_or_default(&x.body)
            .map_err(|_| ApiError::bad_request("the body is not the JSON of a login"))?;
    let login = config.credentials();
    if login.is_anonymous() {
        return Err(ApiError::bad_request(
            "a login needs a user name and a password, or a token",
        ));
    }
    let host = registry_of(&config.serveraddress);
    let session = crate::remote::Session::new(x.engine.wire(), &host, login);
    match session.check() {
        Ok(identity) => x.json(
            200,
            &json!({ "Status": "Login Succeeded", "IdentityToken": identity.unwrap_or_default() }),
        ),
        Err(fault) => {
            let told = said(&fault);
            // a refusal of the login itself is Docker's 401; anything else is the registry's or the wire's
            Err(match fault.hint {
                Some(_) => ApiError::Unauthorized(told),
                None => ApiError::Internal(told),
            })
        }
    }
}
