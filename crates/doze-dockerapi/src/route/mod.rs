//! From a request line to a typed route.

pub mod answer;
mod params;
mod params_image;
mod table;

pub use answer::Answer;
pub use params::{
    ArchiveParams, AttachParams, CreateParams, DfParams, EventsParams, ListParams, LogsParams,
    NetworkInspectParams, RemoveParams, ResizeParams, StatsParams, StopParams, WaitCondition,
};
pub use params_image::{
    BuildParams, BuildPruneParams, CommitParams, ImageCreateParams, ImageGetParams,
    ImageInspectParams, ImageListParams, ImageLoadParams, ImageRemoveParams, ImageTagParams,
};
pub use table::{ENDPOINTS, Endpoint, EndpointInfo, Upgrade};

use crate::error::ApiError;
use crate::filters::Filters;
use crate::query::{MAX_TARGET_BYTES, Query, percent_decode};
use crate::version::ApiVersion;

/// The HTTP methods Docker's API uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Method {
    /// `GET`.
    Get,
    /// `HEAD`.
    Head,
    /// `POST`.
    Post,
    /// `PUT`.
    Put,
    /// `DELETE`.
    Delete,
}

impl Method {
    /// Reads a method token. HTTP methods are case-sensitive.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "GET" => Some(Self::Get),
            "HEAD" => Some(Self::Head),
            "POST" => Some(Self::Post),
            "PUT" => Some(Self::Put),
            "DELETE" => Some(Self::Delete),
            _ => None,
        }
    }

    /// The token on the wire.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
        }
    }
}

