//! The engine's state on disk, through the `doze-fs` seam.
//!
//! ```text
//! <state>/images.json            every image that is wholly here (written whole, tmp + rename + directory flush)
//! <state>/containers/<id>.json   one container each, as last flushed
//! <state>/containers/<id>.run    the same container as last written, not flushed (its moves between running and exited);
//!                                 for a `--rm` container, the only record: a power cut may lose it, and only it
//! <state>/damaged/               records of containers that did not read, set aside with what is known of them kept
//! <state>/no-records             there while a guest that ran at the open of a state with no container's record is not asked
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

mod aside;
mod events;
pub mod images;
mod records;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use doze_fs::fs::{Fs, FsFile, create_dirs_durably, read_file, write_durably};
use serde::Serialize;
use serde::de::DeserializeOwned;

pub use aside::Aside;
pub use events::{DockerEvent, EventLog, Happening, KEPT, What};
pub use records::{
    COMMITTED, ContainerRecord, ImageRecord, LOADED, LayerRecord, NetworkRecord, Phase,
    VolumeRecord, WakeRecord,
};

/// Everything the engine remembers.
pub struct Store<F: Fs> {
    fs: F,
    root: PathBuf,
    /// Images, in the order they were pulled.
    pub images: Vec<ImageRecord>,
    /// Containers by id.
    pub containers: BTreeMap<String, ContainerRecord>,
    /// Containers whose record did not read. What they use is not known, so nothing is thrown away as unused.
    pub aside: Vec<Aside>,
    /// There was no container's record at the open: either there are no containers, or their records are lost. True until
    /// a guest that runs has been asked what it holds ([`Store::records_settled`]).
    pub no_records: bool,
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
    /// When a container last mounted each volume (milliseconds since the Unix epoch): written when a container
    /// that mounted it is removed, to `volumes.run`, not flushed (a time for a person; a power cut may lose it).
    pub volume_used: BTreeMap<String, u64>,
    /// Containers never written durably (`--rm` ones: only their unflushed `<id>.run`): their removal needs no
    /// flush either.
    soft_only: BTreeSet<String>,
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
    /// Its anonymous volumes that went with it (`rm -v`, `--rm`) and that no other container uses.
    #[serde(default)]
    pub volumes: Vec<String>,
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

/// Replaces a document whole without flushing it: for what may be lost to a power cut (a cache, a measurement).
/// Staged as `<name>.part` and renamed, so a reader sees the old document or the new one, never a mix; after a
/// power cut it may be the old one, or neither.
///
/// # Errors
/// The disk refuses.
pub fn write_soft<F: Fs>(fs: &F, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let part = path.with_extension("part");
    let (file, _) = fs.open_or_create(&part)?;
    file.set_len(0)?;
    file.write_all_at(bytes, 0)?;
    fs.rename(&part, path)
}

/// The records in `containers/` by id, and which of them were never written durably. One that does not read is set aside.
fn load_containers<F: Fs>(
    fs: &F,
    root: &Path,
) -> io::Result<(BTreeMap<String, ContainerRecord>, BTreeSet<String>)> {
    let containers_dir = root.join("containers");
    let mut containers = BTreeMap::new();
    let names: Vec<String> = fs
        .list_dir(&containers_dir)?
        .into_iter()
        .map(|e| e.name)
        .collect();
    let mut soft_only = BTreeSet::new();
    for name in &names {
        let path = containers_dir.join(name);
        let Some(id) = name.strip_suffix(".json") else {
            // A `--rm` container's only record: kept if it survived whole, else it is gone (never half-made).
            let alone = name
                .strip_suffix(".run")
                .filter(|id| !names.contains(&format!("{id}.json")));
            let whole = alone.and_then(|id| {
                read_file(fs, &path)
                    .ok()
                    .flatten()
                    .and_then(|bytes| serde_json::from_slice::<ContainerRecord>(&bytes).ok())
                    .filter(|r| r.id == id && r.auto_remove)
            });
            if let Some(record) = whole {
                soft_only.insert(record.id.clone());
                containers.insert(record.id.clone(), record);
            } else if !name.ends_with(".run") || alone.is_some() {
                fs.remove_file(&path)?;
            }
            continue;
        };
        let bytes = read_file(fs, &path)?;
        let record: Option<ContainerRecord> =
            bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        // What was written since the last flush, if it survived whole: it was never flushed, so after a
        // power cut it may be missing, short or zeros, and then the flushed record is the truth.
        let later = read_file(fs, &containers_dir.join(format!("{id}.run")))?
            .and_then(|bytes| serde_json::from_slice::<ContainerRecord>(&bytes).ok())
            .filter(|later| later.id == id);
        if let Some(record) = later.or(record) {
            containers.insert(record.id.clone(), record);
        } else {
            aside::set_aside(fs, root, id)?;
        }
    }
    Ok((containers, soft_only))
}

impl<F: Fs> Store<F> {
    /// Opens the state under `root`, making it if need be and clearing what a crash left half-written.
    ///
    /// # Errors
    /// The disk refuses, or a document is not what this engine wrote.
    pub fn open(fs: F, root: &Path) -> io::Result<Self> {
        let containers_dir = root.join("containers");
        let new =
            matches!(fs.list_dir(&containers_dir), Err(e) if e.kind() == io::ErrorKind::NotFound);
        create_dirs_durably(&fs, &containers_dir)?;
        for entry in fs.list_dir(root)? {
            if entry.name.ends_with(".tmp") {
                fs.remove_file(&root.join(&entry.name))?;
            }
        }
        let (containers, soft_only) = load_containers(&fs, root)?;
        // The last container removed leaves none either, but in a directory where images were: nothing is lost then.
        let bare = new || read_file(&fs, &root.join("images.json"))?.is_none();
        let no_records = (containers.is_empty() && bare) || aside::is_doubted(&fs, root)?;
        Ok(Self {
            no_records,
            images: aside::whole(
                &fs,
                &root.join("images.json"),
                "images are then pulled or built again; containers and volumes stay",
            )?,
            volumes: aside::whole(
                &fs,
                &root.join("volumes.json"),
                "a container that names a volume then finds its data again, but the volumes' labels and options are lost",
            )?,
            aside: aside::known(&fs, root)?,
            networks: aside::whole(
                &fs,
                &root.join("networks.json"),
                "networks are then made again by what uses them",
            )?,
            garbage: aside::whole(
                &fs,
                &root.join("garbage.json"),
                "what removed containers left then stays on the disk",
            )?,
            net: Self::load_net(&fs, root)?,
            // Never flushed: what does not read whole is nothing.
            volume_used: read_file(&fs, &root.join("volumes.run"))?
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default(),
            events: EventLog::open(fs.clone(), root)?,
            containers,
            fs,
            root: root.to_owned(),
            soft_only,
        })
    }

