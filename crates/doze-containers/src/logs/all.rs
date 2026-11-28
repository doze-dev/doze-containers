//! Every container's log: one directory each under the logs directory.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use doze_fs::fs::Fs;

use super::ContainerLog;

/// Every container's log.
pub struct Logs<F: Fs> {
    fs: F,
    root: PathBuf,
    bound: u64,
    open: Mutex<HashMap<String, Arc<ContainerLog<F>>>>,
}

impl<F: Fs> std::fmt::Debug for Logs<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Logs")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

impl<F: Fs> Logs<F> {
    /// The logs under `root`, each bounded to `bound` bytes.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn open(fs: F, root: &Path, bound: u64) -> io::Result<Self> {
        fs.create_dir_all(root)?;
        Ok(Self {
            fs,
            root: root.to_owned(),
            bound,
            open: Mutex::new(HashMap::new()),
        })
    }

    /// The log of one container, made if it has none.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn of(&self, id: &str) -> io::Result<Arc<ContainerLog<F>>> {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(log) = open.get(id) {
            return Ok(Arc::clone(log));
        }
        let log = Arc::new(ContainerLog::open(
            self.fs.clone(),
            &self.root.join(id),
            self.bound,
        )?);
        open.insert(id.to_owned(), Arc::clone(&log));
        Ok(log)
    }

    /// Throws a container's log away.
    ///
    /// # Errors
    /// The disk refuses.
    pub fn remove(&self, id: &str) -> io::Result<()> {
        self.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
        let dir = self.root.join(id);
        self.fs.remove_file(&dir.join("current"))?;
        self.fs.remove_file(&dir.join("previous"))?;
        self.fs.remove_dir(&dir)?;
        Ok(())
    }

    /// Bytes of log on disk, over every container that has a directory here.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        let Ok(entries) = self.fs.list_dir(&self.root) else {
            return 0;
        };
        entries
            .iter()
            .filter(|e| e.is_dir)
            .flat_map(|e| ["current", "previous"].map(|n| self.root.join(&e.name).join(n)))
            .map(|p| self.fs.stat(&p).map_or(0, |s| s.bytes))
            .sum()
    }
}