/// One request, understood: which call it is and everything its path and query said.
///
/// Container, exec, network and volume ids are as the client wrote them: a full id, an id prefix or a name.
/// Image names keep their slashes, tag and digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// `GET` or `HEAD /_ping`.
    Ping { head: bool },
    /// `GET /version`.
    Version,
    /// `GET /info`.
    Info,
    /// `GET /system/df`.
    SystemDf(DfParams),
    /// `GET /events`.
    Events(EventsParams),
    /// `POST /auth`: check registry credentials (the body is an `AuthConfig`).
    Auth,
    /// `POST /grpc`: BuildKit's control API over an `h2c` upgrade.
    Grpc,
    /// `POST /session`: BuildKit's session over an `h2c` upgrade.
    Session,
    /// `POST /build`.
    Build(BuildParams),
    /// `POST /build/prune`: the build cache, emptied.
    BuildPrune(BuildPruneParams),
    /// `POST /commit`.
    Commit(CommitParams),
    /// `POST /containers/create`.
    ContainerCreate(CreateParams),
    /// `GET /containers/json`.
    ContainerList(ListParams),
    /// `POST /containers/prune`.
    ContainerPrune(Filters),
    /// `DELETE /containers/{id}`.
    ContainerRemove { id: String, params: RemoveParams },
    /// `GET /containers/{id}/archive`: a tar of a path.
    ContainerArchiveGet { id: String, params: ArchiveParams },
    /// `HEAD /containers/{id}/archive`: the stat of a path, in a header.
    ContainerArchiveHead { id: String, params: ArchiveParams },
    /// `PUT /containers/{id}/archive`: unpack a tar at a path.
    ContainerArchivePut { id: String, params: ArchiveParams },
    /// `POST /containers/{id}/attach`.
    ContainerAttach { id: String, params: AttachParams },
    /// `GET /containers/{id}/changes`.
    ContainerChanges { id: String },
    /// `GET /containers/{id}/export`.
    ContainerExport { id: String },
    /// `GET /containers/{id}/json`; `size` asks for `SizeRw` and `SizeRootFs`.
    ContainerInspect { id: String, size: bool },
    /// `POST /containers/{id}/kill`; `signal` is a name or number, `SIGKILL` when absent.
    ContainerKill { id: String, signal: Option<String> },
    /// `GET /containers/{id}/logs`.
    ContainerLogs { id: String, params: LogsParams },
    /// `POST /containers/{id}/pause`.
    ContainerPause { id: String },
    /// `POST /containers/{id}/rename`; `name` is the new name.
    ContainerRename { id: String, name: String },
    /// `POST /containers/{id}/resize`.
    ContainerResize { id: String, params: ResizeParams },
    /// `POST /containers/{id}/restart`.
    ContainerRestart { id: String, params: StopParams },
    /// `POST /containers/{id}/start`.
    ContainerStart {
        id: String,
        detach_keys: Option<String>,
    },
    /// `GET /containers/{id}/stats`.
    ContainerStats { id: String, params: StatsParams },
    /// `POST /containers/{id}/stop`.
    ContainerStop { id: String, params: StopParams },
    /// `GET /containers/{id}/top`; `ps_args` are arguments for `ps`.
    ContainerTop { id: String, ps_args: Option<String> },
    /// `POST /containers/{id}/unpause`.
    ContainerUnpause { id: String },
    /// `POST /containers/{id}/update`.
    ContainerUpdate { id: String },
    /// `POST /containers/{id}/wait`.
    ContainerWait {
        id: String,
        condition: WaitCondition,
    },
    /// `POST /containers/{id}/exec`.
    ExecCreate { id: String },
    /// `GET /exec/{id}/json`.
    ExecInspect { id: String },
    /// `POST /exec/{id}/start`.
    ExecStart { id: String },
    /// `POST /exec/{id}/resize`.
    ExecResize { id: String, params: ResizeParams },
    /// `POST /images/create`.
    ImageCreate(ImageCreateParams),
    /// `GET /images/get` and `GET /images/{name}/get`.
    ImageGet(ImageGetParams),
    /// `GET /images/json`.
    ImageList(ImageListParams),
    /// `POST /images/load`.
    ImageLoad(ImageLoadParams),
    /// `POST /images/prune`.
    ImagePrune(Filters),
    /// `DELETE /images/{name}`.
    ImageRemove {
        name: String,
        params: ImageRemoveParams,
    },
    /// `GET /images/{name}/history`; `platform` is a JSON platform object.
    ImageHistory {
        name: String,
        platform: Option<String>,
    },
    /// `GET /images/{name}/json`.
    ImageInspect {
        name: String,
        params: ImageInspectParams,
    },
    /// `POST /images/{name}/push`.
    ImagePush {
        name: String,
        params: ImageTagParams,
    },
    /// `POST /images/{name}/tag`.
    ImageTag {
        name: String,
        params: ImageTagParams,
    },
    /// `GET /networks`.
    NetworkList(Filters),
    /// `POST /networks/create`.
    NetworkCreate,
    /// `POST /networks/prune`.
    NetworkPrune(Filters),
    /// `DELETE /networks/{id}`.
    NetworkRemove { id: String },
    /// `GET /networks/{id}`.
    NetworkInspect {
        id: String,
        params: NetworkInspectParams,
    },
    /// `POST /networks/{id}/connect`.
    NetworkConnect { id: String },
    /// `POST /networks/{id}/disconnect`.
    NetworkDisconnect { id: String },
    /// `GET /volumes`.
    VolumeList(Filters),
    /// `POST /volumes/create`.
    VolumeCreate,
    /// `POST /volumes/prune`.
    VolumePrune(Filters),
    /// `DELETE /volumes/{name}`; `force` is accepted and means nothing for local volumes.
    VolumeRemove { name: String, force: bool },
    /// `GET /volumes/{name}`.
    VolumeInspect { name: String },
    /// `GET /distribution/{name}/json`: what the registry holds under a name, without pulling it.
    DistributionInspect { name: String },
    /// `GET /plugins`: always empty.
    PluginList(Filters),
    /// `POST /build/cancel`; `id` is empty when the client sent none.
    BuildCancel { id: String },
    /// A call the router answers itself, from its row's [`Answer`]: Docker's 503 outside a swarm, or a 501
    /// refusal by name. The server sends the error as it is.
    Unserved(ApiError),
}

