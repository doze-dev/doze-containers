//! What the engine remembers, as it is written to disk.

use std::collections::BTreeMap;

use doze_containers_proto::control::Sleep;
use doze_oci::{Digest, Platform};
use doze_runspec::ContainerRequest;
use serde::{Deserialize, Serialize};

/// One layer of an image, and where its converted form is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerRecord {
    /// The layer as the registry served it (compressed): a blob in the store.
    pub blob: Digest,
    /// The digest of its uncompressed tar.
    pub diff_id: Digest,
    /// The chain id: this layer on top of exactly the layers below it. The converted image is
    /// `layers/<chain>.erofs`, because a layer's EROFS image depends on the directories of the layers under it.
    pub chain: String,
    /// The blob's size.
    pub blob_bytes: u64,
    /// The converted image's size.
    pub image_bytes: u64,
    /// The converted image's file in the layers directory. Never a name used before: a layer converted again (its
    /// file was removed, then the image came back) gets a new one, because the guest's virtio-fs may still hold
    /// the old name's entry while another container has that file mounted. Empty in records written before this:
    /// `<chain>.erofs`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
}

impl LayerRecord {
    /// The converted image's file name in the layers directory.
    #[must_use]
    pub fn file_name(&self) -> String {
        if self.file.is_empty() {
            crate::state::images::layer_file(&self.chain)
        } else {
            self.file.clone()
        }
    }
}

/// An image that is wholly here: its documents in the blob store, every layer converted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageRecord {
    /// The manifest for the platform: the image's identity here.
    pub digest: Digest,
    /// What the reference named at the registry: the index, when there was one.
    pub top: Digest,
    /// The image config, a blob in the store.
    pub config: Digest,
    /// Its platform.
    pub platform: Platform,
    /// The names that point at it, in full (`public.ecr.aws/docker/library/alpine:3.20`).
    pub references: Vec<String>,
    /// Its layers, lowest first.
    pub layers: Vec<LayerRecord>,
    /// When the pull finished: milliseconds since the Unix epoch.
    pub pulled_ms: u64,
    /// The image a classic build made this one from (its config digest: Moby's `Parent`); none for a pulled,
    /// loaded or committed image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Digest>,
    /// How it came when not by a pull: `loaded`, `built`, `committed`, `pushed`. None for a pull.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

/// The name an image committed with no name is kept under (`committed@<digest>`): the engine's own, not one a
/// client gave or sees as a name.
pub const COMMITTED: &str = "committed";
/// The name an image loaded with no name is kept under (`loaded@<digest>`).
pub const LOADED: &str = "loaded";

/// Whether a stored reference is one of the engine's own names for an image nobody named.
fn unnamed(reference: &str) -> bool {
    let Some((repository, _digest)) = reference.split_once('@') else {
        return false;
    };
    [COMMITTED, LOADED]
        .iter()
        .any(|own| repository == *own || repository.ends_with(&format!("/library/{own}")))
}

impl ImageRecord {
    /// Whether no client named it: no reference at all, or only the engine's own names for an unnamed commit or
    /// load. The one meaning of "dangling", for the list's filter and for the prune alike (they disagreed: the
    /// prune asked for no stored reference, so it never took an unnamed commit or load that the list called
    /// dangling). An image pulled by digest has a reference a client gave and is not dangling, as in Docker:
    /// also one pulled from a repository that happens to be called `loaded` or `committed`, whose reference
    /// reads like the engine's own. Only an image that came by a load or a commit can have the engine's name.
    #[must_use]
    pub fn is_dangling(&self) -> bool {
        let own = matches!(self.origin.as_deref(), Some(COMMITTED | LOADED));
        self.references.iter().all(|r| own && unnamed(r))
    }

    /// Bytes on disk for its layers, downloaded and converted.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.layers
            .iter()
            .map(|l| l.blob_bytes.saturating_add(l.image_bytes))
            .sum()
    }
}

/// Where a container is, as stored. Sleep is a flag beside it ([`ContainerRecord::asleep`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// Made, never started.
    Created,
    /// Its process runs.
    Running,
    /// Its process runs and is frozen at the user's request.
    Paused,
    /// Its process has ended.
    Exited,
}

