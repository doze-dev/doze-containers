//! Every endpoint, one row each: the router and the server's scheduling decisions read the same table.

use super::answer::{
    Answer, BUILD_CANCEL, EMPTY_PLUGIN_LIST, NO_CHECKPOINTS, NO_CLUSTER_VOLUMES, NO_PLUGINS,
    NO_SEARCH, NO_SWARM_MODE, NO_WEBSOCKET_ATTACH, NOT_A_MANAGER, NOT_IN_A_SWARM,
};
use super::params::{
    ArchiveParams, AttachParams, CreateParams, DfParams, EventsParams, ListParams, LogsParams,
    NetworkInspectParams, RemoveParams, ResizeParams, StatsParams, StopParams, WaitCondition,
};
use super::params_image::{
    BuildParams, BuildPruneParams, CommitParams, ImageCreateParams, ImageGetParams,
    ImageInspectParams, ImageListParams, ImageLoadParams, ImageRemoveParams, ImageTagParams,
};
use super::{Method, Route};
use crate::error::ApiError;
use crate::query::Query;

/// Which protocol a hijacking endpoint switches the connection to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Upgrade {
    /// `Upgrade: tcp`: attach and exec. A raw stream with a TTY, multiplexed frames without one.
    Tcp,
    /// `Upgrade: h2c`: BuildKit's HTTP/2, passed through byte for byte.
    H2c,
}

impl Upgrade {
    /// The token in the `Upgrade` header.
    #[must_use]
    pub fn token(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::H2c => "h2c",
        }
    }
}

