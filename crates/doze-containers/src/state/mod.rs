//! The engine's state on disk, through the `doze-fs` seam.
//!
//! ```text
//! <state>/images.json            every image that is wholly here (written whole, tmp + rename + directory flush)
//! <state>/containers/<id>.json   one container each, as last flushed
//! <state>/containers/<id>.run    the same container as last written, not flushed (its moves between running and exited)
//! <state>/volumes.json           what the agent does not keep about volumes: labels, options, who made them
//! <state>/networks.json          networks, in name
//! <state>/garbage.json           containers removed while the VM slept: writable layers to release at the next wake
//! <state>/events.log, events.seq the event log ([`EventLog`])
//! ```
//!
//! Every document is replaced whole by `write_durably`: staged beside itself as `<name>.tmp`, flushed, renamed,
//! and its directory flushed (staged elsewhere, a power cut can lose an acknowledged file: `doze-oci`'s
//! `BlobStore` documents the bug). So after a power cut each document is its old self or its new self. What
//! order the documents are written in is what keeps them consistent with each other and with the blob store:
//! an image's blobs and converted layers are on disk before `images.json` names them, and a container's record
//! is gone before its image may be removed. [`images::settle`] checks the rest at open.
//!
//! A container's moves between running and exited are written without the flushes ([`Store::put_container`]
//! with `durable: false`): after a power cut the VM is gone too, and the record reads as it last was flushed,
//! which the reconcile at start corrects.

mod events;
pub mod images;
mod records;

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use doze_fs::fs::{Fs, FsFile, create_dirs_durably, read_file, write_durably};
use serde::Serialize;
use serde::de::DeserializeOwned;

pub use events::{DockerEvent, EventLog, Happening, KEPT, What};
pub use records::{ContainerRecord, ImageRecord, LayerRecord, NetworkRecord, Phase, VolumeRecord};

/// Everything the engine remembers.
pub struct Store<F: Fs> {
    fs: F,
    root: PathBuf,
    /// Images, in the order they were pulled.
    pub images: Vec<ImageRecord>,
    /// Containers by id.
    pub containers: BTreeMap<String, ContainerRecord>,
    /// Volumes by name.
    pub volumes: BTreeMap<String, VolumeRecord>,
    /// Networks by name.
    pub networks: BTreeMap<String, NetworkRecord>,
    /// Networks, addresses in use and published ports: `doze-runspec`'s own state, kept as it is.
    pub net: NetBook,
    /// Containers removed while the VM slept, whose writable layers are still on its data disk: released at
    /// the next wake.
    pub garbage: Vec<Garbage>,
    /// The event log.
    pub events: EventLog<F>,
}

/// The network state as it is written down.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct NetBook {
    /// Networks, endpoints of running containers, published ports.
    pub state: doze_runspec::net::NetState,
    /// Where the next unnamed host port of each protocol comes from.
    #[serde(default)]
    pub cursor: doze_runspec::net::PortCursor,
    /// When each network was made: milliseconds since the Unix epoch, by name.
    #[serde(default)]
    pub created: BTreeMap<String, u64>,
}

/// A removed container's leftovers in the guest.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Garbage {
    /// The container's id.
    pub id: String,
    /// The layer files its root was made of, in case the agent must prepare it again to release it.
    pub layers: Vec<String>,
}

impl<F: Fs> std::fmt::Debug for Store<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

fn load<F: Fs, T: DeserializeOwned + Default>(fs: &F, path: &Path) -> io::Result<T> {
    match read_file(fs, path)? {
        None => Ok(T::default()),
        Some(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| io::Error::other(format!("{}: {e}", path.display()))),
    }
}

fn save<F: Fs, T: Serialize>(fs: &F, path: &Path, value: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    write_durably(fs, path, &bytes)
}

impl<F: Fs> Store<F> {
    /// Opens the state under `root`, making it if need be and clearing what a crash left half-written.
    ///
    /// # Errors
    /// The disk refuses, or a document is not what this engine wrote.
    pub fn open(fs: F, root: &Path) -> io::Result<Self> {
        let containers_dir = root.join("containers");
        create_dirs_durably(&fs, &containers_dir)?;
        for entry in fs.list_dir(root)? {
            if entry.name.ends_with(".tmp") {
                fs.remove_file(&root.join(&entry.name))?;
            }
        }
        let mut containers = BTreeMap::new();
        let names: Vec<String> = fs
            .list_dir(&containers_dir)?
            .into_iter()
            .map(|e| e.name)
            .collect();
        for name in &names {
            let path = containers_dir.join(name);
            let Some(id) = name.strip_suffix(".json") else {
                if !name.ends_with(".run") || !names.contains(&name.replace(".run", ".json")) {
                    fs.remove_file(&path)?;
                }
                continue;
            };
            let record: Option<ContainerRecord> = load(&fs, &path)?;
            // What was written since the last flush, if it survived whole: it was never flushed, so after a
            // power cut it may be missing, short or zeros, and then the flushed record is the truth.
            let later = read_file(&fs, &containers_dir.join(format!("{id}.run")))?
                .and_then(|bytes| serde_json::from_slice::<ContainerRecord>(&bytes).ok())
                .filter(|later| later.id == id);
            if let Some(record) = later.or(record) {
                containers.insert(record.id.clone(), record);
            }
        }
        Ok(Self {
            images: load(&fs, &root.join("images.json"))?,
            volumes: load(&fs, &root.join("volumes.json"))?,
            networks: load(&fs, &root.join("networks.json"))?,
            garbage: load(&fs, &root.join("garbage.json"))?,
            net: Self::load_net(&fs, root)?,
            events: EventLog::open(fs.clone(), root)?,
            containers,
            fs,
            root: root.to_owned(),
        })
    }

