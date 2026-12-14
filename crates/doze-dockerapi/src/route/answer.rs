//! How each call of Docker's API is answered: served by the engine, answered as Docker answers it on one machine
//! outside a swarm with no plugins, or refused by name. No call of Docker's own specification falls through to
//! `page not found` (`tests/spec.rs` holds that against the vendored `spec/swagger.yaml`).

use crate::error::ApiError;

/// What a row of [`super::ENDPOINTS`] answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// The engine does it.
    Built,
    /// A handler answers it as Docker does on a machine that is in no swarm and has no plugins; the text says
    /// what that answer is (the plugin list is empty).
    AsDocker(&'static str),
    /// Docker's own answer on a machine that is in no swarm: 503, in Docker's words. Nothing is read or woken.
    NoSwarm(&'static str),
    /// Refused by name: 501, and why.
    Refused(&'static str),
}

impl Answer {
    /// The error the router answers with before any handler runs: for [`Answer::NoSwarm`] and
    /// [`Answer::Refused`] only.
    #[must_use]
    pub fn error(self) -> Option<ApiError> {
        match self {
            Self::NoSwarm(says) => Some(ApiError::Unavailable(says.to_owned())),
            Self::Refused(why) => Some(ApiError::NotImplemented(why.to_owned())),
            Self::Built | Self::AsDocker(_) => None,
        }
    }

    /// The class the compatibility page counts: `built`, `as-docker` or `refused`.
    #[must_use]
    pub fn class(self) -> &'static str {
        match self {
            Self::Built => "built",
            Self::AsDocker(_) | Self::NoSwarm(_) => "as-docker",
            Self::Refused(_) => "refused",
        }
    }

    /// What a client is told, with its status, for every answer but [`Answer::Built`].
    #[must_use]
    pub fn says(self) -> Option<String> {
        match self {
            Self::Built => None,
            Self::AsDocker(says) => Some(says.to_owned()),
            Self::NoSwarm(says) => Some(format!("503 {says}")),
            Self::Refused(why) => Some(format!("501 {why}")),
        }
    }
}

/// Docker's answer to a swarm call on a node in no swarm (moby `daemon/cluster/cluster.go`, `errNoManager`, read at
/// `docker-v29.5.2`). Every call of services, nodes, tasks, secrets and configs gets it, and most of `/swarm`.
pub const NOT_A_MANAGER: &str = "This node is not a swarm manager. Use \"docker swarm init\" or \"docker swarm join\" to connect this node to swarm and try again.";

/// Docker's answer to `POST /swarm/leave` on a node in no swarm (moby `daemon/cluster/errors.go`, `errNoSwarm`).
pub const NOT_IN_A_SWARM: &str = "This node is not part of a swarm";

/// Docker's answer to `PUT /volumes/{name}` on a node that is not a swarm manager (moby
/// `daemon/server/router/volume/volume_routes.go`, `putVolumesUpdate`): only cluster volumes can be updated.
pub const NO_CLUSTER_VOLUMES: &str =
    "volume update only valid for cluster volumes, but swarm is unavailable";

/// `POST /swarm/init` and `/swarm/join`: they would make this machine a swarm node.
pub const NO_SWARM_MODE: &str = "Doze Containers does not do swarm mode: it runs containers on this one machine, and `docker compose` runs several together";

/// Every plugin call but the list.
pub const NO_PLUGINS: &str = "Doze Containers does not do Docker plugins: its volumes, networks and logs are its own, with nothing to plug in";

/// `GET /images/search`.
pub const NO_SEARCH: &str = "Doze Containers does not search for images: `docker search` asks Docker Hub's index, which is not part of a registry; search on the registry's own site, then `docker pull` the name";

/// `GET /containers/{id}/attach/ws`.
pub const NO_WEBSOCKET_ATTACH: &str = "Doze Containers does not attach over a WebSocket: attach with `POST /containers/{id}/attach`, as `docker attach` does";

/// `GET` and `POST /containers/{id}/checkpoints`, outside the specification: an experimental feature of Docker's.
pub const NO_CHECKPOINTS: &str = "Doze Containers does not checkpoint containers (`docker checkpoint`, an experimental feature of Docker's)";

/// What `GET /plugins` answers.
pub const EMPTY_PLUGIN_LIST: &str = "200 []: the list of a daemon with no plugins";

/// What `POST /build/cancel` answers.
pub const BUILD_CANCEL: &str = "400 `build ID not provided` without an `id`, otherwise 200: what Docker answers for an id it is not building, and no build here has one";
