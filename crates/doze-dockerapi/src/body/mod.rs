//! Request and response bodies.
//!
//! Reading is tolerant, the way Docker's Go server is: a field the type does not know is ignored, a missing field
//! and a `null` are both the field's zero value. Writing is exact: the field names are Docker's, capitals and all,
//! and the golden tests in `tests/golden.rs` pin them.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::ApiError;

/// Declares a body type: every field is optional on input (missing or `null` is the default) and is named in
/// Docker's `PascalCase` unless it says otherwise.
macro_rules! wire {
    ($(#[$sm:meta])* pub struct $name:ident { $($(#[$fm:meta])* pub $field:ident: $ty:ty,)* }) => {
        $(#[$sm])*
        #[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(default, rename_all = "PascalCase")]
        pub struct $name {
            $($(#[$fm])* #[serde(deserialize_with = "crate::body::null_default")] pub $field: $ty,)*
        }
    };
}

mod auth;
mod base64;
mod container;
mod exec;
mod host_config;
mod image;
mod inspect;
mod network;
mod resources;
mod system;
mod volume;

pub use auth::{
    AuthConfig, RegistryAuth, decode_registry_auth, decode_registry_config, encode_registry_auth,
    encode_registry_config,
};
pub use container::{
    ContainerConfig, ContainerCreateRequest, ContainerCreateResponse, ContainerUpdateRequest,
    ContainerUpdateResponse, ContainerWaitResponse, EndpointIpamConfig, EndpointSettings,
    FilesystemChange, HealthConfig, IdResponse, NetworkingConfig, TopResponse, WaitExitError,
};
pub use exec::{ExecCreateRequest, ExecInspect, ExecProcessConfig, ExecStartRequest};
pub use host_config::{
    BindOptions, Driver, HostConfig, ImageMountOptions, LogConfig, Mount, PortBinding, PortMap,
    RestartPolicy, TmpfsOptions, VolumeOptions,
};
pub use image::{
    HistoryItem, ImageDeleteItem, ImageInspect, ImageMetadata, ImagePruneResponse, ImageSummary,
    RootFs,
};
pub use inspect::{
    ContainerInspect, ContainerPruneResponse, ContainerState, ContainerSummary, GraphDriver,
    Health, HealthLogEntry, MountPoint, NetworkSettings, PortSummary, SummaryHostConfig,
    SummaryNetworkSettings,
};
pub use network::{
    ConfigReference, Ipam, IpamConfig, NetworkConnectRequest, NetworkContainer,
    NetworkCreateRequest, NetworkCreateResponse, NetworkDisconnectRequest, NetworkInspect,
    NetworkPruneResponse,
};
pub use resources::{BlkioRate, BlkioWeight, DeviceMapping, DeviceRequest, Ulimit};
pub use system::{
    BuildCacheRecord, Commit, ComponentVersion, DiskUsage, Info, PingHeaders, PlatformName,
    Plugins, RegistryConfig, RuntimeInfo, SwarmInfo, Version,
};
pub use volume::{
    Volume, VolumeCreateRequest, VolumeListResponse, VolumePruneResponse, VolumeUsage,
};

/// The largest JSON body [`parse_body`] reads: 4 MiB. Real create requests are a few kilobytes.
pub const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

/// Reads a field so that `null` is the type's default.
pub(crate) fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// Reads a JSON request body.
///
/// # Errors
/// A 400 when the body is too large, empty, a JSON array, or not JSON of the expected shape.
pub fn parse_body<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ApiError> {
    if bytes.len() > MAX_BODY_BYTES {
        return Err(ApiError::bad_request(format!(
            "request body is over {MAX_BODY_BYTES} bytes"
        )));
    }
    // serde would read a JSON array into a struct field by field; Docker's bodies are objects.
    if bytes.trim_ascii_start().first() == Some(&b'[') {
        return Err(ApiError::bad_request("invalid JSON: expected an object"));
    }
    serde_json::from_slice(bytes).map_err(|e| ApiError::bad_request(format!("invalid JSON: {e}")))
}

/// Reads a JSON request body that may be absent: an empty body and `null` are the default (exec start, update).
///
/// # Errors
/// A 400 when the body is too large or not JSON of the expected shape.
pub fn parse_body_or_default<T: DeserializeOwned + Default>(bytes: &[u8]) -> Result<T, ApiError> {
    if bytes.trim_ascii().is_empty() {
        return Ok(T::default());
    }
    parse_body::<Option<T>>(bytes).map(Option::unwrap_or_default)
}

/// Writes a response body.
///
/// # Errors
/// A 500 when the value cannot be JSON, which no type of this crate can cause.
pub fn to_json<T: Serialize>(value: &T) -> Result<Vec<u8>, ApiError> {
    serde_json::to_vec(value).map_err(|e| ApiError::Internal(format!("cannot write JSON: {e}")))
}

/// The `{}` that stands for "present" in Docker's set-like maps (`ExposedPorts`, `Volumes`). Reads from anything.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Empty {}

impl Serialize for Empty {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        s.serialize_map(Some(0))?.end()
    }
}

impl<'de> Deserialize<'de> for Empty {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        serde::de::IgnoredAny::deserialize(d).map(|_| Self {})
    }
}

/// A command line that clients may send as a list or as one string (Docker's `strslice`). Written as a list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct StrSlice(pub Vec<String>);

impl<'de> Deserialize<'de> for StrSlice {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Either {
            One(String),
            Many(Vec<String>),
        }
        Ok(match Either::deserialize(d)? {
            Either::One(s) => Self(vec![s]),
            Either::Many(v) => Self(v),
        })
    }
}

impl From<&[&str]> for StrSlice {
    fn from(words: &[&str]) -> Self {
        Self(words.iter().map(|w| (*w).to_owned()).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bodies_absent_null_and_bad() {
        let r: ExecStartRequest = parse_body_or_default(b"").unwrap();
        assert_eq!(r, ExecStartRequest::default());
        let r: ExecStartRequest = parse_body_or_default(b" null ").unwrap();
        assert_eq!(r, ExecStartRequest::default());
        let r: ExecStartRequest =
            parse_body_or_default(br#"{"Detach":true,"Tty":null,"Later":1}"#).unwrap();
        assert!(r.detach && !r.tty);
        assert_eq!(
            parse_body::<ExecStartRequest>(b"").unwrap_err().status(),
            400
        );
        assert_eq!(
            parse_body::<ExecStartRequest>(br#"{"Detach":"yes"}"#)
                .unwrap_err()
                .status(),
            400
        );
        assert_eq!(
            parse_body::<ExecStartRequest>(b"[]").unwrap_err().status(),
            400
        );
        let big = vec![b' '; MAX_BODY_BYTES + 1];
        assert_eq!(
            parse_body::<ExecStartRequest>(&big).unwrap_err().status(),
            400
        );
    }

    #[test]
    fn empty_and_strslice() {
        assert_eq!(serde_json::to_string(&Empty {}).unwrap(), "{}");
        for text in ["{}", "null", r#"{"a":1}"#, "true"] {
            let _: Empty = serde_json::from_str(text).unwrap();
        }
        let one: StrSlice = serde_json::from_str(r#""echo hi""#).unwrap();
        assert_eq!(one.0, ["echo hi"]);
        let many: StrSlice = serde_json::from_str(r#"["echo","hi"]"#).unwrap();
        assert_eq!(many, StrSlice::from(&["echo", "hi"][..]));
        assert_eq!(serde_json::to_string(&many).unwrap(), r#"["echo","hi"]"#);
        assert!(serde_json::from_str::<StrSlice>("1").is_err());
    }
}
