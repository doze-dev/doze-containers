use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use crate::units::ByteSize;

/// How to build the image of a service.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Build {
    /// The build context: an absolute directory, or a Git or HTTP URL. `.` (the project directory) by default.
    pub context: String,
    /// The Dockerfile, relative to the context. `Dockerfile` unless `dockerfile_inline` is given.
    pub dockerfile: Option<String>,
    /// The Dockerfile's text, written in the Compose file.
    pub dockerfile_inline: Option<String>,
    /// Build arguments. One written without a value takes the project environment's value at load, and is left
    /// out when the environment does not have it; so after a load every value is `Some`.
    pub args: BTreeMap<String, Option<String>>,
    /// The stage to build.
    pub target: Option<String>,
    /// Images to use as cache sources.
    pub cache_from: Vec<String>,
    /// Where to export the cache.
    pub cache_to: Vec<String>,
    /// Platforms to build for.
    pub platforms: Vec<String>,
    /// Secrets the build may read.
    pub secrets: Vec<BuildSecret>,
    /// SSH agents or keys the build may use: `default`, or `id=path`.
    pub ssh: Vec<String>,
    /// Labels for the image.
    pub labels: BTreeMap<String, String>,
    /// The network of `RUN` steps.
    pub network: Option<String>,
    /// The size of `/dev/shm` during the build.
    pub shm_size: Option<ByteSize>,
    /// Named extra contexts: a directory (absolute), or a URL, an image (`docker-image://`) or a service (`service:`).
    pub additional_contexts: BTreeMap<String, String>,
    /// Extra tags for the image.
    pub tags: Vec<String>,
    /// Always pull the base images.
    pub pull: Option<bool>,
    /// Do not use the cache.
    pub no_cache: Option<bool>,
    /// Extra hosts during the build, as `host=address`.
    pub extra_hosts: Vec<String>,
    /// Build keys the specification has that this model keeps without a type (`ulimits`, `privileged`, ...).
    pub other: BTreeMap<String, Value>,
    /// `x-` fields.
    pub extensions: BTreeMap<String, Value>,
}

/// A secret given to a build.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BuildSecret {
    /// The key of a top-level secret.
    pub source: String,
    /// The id the Dockerfile mounts it by, when it differs from the source.
    pub target: Option<String>,
    /// The owner.
    pub uid: Option<String>,
    /// The group.
    pub gid: Option<String>,
    /// The permission bits.
    pub mode: Option<u32>,
}