/// An endpoint, without its parameters. One per row of [`ENDPOINTS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Endpoint {
    /// `GET /_ping`.
    Ping,
    /// `HEAD /_ping`.
    PingHead,
    /// `GET /version`.
    Version,
    /// `GET /info`.
    Info,
    /// `GET /system/df`.
    SystemDf,
    /// `GET /events`.
    Events,
    /// `POST /auth`.
    Auth,
    /// `POST /grpc`.
    Grpc,
    /// `POST /session`.
    Session,
    /// `POST /build`.
    Build,
    /// `POST /build/prune`.
    BuildPrune,
    /// `POST /commit`.
    Commit,
    /// `POST /containers/create`.
    ContainerCreate,
    /// `GET /containers/json`.
    ContainerList,
    /// `POST /containers/prune`.
    ContainerPrune,
    /// `GET /containers/{id}/json`.
    ContainerInspect,
    /// `GET /containers/{id}/archive`.
    ContainerArchiveGet,
    /// `HEAD /containers/{id}/archive`.
    ContainerArchiveHead,
    /// `PUT /containers/{id}/archive`.
    ContainerArchivePut,
    /// `POST /containers/{id}/attach`.
    ContainerAttach,
    /// `GET /containers/{id}/changes`.
    ContainerChanges,
    /// `POST /containers/{id}/exec`.
    ExecCreate,
    /// `GET /containers/{id}/export`.
    ContainerExport,
    /// `POST /containers/{id}/kill`.
    ContainerKill,
    /// `GET /containers/{id}/logs`.
    ContainerLogs,
    /// `POST /containers/{id}/pause`.
    ContainerPause,
    /// `POST /containers/{id}/rename`.
    ContainerRename,
    /// `POST /containers/{id}/resize`.
    ContainerResize,
    /// `POST /containers/{id}/restart`.
    ContainerRestart,
    /// `POST /containers/{id}/start`.
    ContainerStart,
    /// `GET /containers/{id}/stats`.
    ContainerStats,
    /// `POST /containers/{id}/stop`.
    ContainerStop,
    /// `GET /containers/{id}/top`.
    ContainerTop,
    /// `POST /containers/{id}/unpause`.
    ContainerUnpause,
    /// `POST /containers/{id}/update`.
    ContainerUpdate,
    /// `POST /containers/{id}/wait`.
    ContainerWait,
    /// `DELETE /containers/{id}`.
    ContainerRemove,
    /// `GET /exec/{id}/json`.
    ExecInspect,
    /// `POST /exec/{id}/start`.
    ExecStart,
    /// `POST /exec/{id}/resize`.
    ExecResize,
    /// `POST /images/create`.
    ImageCreate,
    /// `GET /images/get`.
    ImageGet,
    /// `GET /images/json`.
    ImageList,
    /// `POST /images/load`.
    ImageLoad,
    /// `POST /images/prune`.
    ImagePrune,
    /// `GET /images/{name}/get`.
    ImageGetOne,
    /// `GET /images/{name}/history`.
    ImageHistory,
    /// `GET /images/{name}/json`.
    ImageInspect,
    /// `POST /images/{name}/push`.
    ImagePush,
    /// `POST /images/{name}/tag`.
    ImageTag,
    /// `DELETE /images/{name}`.
    ImageRemove,
    /// `GET /networks`.
    NetworkList,
    /// `POST /networks/create`.
    NetworkCreate,
    /// `POST /networks/prune`.
    NetworkPrune,
    /// `POST /networks/{id}/connect`.
    NetworkConnect,
    /// `POST /networks/{id}/disconnect`.
    NetworkDisconnect,
    /// `GET /networks/{id}`.
    NetworkInspect,
    /// `DELETE /networks/{id}`.
    NetworkRemove,
    /// `GET /volumes`.
    VolumeList,
    /// `POST /volumes/create`.
    VolumeCreate,
    /// `POST /volumes/prune`.
    VolumePrune,
    /// `GET /volumes/{name}`.
    VolumeInspect,
    /// `DELETE /volumes/{name}`.
    VolumeRemove,
    /// `PUT /volumes/{name}`: a cluster volume's update.
    VolumeUpdate,
    /// `GET /containers/{id}/attach/ws`.
    ContainerAttachWebsocket,
    /// `GET /containers/{id}/checkpoints` (experimental in Docker, outside its specification).
    CheckpointList,
    /// `POST /containers/{id}/checkpoints` (experimental in Docker, outside its specification).
    CheckpointCreate,
    /// `POST /build/cancel` (outside Docker's specification).
    BuildCancel,
    /// `GET /images/search`.
    ImageSearch,
    /// `GET /distribution/{name}/json`.
    DistributionInspect,
    /// `GET /plugins`.
    PluginList,
    /// `GET /plugins/privileges`.
    PluginPrivileges,
    /// `POST /plugins/pull`.
    PluginPull,
    /// `POST /plugins/create`.
    PluginCreate,
    /// `GET /plugins/{name}/json`.
    PluginInspect,
    /// `POST /plugins/{name}/enable`.
    PluginEnable,
    /// `POST /plugins/{name}/disable`.
    PluginDisable,
    /// `POST /plugins/{name}/upgrade`.
    PluginUpgrade,
    /// `POST /plugins/{name}/push`.
    PluginPush,
    /// `POST /plugins/{name}/set`.
    PluginSet,
    /// `DELETE /plugins/{name}`.
    PluginRemove,
    /// `GET /swarm`.
    SwarmInspect,
    /// `POST /swarm/init`.
    SwarmInit,
    /// `POST /swarm/join`.
    SwarmJoin,
    /// `POST /swarm/leave`.
    SwarmLeave,
    /// `POST /swarm/update`.
    SwarmUpdate,
    /// `GET /swarm/unlockkey`.
    SwarmUnlockKey,
    /// `POST /swarm/unlock`.
    SwarmUnlock,
    /// `GET /nodes`.
    NodeList,
    /// `POST /nodes/{id}/update`.
    NodeUpdate,
    /// `GET /nodes/{id}`.
    NodeInspect,
    /// `DELETE /nodes/{id}`.
    NodeRemove,
    /// `GET /services`.
    ServiceList,
    /// `POST /services/create`.
    ServiceCreate,
    /// `GET /services/{id}/logs`.
    ServiceLogs,
    /// `POST /services/{id}/update`.
    ServiceUpdate,
    /// `GET /services/{id}`.
    ServiceInspect,
    /// `DELETE /services/{id}`.
    ServiceRemove,
    /// `GET /tasks`.
    TaskList,
    /// `GET /tasks/{id}/logs`.
    TaskLogs,
    /// `GET /tasks/{id}`.
    TaskInspect,
    /// `GET /secrets`.
    SecretList,
    /// `POST /secrets/create`.
    SecretCreate,
    /// `POST /secrets/{id}/update`.
    SecretUpdate,
    /// `GET /secrets/{id}`.
    SecretInspect,
    /// `DELETE /secrets/{id}`.
    SecretRemove,
    /// `GET /configs`.
    ConfigList,
    /// `POST /configs/create`.
    ConfigCreate,
    /// `POST /configs/{id}/update`.
    ConfigUpdate,
    /// `GET /configs/{id}`.
    ConfigInspect,
    /// `DELETE /configs/{id}`.
    ConfigRemove,
}