    /// Notes containers with files and no record: their things are kept, as those of a damaged record are.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn records_lost(&mut self, ids: &[String]) -> io::Result<()> {
        aside::note_lost(&self.fs, &self.root, ids)?;
        self.aside = aside::known(&self.fs, &self.root)?;
        Ok(())
    }

    /// Whether files of a container that has no record are to be kept: not those of one that was removed, whose release is
    /// noted, nor those kept already.
    #[must_use]
    pub fn lost(&self, id: &str) -> bool {
        !self.containers.contains_key(id)
            && self.garbage.iter().all(|g| g.id != id)
            && self.aside.iter().all(|a| a.id != id)
    }

    /// Looks again at what is set aside: a person may have put a record back, or thrown one away.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn look_aside(&mut self) -> io::Result<&[Aside]> {
        self.aside = aside::known(&self.fs, &self.root)?;
        Ok(&self.aside)
    }

    /// A container set aside is removed: what is left of its record goes.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn aside_over(&mut self, id: &str) -> io::Result<()> {
        aside::over(&self.fs, &self.root, id)?;
        self.aside.retain(|a| a.id != id);
        Ok(())
    }

    /// A guest runs, and there is no record of any container: kept in a file until that guest has been asked, whatever
    /// is created meanwhile and however often the engine starts.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn doubt_records(&self) -> io::Result<()> {
        aside::doubt(&self.fs, &self.root)
    }

    /// What the guest held without a record is noted: from here on, what has no record was removed.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn records_settled(&mut self) -> io::Result<()> {
        if std::mem::take(&mut self.no_records) {
            self.fs.remove_file(&self.root.join(aside::DOUBT))?;
        }
        Ok(())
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
        let kept: BTreeMap<&String, &VolumeRecord> =
            self.volumes.iter().filter(|(_, v)| !v.ephemeral).collect();
        save(&self.fs, &self.root.join("volumes.json"), &kept)
    }

    /// Notes that a container had each of `names` mounted until `at_ms`; a later time already noted stays. Only
    /// the times of volumes that still exist are kept.
    pub fn volumes_used(&mut self, names: &[String], at_ms: u64) {
        for name in names {
            let last = self.volume_used.entry(name.clone()).or_default();
            *last = (*last).max(at_ms);
        }
        self.save_volume_used();
    }

    /// A volume is gone: so is when it was last used (a new volume of its name was never used).
    pub fn volume_gone(&mut self, name: &str) {
        if self.volume_used.remove(name).is_some() {
            self.save_volume_used();
        }
    }

    fn save_volume_used(&mut self) {
        self.volume_used
            .retain(|name, _| self.volumes.contains_key(name));
        if let Ok(bytes) = serde_json::to_vec(&self.volume_used) {
            let _ = write_soft(&self.fs, &self.root.join("volumes.run"), &bytes);
        }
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
        self.write_beside(&self.root.join("net.run"), "run.part", &bytes)?;
        if durable {
            write_durably(&self.fs, &self.root.join("net.json"), &bytes)?;
            self.fs.remove_file(&self.root.join("net.run"))?;
        }
        Ok(())
    }

    /// Writes the unflushed document that is read before its flushed one, at `path`. A flushed write goes through here
    /// too, first: the removal of the unflushed one is not flushed, so a power cut can bring its name back, and what
    /// comes back must not be older than what was flushed. The flush of the folder that ends `write_durably` settles
    /// which file has the name; its contents are the same, or do not read whole.
    fn write_beside(&self, path: &Path, staged: &str, bytes: &[u8]) -> io::Result<()> {
        let tmp = path.with_extension(staged);
        let (file, _) = self.fs.open_or_create(&tmp)?;
        file.set_len(0)?;
        file.write_all_at(bytes, 0)?;
        self.fs.rename(&tmp, path)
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
        let auto_remove = record.auto_remove;
        let known = self.containers.insert(record.id.clone(), record).is_some();
        // A new record is flushed (an acknowledged create survives a power cut), except a `--rm` one: it is gone
        // after it runs anyway, and a power cut may lose it. Flushing it cost its create 8 ms (two
        // F_FULLFSYNC) and its removal 4 ms more.
        let id = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if durable || (!known && !auto_remove) {
            if known {
                self.write_beside(&soft, "run.tmp", &bytes)?;
            }
            write_durably(&self.fs, &path, &bytes)?;
            self.fs.remove_file(&soft)?;
            self.soft_only.remove(&id);
            return Ok(());
        }
        if !known {
            self.soft_only.insert(id);
        }
        self.write_beside(&soft, "run.tmp", &bytes)
    }

    /// Forgets a container, durably (one written only unflushed, without a flush).
    ///
    /// # Errors
    /// The disk refuses.
    pub fn remove_container(&mut self, id: &str) -> io::Result<()> {
        let path = self.container_path(id);
        self.fs.remove_file(&path.with_extension("run"))?;
        self.fs.remove_file(&path)?;
        // Not before its file: the next open would bring back one that is gone here.
        self.containers.remove(id);
        // One never written durably has nothing durable to take back: a power cut before its removal reaches the
        // disk only brings back a `--rm` container the next open may find (and then removes as it ended).
        if self.soft_only.remove(id) {
            return Ok(());
        }
        self.fs.sync_dir(&self.root.join("containers"))
    }

    /// The file system this state is on.
    #[must_use]
    pub fn fs(&self) -> &F {
        &self.fs
    }
}