/// One container.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContainerRecord {
    /// 64 hex digits.
    pub id: String,
    /// Its name, without Docker's leading slash.
    pub name: String,
    /// The image as it was named at create.
    pub image: String,
    /// The image's manifest digest: what keeps the image from being removed.
    pub image_digest: Digest,
    /// What was asked for.
    pub request: ContainerRequest,
    /// When it sleeps.
    #[serde(default)]
    pub sleep: Sleep,
    /// How it is judged ready where a client said so after it was made (`container.ready`): over its labels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<doze_containers_proto::control::ReadyAsk>,
    /// The stack it belongs to.
    #[serde(default)]
    pub stack: Option<String>,
    /// Remove it when it exits (`docker run --rm`).
    #[serde(default)]
    pub auto_remove: bool,
    /// Created at: milliseconds since the Unix epoch.
    pub created_ms: u64,
    /// Where it is.
    pub phase: Phase,
    /// Stopped by the engine for being idle; to clients it is still running.
    #[serde(default)]
    pub asleep: bool,
    /// How its process last ended.
    #[serde(default)]
    pub exit_code: Option<i32>,
    /// The kernel killed it for memory.
    #[serde(default)]
    pub oom: bool,
    /// Why the last start failed, in Docker's words; empty otherwise.
    #[serde(default)]
    pub error: String,
    /// Last started at.
    #[serde(default)]
    pub started_ms: Option<u64>,
    /// Last ended at.
    #[serde(default)]
    pub finished_ms: Option<u64>,
    /// Restarts its policy has made.
    #[serde(default)]
    pub restart_count: u32,
    /// The user stopped or killed it, so its restart policy leaves it alone.
    #[serde(default)]
    pub user_stopped: bool,
    /// The agent's ticket of its last first process: how a daemon that comes back finds the process's stream.
    #[serde(default)]
    pub ticket: Option<String>,
    /// The host ports its listeners hold while it sleeps, so that a daemon that comes back opens the same ones.
    #[serde(default)]
    pub bound: Vec<doze_runspec::net::Published>,
    /// The anonymous volumes made for it, removed with it when asked.
    #[serde(default)]
    pub anonymous_volumes: Vec<String>,
    /// The names of the proxy variables the engine gives it at each start (`HTTP_PROXY` and the rest). Only the
    /// names: a proxy's address may hold a password, which is kept in the settings file and nowhere else, so the
    /// values are those of the proxy in force when the process starts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proxy_env: Vec<String>,
    /// What a Docker client sent at create, kept so `inspect` can give back fields the engine has no use for.
    #[serde(default)]
    pub docker: Option<serde_json::Value>,
    /// The layer files its root was prepared with in the guest: kept on the Mac while the record is, whatever
    /// happens to the image (the guest has them mounted).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layer_files: Vec<String>,
    /// When the sleep policy last put it to sleep (milliseconds since the epoch); cleared when it wakes or stops.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slept_ms: Option<u64>,
    /// Its memory just before it last went to sleep, as the agent measured it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_memory_bytes: Option<u64>,
    /// Wakes from sleep since it was created.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub wakes: u32,
    /// Its last wake from sleep: what a client that connects later is told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_wake: Option<WakeRecord>,
    /// Who stopped it, while it is stopped by someone (`docker stop`, `compose stop`, a control client's
    /// name): cleared when it starts again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_by: Option<String>,
    /// The grace a stop someone asked for gave it, in seconds, when its process did not end within it and was ended
    /// with SIGKILL (`ContainerView::killed_after_secs`): the one record that a stop needed force. Cleared when it
    /// starts again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub killed_after_secs: Option<u32>,
}

/// One wake, kept: of the VM (in `calibration.json`) or of a container from sleep (in its record). Only the last
/// of each is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeRecord {
    /// What asked for it.
    pub cause: String,
    /// Milliseconds from the request until it was ready.
    pub took_ms: u64,
    /// The stages in order, each with its milliseconds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<(String, u64)>,
    /// When it was ready: milliseconds since the Unix epoch.
    pub at_ms: u64,
    /// The client that asked over the control protocol, by its hello's name; none for any other cause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
}

impl WakeRecord {
    /// The wake as the control protocol carries it for a client that connects after the event
    /// (`EngineView::last_wake`, `ContainerView::last_wake`).
    #[must_use]
    pub fn view(&self) -> doze_containers_proto::control::WakeView {
        doze_containers_proto::control::WakeView {
            cause: self.cause.clone(),
            took_ms: self.took_ms,
            stages: self.stages.clone(),
            at_ms: self.at_ms,
            client: self.client.clone(),
        }
    }

    /// The wake as the event log tells it: of `container`, or of the VM.
    #[must_use]
    pub fn told(self, container: Option<String>) -> crate::state::What {
        crate::state::What::Wake {
            cause: self.cause,
            took_ms: self.took_ms,
            stages: self.stages,
            container,
            client: self.client,
        }
    }
}

#[allow(clippy::trivially_copy_pass_by_ref)] // WHY: serde's skip_serializing_if passes a reference
fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// One volume. Its bytes are on the VM's data disk; this is what the agent does not keep.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeRecord {
    /// Its name.
    pub name: String,
    /// Labels.
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    /// Driver options, kept and given back: none, or a folder of the person's that the volume is (`engine/binds/volume.rs`).
    #[serde(default)]
    pub options: BTreeMap<String, String>,
    /// Made for an image's `VOLUME` or a `-v /path`, with a name nobody chose.
    #[serde(default)]
    pub anonymous: bool,
    /// Created at.
    pub created_ms: u64,
    /// Whether the agent has been told to make it. A volume made while the VM sleeps is made in the guest at the
    /// first start that mounts it.
    #[serde(default)]
    pub in_guest: bool,
    /// An anonymous volume of a `--rm` container: it goes with its container, so, like that container's own
    /// record, it is not written to `volumes.json` (three flushes of about 8 ms each on every `docker run --rm` of
    /// an image with a `VOLUME`, postgres among them: at create, at start, at removal). A power cut may lose its
    /// record, and only with the container that would have removed it.
    #[serde(skip)]
    pub ephemeral: bool,
}

/// One network, in name: the guest's networking is not wired to the engine yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkRecord {
    /// Its name.
    pub name: String,
    /// 64 hex digits.
    pub id: String,
    /// `bridge`, `host` or `null`.
    pub driver: String,
    /// Created at.
    pub created_ms: u64,
}
