//! The event log: everything that happened, numbered, bounded, and kept across daemon restarts.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};

use doze_containers_proto::StreamTicket;
use doze_containers_proto::control::PullProgress;
use doze_fs::fs::{Fs, FsFile, read_file, write_durably};
use serde::{Deserialize, Serialize};

/// How many events are kept.
pub const KEPT: usize = 1024;
/// Sequence numbers are promised to disk this many at a time, so that a number is never given out twice, power
/// cut or not, without a flush per event.
const RESERVE: u64 = 4096;

/// What happened, in the engine's own terms. A container's event holds its id and not its state: a reader gets
/// the state as it is when it reads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "what")]
pub enum What {
    /// The engine's own state changed (the VM woke or slept).
    Engine,
    /// A container changed.
    Container {
        /// Its id.
        id: String,
    },
    /// A container was removed.
    ContainerRemoved {
        /// Its id.
        id: String,
    },
    /// An exec ended.
    ExecExited {
        /// Its ticket.
        stream: StreamTicket,
        /// Its exit code.
        exit_code: i32,
        /// The container it was a use of; none for the engine's own look.
        container: Option<String>,
    },
    /// A pull moved on.
    Pull(PullProgress),
    /// The VM was woken.
    Wake {
        /// What asked for it.
        cause: String,
        /// Milliseconds until the agent was ready.
        took_ms: u64,
        /// The stages, each with its milliseconds.
        #[serde(default)]
        stages: Vec<(String, u64)>,
        /// The container that was woken from sleep; none for a wake of the VM.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        container: Option<String>,
        /// The control client that asked, if one did.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client: Option<String>,
    },
    /// Something needs the person, or no longer does.
    NeedsYou {
        /// Which condition (`engine/needs.rs`).
        kind: String,
        /// What it is about.
        subject: String,
        /// The sentence and what to do; none when the condition has ended.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fault: Option<doze_containers_proto::Fault>,
        /// The sentence that is taken back, when the condition has ended.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        was: Option<doze_containers_proto::Fault>,
        /// The facts the sentence was made from.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        details: BTreeMap<String, String>,
        /// When the condition began: milliseconds since the Unix epoch.
        #[serde(default)]
        since_ms: u64,
    },
    /// Something only Docker's event stream reports (an image was tagged, a volume was made).
    Other,
    /// An image came or changed, as told then (`engine/stock.rs`).
    Image(doze_containers_proto::control::ImageView),
    /// An image went.
    ImageRemoved {
        /// Its manifest digest.
        digest: doze_oci::Digest,
    },
    /// A volume came or changed, as told then.
    Volume(doze_containers_proto::control::VolumeView),
    /// A volume went.
    VolumeRemoved {
        /// Its name.
        name: String,
    },
    /// The disk's totals or the clean-up's dry run moved, as told then.
    Disk {
        /// The totals.
        disk: doze_containers_proto::control::DiskView,
        /// The dry run.
        reclaimable: doze_containers_proto::control::DiskReclaimView,
    },
}

/// The same happening as Docker's `/events` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerEvent {
    /// `container`, `image`, `volume` or `network`.
    pub kind: String,
    /// `create`, `start`, `die`, `destroy`, `pull`, ...
    pub action: String,
    /// The actor's id.
    pub id: String,
    /// The actor's attributes.
    pub attributes: BTreeMap<String, String>,
}

/// One entry of the log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Happening {
    /// Its number; they only grow.
    pub seq: u64,
    /// When: nanoseconds since the Unix epoch.
    pub at_nanos: u64,
    /// What.
    pub what: What,
    /// Docker's view of it, when Docker has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docker: Option<DockerEvent>,
}

/// The log on disk: `events.log` (one JSON line per event, not flushed: an event lost to a power cut is lost) and
/// `events.seq` (flushed: the first number that has never been promised).
pub struct EventLog<F: Fs> {
    fs: F,
    dir: PathBuf,
    file: F::File,
    end: u64,
    lines: usize,
    kept: VecDeque<Happening>,
    next: u64,
    reserved: u64,
}

impl<F: Fs> std::fmt::Debug for EventLog<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventLog")
            .field("next", &self.next)
            .finish_non_exhaustive()
    }
}

impl<F: Fs> EventLog<F> {
    /// Opens the log in `dir`, reading what is kept.
    ///
    /// # Errors
    /// The disk refuses. A line that does not parse (a torn last write) ends the reading there.
    pub fn open(fs: F, dir: &Path) -> io::Result<Self> {
        let reserved = read_file(&fs, &dir.join("events.seq"))?
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(1);
        let text = read_file(&fs, &dir.join("events.log"))?.unwrap_or_default();
        let mut kept = VecDeque::new();
        let mut end = 0;
        for line in text.split_inclusive(|b| *b == b'\n') {
            let Some(body) = line.strip_suffix(b"\n") else {
                break;
            };
            let Ok(event) = serde_json::from_slice::<Happening>(body) else {
                break;
            };
            end += line.len() as u64;
            kept.push_back(event);
        }
        let (file, _) = fs.open_or_create(&dir.join("events.log"))?;
        file.set_len(end)?;
        let lines = kept.len();
        while kept.len() > KEPT {
            kept.pop_front();
        }
        Ok(Self {
            fs,
            dir: dir.to_owned(),
            file,
            end,
            lines,
            kept,
            next: reserved,
            reserved,
        })
    }

    /// Adds an event and gives it its number.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn append(
        &mut self,
        at_nanos: u64,
        what: What,
        docker: Option<DockerEvent>,
    ) -> io::Result<Happening> {
        if self.next >= self.reserved {
            self.reserved = self.next + RESERVE;
            write_durably(
                &self.fs,
                &self.dir.join("events.seq"),
                self.reserved.to_string().as_bytes(),
            )?;
        }
        let event = Happening {
            seq: self.next,
            at_nanos,
            what,
            docker,
        };
        self.next += 1;
        if self.lines >= KEPT * 2 {
            self.compact()?;
        }
        let mut line = serde_json::to_vec(&event).map_err(io::Error::other)?;
        line.push(b'\n');
        self.file.write_all_at(&line, self.end)?;
        self.end += line.len() as u64;
        self.lines += 1;
        self.kept.push_back(event.clone());
        if self.kept.len() > KEPT {
            self.kept.pop_front();
        }
        Ok(event)
    }

    /// Rewrites the file with only what is kept.
    fn compact(&mut self) -> io::Result<()> {
        let mut text = Vec::new();
        for event in &self.kept {
            serde_json::to_writer(&mut text, event).map_err(io::Error::other)?;
            text.push(b'\n');
        }
        let path = self.dir.join("events.log");
        write_durably(&self.fs, &path, &text)?;
        self.file = self.fs.open_existing(&path)?;
        self.end = text.len() as u64;
        self.lines = self.kept.len();
        Ok(())
    }

    /// The kept events numbered `since` or more, oldest first.
    #[must_use]
    pub fn since(&self, since: u64) -> Vec<Happening> {
        self.kept
            .iter()
            .filter(|e| e.seq >= since)
            .cloned()
            .collect()
    }

    /// The number the next event will get.
    #[must_use]
    pub fn next_seq(&self) -> u64 {
        self.next
    }
}
