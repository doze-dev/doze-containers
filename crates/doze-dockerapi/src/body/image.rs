//! Images: inspect, list, history, delete, prune.

use std::collections::BTreeMap;

use serde_json::Value;

use super::container::ContainerConfig;
use super::inspect::GraphDriver;

wire! {
    /// The layers of an image.
    pub struct RootFs {
        /// `layers`.
        pub r#type: String,
        /// The diff ids, bottom first.
        pub layers: Vec<String>,
    }
}

wire! {
    /// What the engine, not the image, knows about an image.
    pub struct ImageMetadata {
        /// When it was last tagged, RFC 3339.
        pub last_tag_time: String,
    }
}

wire! {
    /// The answer to `GET /images/{name}/json`.
    pub struct ImageInspect {
        /// The image id, `sha256:...`.
        pub id: String,
        /// Its names with tags.
        pub repo_tags: Vec<String>,
        /// Its names with digests.
        pub repo_digests: Vec<String>,
        /// The parent image's id, for a locally built image.
        pub parent: String,
        /// The commit comment.
        pub comment: String,
        /// When it was built, RFC 3339; empty if the image does not say.
        pub created: String,
        /// The Docker version that built it.
        pub docker_version: String,
        /// The author.
        pub author: String,
        /// The configuration containers start from.
        pub config: ContainerConfig,
        /// The CPU architecture, `arm64`.
        pub architecture: String,
        /// The CPU variant, `v8`.
        #[serde(skip_serializing_if = "String::is_empty")]
        pub variant: String,
        /// The operating system, `linux`.
        pub os: String,
        /// The operating system version; Windows images set it.
        #[serde(skip_serializing_if = "String::is_empty")]
        pub os_version: String,
        /// The size of its layers in bytes.
        pub size: i64,
        /// The storage driver's data.
        pub graph_driver: GraphDriver,
        /// Its layers.
        #[serde(rename = "RootFS")]
        pub root_fs: RootFs,
        /// What the engine knows about it.
        pub metadata: ImageMetadata,
        /// The OCI descriptor of the image, with the containerd image store.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub descriptor: Option<Value>,
        /// The per-platform manifests; only with `manifests=1`.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub manifests: Option<Vec<Value>>,
    }
}

wire! {
    /// One item of `GET /images/json`.
    pub struct ImageSummary {
        /// The image id, `sha256:...`.
        pub id: String,
        /// The parent image's id.
        pub parent_id: String,
        /// Its names with tags.
        pub repo_tags: Vec<String>,
        /// Its names with digests.
        pub repo_digests: Vec<String>,
        /// When it was built, unix seconds.
        pub created: i64,
        /// The size of its layers in bytes.
        pub size: i64,
        /// Bytes shared with other images; `-1` when not computed.
        pub shared_size: i64,
        /// Its labels.
        pub labels: BTreeMap<String, String>,
        /// How many containers use it; `-1` when not computed.
        pub containers: i64,
        /// The per-platform manifests; only with `manifests=1`.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub manifests: Option<Vec<Value>>,
    }
}

wire! {
    /// One layer of `GET /images/{name}/history`, newest first.
    pub struct HistoryItem {
        /// The image id at this layer, or `<missing>`.
        pub id: String,
        /// When the layer was made, unix seconds.
        pub created: i64,
        /// The instruction that made it.
        pub created_by: String,
        /// Tags that point at this layer; `null` when there are none.
        pub tags: Option<Vec<String>>,
        /// The layer's size in bytes.
        pub size: i64,
        /// The comment.
        pub comment: String,
    }
}

wire! {
    /// One step of a delete: a tag removed or an image's content deleted. Only one of the two is set.
    pub struct ImageDeleteItem {
        /// The name that was untagged.
        #[serde(skip_serializing_if = "String::is_empty")]
        pub untagged: String,
        /// The id that was deleted.
        #[serde(skip_serializing_if = "String::is_empty")]
        pub deleted: String,
    }
}

wire! {
    /// The answer to `POST /images/prune`.
    pub struct ImagePruneResponse {
        /// What was untagged and deleted.
        pub images_deleted: Vec<ImageDeleteItem>,
        /// Bytes freed.
        pub space_reclaimed: i64,
    }
}
