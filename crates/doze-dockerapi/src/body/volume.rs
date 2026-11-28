//! Volumes: create, inspect, list, prune.

use std::collections::BTreeMap;

use serde_json::Value;

wire! {
    /// The size of a volume, where the engine computed it (`/system/df`).
    pub struct VolumeUsage {
        /// Bytes; `-1` when unknown.
        pub size: i64,
        /// How many containers use it; `-1` when unknown.
        pub ref_count: i64,
    }
}

wire! {
    /// A volume: the answer to an inspect and a create, and an item of the list.
    pub struct Volume {
        /// When it was created, RFC 3339.
        #[serde(skip_serializing_if = "String::is_empty")]
        pub created_at: String,
        /// The driver, `local`.
        pub driver: String,
        /// Its labels. Compose marks its volumes with them; an anonymous volume has `com.docker.volume.anonymous`.
        pub labels: BTreeMap<String, String>,
        /// Where its data is on the engine's host.
        pub mountpoint: String,
        /// Its name.
        pub name: String,
        /// The driver options it was created with.
        pub options: BTreeMap<String, String>,
        /// `local`.
        pub scope: String,
        /// Driver-specific status.
        #[serde(skip_serializing_if = "BTreeMap::is_empty")]
        pub status: BTreeMap<String, Value>,
        /// Its size, where computed.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub usage_data: Option<VolumeUsage>,
    }
}

wire! {
    /// The body of `POST /volumes/create`. Creating a volume that exists answers with the one that exists.
    pub struct VolumeCreateRequest {
        /// The name; the engine invents one when empty.
        pub name: String,
        /// The driver; `local` when empty.
        pub driver: String,
        /// Driver options (`type`, `o`, `device` for the local driver).
        pub driver_opts: BTreeMap<String, String>,
        /// Labels.
        pub labels: BTreeMap<String, String>,
    }
}

wire! {
    /// The answer to `GET /volumes`.
    pub struct VolumeListResponse {
        /// The volumes.
        pub volumes: Vec<Volume>,
        /// Things the client should tell the user.
        pub warnings: Vec<String>,
    }
}

wire! {
    /// The answer to `POST /volumes/prune`.
    pub struct VolumePruneResponse {
        /// The names removed.
        pub volumes_deleted: Vec<String>,
        /// Bytes freed.
        pub space_reclaimed: i64,
    }
}