/// A routed request.
#[derive(Debug, Clone)]
pub struct Request {
    /// The `/v1.NN` prefix, if the client sent one. Check it with [`crate::Supported::negotiate`].
    pub version: Option<ApiVersion>,
    /// The row of [`ENDPOINTS`] that matched.
    pub info: &'static EndpointInfo,
    /// The call and its parameters.
    pub route: Route,
}

/// Why a request line did not route.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RouteError {
    /// No endpoint has this path.
    #[error("page not found")]
    NotFound,
    /// The path exists under other methods.
    #[error("method not allowed")]
    MethodNotAllowed {
        /// The methods the path does answer to.
        allowed: Vec<Method>,
    },
    /// The path matched and the target or a parameter is malformed.
    #[error(transparent)]
    Bad(#[from] ApiError),
}

impl From<RouteError> for ApiError {
    /// Docker answers an unknown path and a wrong method alike: 404, `page not found`.
    fn from(e: RouteError) -> Self {
        match e {
            RouteError::NotFound | RouteError::MethodNotAllowed { .. } => Self::page_not_found(),
            RouteError::Bad(e) => e,
        }
    }
}

/// Splits `/v1.54/containers/json` into the version and `/containers/json`.
fn split_version(path: &str) -> Result<(Option<ApiVersion>, &str), RouteError> {
    let Some(rest) = path.strip_prefix("/v") else {
        return Ok((None, path));
    };
    if !rest.starts_with(|c: char| c.is_ascii_digit()) {
        return Ok((None, path));
    }
    let slash = rest.find('/').ok_or(RouteError::NotFound)?;
    let (version, tail) = rest.split_at(slash);
    let version = version
        .parse::<ApiVersion>()
        .map_err(|_| RouteError::NotFound)?;
    Ok((Some(version), tail))
}

/// The raw text a pattern's `{...}` stands for in `path`; the empty string for a pattern without one.
fn match_pattern<'p>(pattern: &str, path: &'p str) -> Option<&'p str> {
    let Some((prefix, rest)) = pattern.split_once('{') else {
        return (pattern == path).then_some("");
    };
    let suffix = rest.split_once('}').map_or("", |(_, s)| s);
    let param = path.strip_prefix(prefix)?.strip_suffix(suffix)?;
    (!param.is_empty()).then_some(param)
}

/// Understands a request line: the method token and the request target (`/v1.54/containers/json?all=1`).
///
/// As in Docker, the part of a path that names a container, image, network, volume or exec may contain slashes.
///
/// # Errors
/// [`RouteError::NotFound`] for a path no endpoint has, [`RouteError::MethodNotAllowed`] for a known path under
/// another method, [`RouteError::Bad`] (a 400) for a broken escape, a bad `filters` or a bad number.
pub fn route(method: &str, target: &str) -> Result<Request, RouteError> {
    if target.len() > MAX_TARGET_BYTES {
        return Err(ApiError::bad_request("request target too long").into());
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let (version, path) = split_version(path)?;
    let method = Method::parse(method);
    let mut allowed = Vec::new();
    for info in ENDPOINTS {
        let Some(raw) = match_pattern(info.pattern, path) else {
            continue;
        };
        if Some(info.method) != method {
            if !allowed.contains(&info.method) {
                allowed.push(info.method);
            }
            continue;
        }
        if let Some(error) = info.answer.error() {
            return Ok(Request {
                version,
                info,
                route: Route::Unserved(error),
            });
        }
        let param = percent_decode(raw, false)?;
        let query = Query::parse(query)?;
        let route = (info.build)(param, &query)?;
        return Ok(Request {
            version,
            info,
            route,
        });
    }
    if allowed.is_empty() {
        Err(RouteError::NotFound)
    } else {
        Err(RouteError::MethodNotAllowed { allowed })
    }
}

#[cfg(test)]
mod tests;
