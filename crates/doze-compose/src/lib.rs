//! A reader for Compose files (the Compose Specification, what `docker compose` reads), for Doze Containers.
//!
//! This crate is pure: text and an injected environment and file lookup go in, a typed model comes out. It has
//! no runtime, no network and no disk access of its own, and nothing else in the workspace depends on it.
//! Background: `docs/port/containers/PLAN.md` section 6.1. It is compared with the real `docker compose config`
//! by `tests/oracle.rs`; what agrees, what knowingly differs and what is unchecked is in this crate's `NOTES.md`.
//!
//! - [`load`]: one or more files merged in order by Compose's rules, with `include`, `extends`, anchors and
//!   merge keys, `!reset` and `!override`, and interpolation. Files that the Compose files point at come
//!   through the [`Files`] trait.
//! - [`interpolate`], [`parse_dotenv`], [`project_environment`], [`container_environment`]: variables.
//! - [`Project`], [`Service`] and the types around them: the model. Keys this reader does not know become
//!   [`Warning`]s; keys of the specification that Doze does not act on stay in the model.
//! - [`parse_port`], [`parse_volume`], [`shell_split`], [`ByteSize`], [`Period`], [`parse_duration`]: the small syntaxes.
//! - [`Project::select`] (profiles), [`Project::start_order`] (dependencies), [`project_name`],
//!   [`Project::container_name`]: project resolution.
//! - [`Error`]: every error names the file, the path inside the document and what was expected.

mod dotenv;
mod error;
mod interp;
mod load;
mod merge;
mod merge_unique;
mod model;
mod node;
mod parse;
pub mod paths;
mod period;
mod ports;
mod resolve;
mod shell;
mod stamp;
mod units;
mod volumes;
mod yaml;

pub use dotenv::{DotenvError, parse_dotenv, parse_dotenv_reporting};
pub use error::{Error, ErrorKind, Warning, WarningKind};
pub use interp::{InterpolateError, interpolate};
pub use load::{Files, Loaded, NoFiles, Options, Source, load};
pub use model::{
    Build, BuildSecret, Condition, Dependency, Deploy, Develop, Device, DeviceCount, DeviceRequest,
    EnvFile, ExtraHost, FileObject, FileReference, Healthcheck, Ipam, IpamPool, Logging, Network,
    Project, ResourceSpec, Resources, RestartPolicy, Service, ServiceNetwork, Ulimit, Volume,
    WatchRule,
};
pub use period::{Period, parse_duration};
pub use ports::{Port, PortError, parse_port, port_range};
pub use resolve::{
    container_environment, normalize_project_name, project_environment,
    project_environment_reporting, project_name,
};
pub use shell::{ShellSplitError, shell_split};
pub use units::{ByteSize, ByteSizeError, parse_int};
pub use volumes::{
    BindOptions, Mount, MountKind, ShortVolume, TmpfsOptions, VolumeError, VolumeOptions,
    parse_volume,
};