type Builder = fn(String, &Query) -> Result<Route, ApiError>;

/// What a server needs to know about an endpoint before it reads the request.
#[derive(Debug, Clone, Copy)]
pub struct EndpointInfo {
    /// Which endpoint.
    pub endpoint: Endpoint,
    /// Its method.
    pub method: Method,
    /// Its path after the version prefix, with `{id}` or `{name}` where the path names something.
    pub pattern: &'static str,
    /// Whether it can be answered from stored state without waking the engine (S2's answer-while-asleep set).
    pub asleep: bool,
    /// Whether it takes over the connection, and for which protocol.
    pub hijack: Option<Upgrade>,
    /// Whether its response is open-ended: progress lines, logs, events, samples, a tar, or a hijacked stream.
    pub streams: bool,
    /// Whether real clients were seen calling it in the S2 capture (54 rows were).
    pub captured: bool,
    /// Served, answered as Docker answers outside a swarm, or refused by name.
    pub answer: Answer,
    pub(super) build: Builder,
}

/// Answerable while the engine sleeps.
const A: u8 = 1;
/// The response streams.
const S: u8 = 2;
/// Hijacks with `Upgrade: tcp`.
const T: u8 = 4;
/// Hijacks with `Upgrade: h2c`.
const H: u8 = 8;
/// Not in the S2 capture; here because the CLI calls it in situations the capture did not reach.
const X: u8 = 16;

const fn row(
    endpoint: Endpoint,
    method: Method,
    pattern: &'static str,
    flags: u8,
    build: Builder,
) -> EndpointInfo {
    let hijack = if flags & T != 0 {
        Some(Upgrade::Tcp)
    } else if flags & H != 0 {
        Some(Upgrade::H2c)
    } else {
        None
    };
    EndpointInfo {
        endpoint,
        method,
        pattern,
        asleep: flags & A != 0,
        hijack,
        streams: flags & S != 0,
        captured: flags & X == 0,
        answer: Answer::Built,
        build,
    }
}

/// A row a handler answers as Docker does outside a swarm with no plugins; `says` is what that answer is.
const fn docker(
    endpoint: Endpoint,
    method: Method,
    pattern: &'static str,
    says: &'static str,
    build: Builder,
) -> EndpointInfo {
    let mut info = row(endpoint, method, pattern, A | X, build);
    info.answer = Answer::AsDocker(says);
    info
}

/// A row the router answers itself, with `answer`'s error, before reading anything else of the request.
const fn unserved(
    endpoint: Endpoint,
    method: Method,
    pattern: &'static str,
    answer: Answer,
) -> EndpointInfo {
    let mut info = row(endpoint, method, pattern, A | X, nothing);
    info.answer = answer;
    info
}

/// The builder of a row [`super::route`] answers from its [`Answer`]: never called.
fn nothing(_: String, _: &Query) -> Result<Route, ApiError> {
    Err(ApiError::page_not_found())
}

const fn no_swarm(endpoint: Endpoint, method: Method, pattern: &'static str) -> EndpointInfo {
    unserved(endpoint, method, pattern, Answer::NoSwarm(NOT_A_MANAGER))
}

const fn refused(
    endpoint: Endpoint,
    method: Method,
    pattern: &'static str,
    why: &'static str,
) -> EndpointInfo {
    unserved(endpoint, method, pattern, Answer::Refused(why))
}

use Endpoint as E;
use Method::{Delete, Get, Head, Post, Put};