    /// Writes the images.
    ///
    /// # Errors
    /// The disk refuses; the document on disk is then the one before.
    pub fn save_images(&self) -> io::Result<()> {
        save(&self.fs, &self.root.join("images.json"), &self.images)
    }

    /// Writes the volumes.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn save_volumes(&self) -> io::Result<()> {
        save(&self.fs, &self.root.join("volumes.json"), &self.volumes)
    }

    /// Writes the networks.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn save_networks(&self) -> io::Result<()> {
        save(&self.fs, &self.root.join("networks.json"), &self.networks)
    }

    /// The network state: what was written last if it survived whole (`net.run`, not flushed: endpoints come
    /// and go with every container), else what was last flushed (`net.json`), else a fresh one.
    fn load_net(fs: &F, root: &Path) -> io::Result<NetBook> {
        let soft = read_file(fs, &root.join("net.run"))?
            .and_then(|b| serde_json::from_slice::<NetBook>(&b).ok());
        if let Some(book) = soft {
            return Ok(book);
        }
        match read_file(fs, &root.join("net.json"))? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
            None => Ok(NetBook {
                state: doze_runspec::net::NetState::new(),
                ..NetBook::default()
            }),
        }
    }

    /// Writes the network state. `durable` for what must survive a power cut (a network made or removed);
    /// without, for the endpoints of containers, which a power cut ends anyway.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn save_net(&self, durable: bool) -> io::Result<()> {
        let bytes = serde_json::to_vec(&self.net).map_err(io::Error::other)?;
        if durable {
            write_durably(&self.fs, &self.root.join("net.json"), &bytes)?;
            self.fs.remove_file(&self.root.join("net.run"))?;
            return Ok(());
        }
        let tmp = self.root.join("net.run.part");
        let (file, _) = self.fs.open_or_create(&tmp)?;
        file.set_len(0)?;
        file.write_all_at(&bytes, 0)?;
        self.fs.rename(&tmp, &self.root.join("net.run"))
    }

    /// Writes the list of leftovers.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn save_garbage(&self) -> io::Result<()> {
        save(&self.fs, &self.root.join("garbage.json"), &self.garbage)
    }

    fn container_path(&self, id: &str) -> PathBuf {
        self.root.join("containers").join(format!("{id}.json"))
    }

    /// Keeps a container's record, in memory and on disk. `durable` flushes it (a create, a rename, an update);
    /// without, the record is written beside the flushed one (`<id>.run`) and not flushed: a power cut may lose
    /// it or tear it, and the open then reads the flushed one.
    ///
    /// # Errors
    /// The disk refuses; memory then still holds the new record.
    pub fn put_container(&mut self, record: ContainerRecord, durable: bool) -> io::Result<()> {
        let path = self.container_path(&record.id);
        let soft = path.with_extension("run");
        let bytes = serde_json::to_vec(&record).map_err(io::Error::other)?;
        let known = self.containers.insert(record.id.clone(), record).is_some();
        if durable || !known {
            write_durably(&self.fs, &path, &bytes)?;
            self.fs.remove_file(&soft)?;
            return Ok(());
        }
        let tmp = path.with_extension("run.tmp");
        let (file, _) = self.fs.open_or_create(&tmp)?;
        file.set_len(0)?;
        file.write_all_at(&bytes, 0)?;
        self.fs.rename(&tmp, &soft)
    }

    /// Forgets a container, durably.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn remove_container(&mut self, id: &str) -> io::Result<()> {
        self.containers.remove(id);
        let path = self.container_path(id);
        self.fs.remove_file(&path.with_extension("run"))?;
        self.fs.remove_file(&path)?;
        self.fs.sync_dir(&self.root.join("containers"))
    }

    /// The file system this state is on.
    #[must_use]
    pub fn fs(&self) -> &F {
        &self.fs
    }
}