/// Every endpoint this crate routes.
#[rustfmt::skip]
pub static ENDPOINTS: &[EndpointInfo] = &[
    row(E::Ping, Get, "/_ping", A | X, |_, _| Ok(Route::Ping { head: false })),
    row(E::PingHead, Head, "/_ping", A, |_, _| Ok(Route::Ping { head: true })),
    row(E::Version, Get, "/version", A, |_, _| Ok(Route::Version)),
    row(E::Info, Get, "/info", A, |_, _| Ok(Route::Info)),
    row(E::SystemDf, Get, "/system/df", 0, |_, q| Ok(Route::SystemDf(DfParams::parse(q)))),
    row(E::Events, Get, "/events", A | S, |_, q| Ok(Route::Events(EventsParams::parse(q)?))),
    row(E::Auth, Post, "/auth", X, |_, _| Ok(Route::Auth)),
    row(E::Grpc, Post, "/grpc", S | H, |_, _| Ok(Route::Grpc)),
    row(E::Session, Post, "/session", S | H, |_, _| Ok(Route::Session)),
    row(E::Build, Post, "/build", S, |_, q| Ok(Route::Build(BuildParams::parse(q)?))),
    row(E::BuildPrune, Post, "/build/prune", X, |_, q| Ok(Route::BuildPrune(BuildPruneParams::parse(q)?))),
    row(E::Commit, Post, "/commit", 0, |_, q| Ok(Route::Commit(CommitParams::parse(q)))),
    row(E::ContainerCreate, Post, "/containers/create", 0, |_, q| Ok(Route::ContainerCreate(CreateParams::parse(q)))),
    row(E::ContainerList, Get, "/containers/json", A, |_, q| Ok(Route::ContainerList(ListParams::parse(q)?))),
    row(E::ContainerPrune, Post, "/containers/prune", X, |_, q| Ok(Route::ContainerPrune(q.filters()?))),
    row(E::ContainerInspect, Get, "/containers/{id}/json", A, |id, q| Ok(Route::ContainerInspect { id, size: q.flag("size") })),
    row(E::ContainerArchiveGet, Get, "/containers/{id}/archive", S, |id, q| Ok(Route::ContainerArchiveGet { id, params: ArchiveParams::parse(q)? })),
    row(E::ContainerArchiveHead, Head, "/containers/{id}/archive", 0, |id, q| Ok(Route::ContainerArchiveHead { id, params: ArchiveParams::parse(q)? })),
    row(E::ContainerArchivePut, Put, "/containers/{id}/archive", 0, |id, q| Ok(Route::ContainerArchivePut { id, params: ArchiveParams::parse(q)? })),
    row(E::ContainerAttach, Post, "/containers/{id}/attach", S | T, |id, q| Ok(Route::ContainerAttach { id, params: AttachParams::parse(q) })),
    row(E::ContainerChanges, Get, "/containers/{id}/changes", 0, |id, _| Ok(Route::ContainerChanges { id })),
    row(E::ExecCreate, Post, "/containers/{id}/exec", 0, |id, _| Ok(Route::ExecCreate { id })),
    row(E::ContainerExport, Get, "/containers/{id}/export", S, |id, _| Ok(Route::ContainerExport { id })),
    row(E::ContainerKill, Post, "/containers/{id}/kill", 0, |id, q| Ok(Route::ContainerKill { id, signal: q.opt("signal") })),
    row(E::ContainerLogs, Get, "/containers/{id}/logs", S, |id, q| Ok(Route::ContainerLogs { id, params: LogsParams::parse(q) })),
    row(E::ContainerPause, Post, "/containers/{id}/pause", 0, |id, _| Ok(Route::ContainerPause { id })),
    row(E::ContainerRename, Post, "/containers/{id}/rename", 0, |id, q| Ok(Route::ContainerRename { id, name: q.text("name") })),
    row(E::ContainerResize, Post, "/containers/{id}/resize", X, |id, q| Ok(Route::ContainerResize { id, params: ResizeParams::parse(q)? })),
    row(E::ContainerRestart, Post, "/containers/{id}/restart", 0, |id, q| Ok(Route::ContainerRestart { id, params: StopParams::parse(q)? })),
    row(E::ContainerStart, Post, "/containers/{id}/start", 0, |id, q| Ok(Route::ContainerStart { id, detach_keys: q.opt("detachKeys") })),
    row(E::ContainerStats, Get, "/containers/{id}/stats", S, |id, q| Ok(Route::ContainerStats { id, params: StatsParams::parse(q) })),
    row(E::ContainerStop, Post, "/containers/{id}/stop", 0, |id, q| Ok(Route::ContainerStop { id, params: StopParams::parse(q)? })),
    row(E::ContainerTop, Get, "/containers/{id}/top", 0, |id, q| Ok(Route::ContainerTop { id, ps_args: q.opt("ps_args") })),
    row(E::ContainerUnpause, Post, "/containers/{id}/unpause", 0, |id, _| Ok(Route::ContainerUnpause { id })),
    row(E::ContainerUpdate, Post, "/containers/{id}/update", 0, |id, _| Ok(Route::ContainerUpdate { id })),
    row(E::ContainerWait, Post, "/containers/{id}/wait", 0, |id, q| Ok(Route::ContainerWait { id, condition: WaitCondition::parse(&q.text("condition"))? })),
    row(E::ContainerRemove, Delete, "/containers/{id}", 0, |id, q| Ok(Route::ContainerRemove { id, params: RemoveParams::parse(q) })),
    row(E::ExecInspect, Get, "/exec/{id}/json", 0, |id, _| Ok(Route::ExecInspect { id })),
    row(E::ExecStart, Post, "/exec/{id}/start", S | T, |id, _| Ok(Route::ExecStart { id })),
    row(E::ExecResize, Post, "/exec/{id}/resize", X, |id, q| Ok(Route::ExecResize { id, params: ResizeParams::parse(q)? })),
    row(E::ImageCreate, Post, "/images/create", S, |_, q| Ok(Route::ImageCreate(ImageCreateParams::parse(q)))),
    row(E::ImageGet, Get, "/images/get", S, |_, q| Ok(Route::ImageGet(ImageGetParams::parse(q, None)))),
    row(E::ImageList, Get, "/images/json", A, |_, q| Ok(Route::ImageList(ImageListParams::parse(q)?))),
    row(E::ImageLoad, Post, "/images/load", S, |_, q| Ok(Route::ImageLoad(ImageLoadParams::parse(q)))),
    row(E::ImagePrune, Post, "/images/prune", 0, |_, q| Ok(Route::ImagePrune(q.filters()?))),
    row(E::ImageGetOne, Get, "/images/{name}/get", S | X, |name, q| Ok(Route::ImageGet(ImageGetParams::parse(q, Some(name))))),
    row(E::ImageHistory, Get, "/images/{name}/history", A, |name, q| Ok(Route::ImageHistory { name, platform: q.opt("platform") })),
    row(E::ImageInspect, Get, "/images/{name}/json", A, |name, q| Ok(Route::ImageInspect { name, params: ImageInspectParams::parse(q) })),
    row(E::ImagePush, Post, "/images/{name}/push", S, |name, q| Ok(Route::ImagePush { name, params: ImageTagParams::parse(q) })),
    row(E::ImageTag, Post, "/images/{name}/tag", 0, |name, q| Ok(Route::ImageTag { name, params: ImageTagParams::parse(q) })),
    row(E::ImageRemove, Delete, "/images/{name}", 0, |name, q| Ok(Route::ImageRemove { name, params: ImageRemoveParams::parse(q) })),
    row(E::NetworkList, Get, "/networks", A, |_, q| Ok(Route::NetworkList(q.filters()?))),
    row(E::NetworkCreate, Post, "/networks/create", 0, |_, _| Ok(Route::NetworkCreate)),
    row(E::NetworkPrune, Post, "/networks/prune", X, |_, q| Ok(Route::NetworkPrune(q.filters()?))),
    row(E::NetworkConnect, Post, "/networks/{id}/connect", 0, |id, _| Ok(Route::NetworkConnect { id })),
    row(E::NetworkDisconnect, Post, "/networks/{id}/disconnect", 0, |id, _| Ok(Route::NetworkDisconnect { id })),
    row(E::NetworkInspect, Get, "/networks/{id}", A, |id, q| Ok(Route::NetworkInspect { id, params: NetworkInspectParams::parse(q) })),
    row(E::NetworkRemove, Delete, "/networks/{id}", 0, |id, _| Ok(Route::NetworkRemove { id })),
    row(E::VolumeList, Get, "/volumes", A, |_, q| Ok(Route::VolumeList(q.filters()?))),
    row(E::VolumeCreate, Post, "/volumes/create", 0, |_, _| Ok(Route::VolumeCreate)),
    row(E::VolumePrune, Post, "/volumes/prune", X, |_, q| Ok(Route::VolumePrune(q.filters()?))),
    row(E::VolumeInspect, Get, "/volumes/{name}", A, |name, _| Ok(Route::VolumeInspect { name })),
    row(E::VolumeRemove, Delete, "/volumes/{name}", 0, |name, q| Ok(Route::VolumeRemove { name, force: q.flag("force") })),
    row(E::DistributionInspect, Get, "/distribution/{name}/json", X, |name, _| Ok(Route::DistributionInspect { name })),
    // Answered as Docker answers on one machine in no swarm, with no plugins.
    docker(E::PluginList, Get, "/plugins", EMPTY_PLUGIN_LIST, |_, q| Ok(Route::PluginList(q.filters()?))),
    docker(E::BuildCancel, Post, "/build/cancel", BUILD_CANCEL, |_, q| Ok(Route::BuildCancel { id: q.text("id") })),
    unserved(E::VolumeUpdate, Put, "/volumes/{name}", Answer::NoSwarm(NO_CLUSTER_VOLUMES)),
    unserved(E::SwarmLeave, Post, "/swarm/leave", Answer::NoSwarm(NOT_IN_A_SWARM)),
    no_swarm(E::SwarmInspect, Get, "/swarm"),
    no_swarm(E::SwarmUpdate, Post, "/swarm/update"),
    no_swarm(E::SwarmUnlockKey, Get, "/swarm/unlockkey"),
    no_swarm(E::SwarmUnlock, Post, "/swarm/unlock"),
    no_swarm(E::NodeList, Get, "/nodes"),
    no_swarm(E::NodeUpdate, Post, "/nodes/{id}/update"),
    no_swarm(E::NodeInspect, Get, "/nodes/{id}"),
    no_swarm(E::NodeRemove, Delete, "/nodes/{id}"),
    no_swarm(E::ServiceList, Get, "/services"),
    no_swarm(E::ServiceCreate, Post, "/services/create"),
    no_swarm(E::ServiceLogs, Get, "/services/{id}/logs"),
    no_swarm(E::ServiceUpdate, Post, "/services/{id}/update"),
    no_swarm(E::ServiceInspect, Get, "/services/{id}"),
    no_swarm(E::ServiceRemove, Delete, "/services/{id}"),
    no_swarm(E::TaskList, Get, "/tasks"),
    no_swarm(E::TaskLogs, Get, "/tasks/{id}/logs"),
    no_swarm(E::TaskInspect, Get, "/tasks/{id}"),
    no_swarm(E::SecretList, Get, "/secrets"),
    no_swarm(E::SecretCreate, Post, "/secrets/create"),
    no_swarm(E::SecretUpdate, Post, "/secrets/{id}/update"),
    no_swarm(E::SecretInspect, Get, "/secrets/{id}"),
    no_swarm(E::SecretRemove, Delete, "/secrets/{id}"),
    no_swarm(E::ConfigList, Get, "/configs"),
    no_swarm(E::ConfigCreate, Post, "/configs/create"),
    no_swarm(E::ConfigUpdate, Post, "/configs/{id}/update"),
    no_swarm(E::ConfigInspect, Get, "/configs/{id}"),
    no_swarm(E::ConfigRemove, Delete, "/configs/{id}"),
    // Refused by name.
    refused(E::SwarmInit, Post, "/swarm/init", NO_SWARM_MODE),
    refused(E::SwarmJoin, Post, "/swarm/join", NO_SWARM_MODE),
    refused(E::PluginPrivileges, Get, "/plugins/privileges", NO_PLUGINS),
    refused(E::PluginPull, Post, "/plugins/pull", NO_PLUGINS),
    refused(E::PluginCreate, Post, "/plugins/create", NO_PLUGINS),
    refused(E::PluginInspect, Get, "/plugins/{name}/json", NO_PLUGINS),
    refused(E::PluginEnable, Post, "/plugins/{name}/enable", NO_PLUGINS),
    refused(E::PluginDisable, Post, "/plugins/{name}/disable", NO_PLUGINS),
    refused(E::PluginUpgrade, Post, "/plugins/{name}/upgrade", NO_PLUGINS),
    refused(E::PluginPush, Post, "/plugins/{name}/push", NO_PLUGINS),
    refused(E::PluginSet, Post, "/plugins/{name}/set", NO_PLUGINS),
    refused(E::PluginRemove, Delete, "/plugins/{name}", NO_PLUGINS),
    refused(E::ImageSearch, Get, "/images/search", NO_SEARCH),
    refused(E::ContainerAttachWebsocket, Get, "/containers/{id}/attach/ws", NO_WEBSOCKET_ATTACH),
    refused(E::CheckpointList, Get, "/containers/{id}/checkpoints", NO_CHECKPOINTS),
    refused(E::CheckpointCreate, Post, "/containers/{id}/checkpoints", NO_CHECKPOINTS),
];

impl EndpointInfo {
    /// The row of an endpoint.
    #[must_use]
    pub fn of(endpoint: Endpoint) -> Option<&'static Self> {
        ENDPOINTS.iter().find(|row| row.endpoint == endpoint)
    }
}
