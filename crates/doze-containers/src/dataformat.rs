//! The data directory's format: a number in `DATA/FORMAT`, so that an engine never opens data a newer engine wrote.
//!
//! One step back is kept after an update (doze-containers' `PACKAGING.md`, section 11): `install --previous` points
//! the launchd job at the engine before. If the newer engine had changed how it keeps its data, the older one would
//! read it wrongly and could damage it without a word. So each engine writes the format it keeps, and refuses at
//! start, in words, a format above its own. An engine that finds an older format either moves it to its own (a
//! migration, written here when a format changes) or refuses it too; today there is one format, 1.
//!
//! The number moves only when a file the engine keeps changes meaning (the store's layout, the state's records, the
//! data disk): not for a new file an older engine ignores.

use std::path::Path;

/// The format this engine keeps and reads.
pub const DATA_FORMAT: u32 = 1;
/// The file it is written in, in DATA.
pub const FILE: &str = "FORMAT";

/// What [`check`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// The file says this engine's format.
    Same,
    /// No file: a new data directory, or one from before the file existed (format 1). It was written.
    Written,
}

/// Checks DATA's format at start, writing it when there is none. `Err` in words when the data is a newer
/// engine's, or the file is not one this engine wrote.
///
/// # Errors
/// A newer format, a file that does not read as one, or a directory that cannot be written.
pub fn check(data: &Path) -> Result<Found, String> {
    let path = data.join(FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => match parse(&text) {
            Some(n) if n == DATA_FORMAT => Ok(Found::Same),
            Some(n) if n > DATA_FORMAT => Err(format!(
                "the data in {} was written by a newer engine (data format {n}; this engine, {}, reads format \
                 {DATA_FORMAT}): it is not opened, so nothing in it is changed. Start the newer engine again \
                 (`dzc install` or `doze containers install` from its download), or move the data aside to \
                 start afresh with this one",
                data.display(),
                env!("CARGO_PKG_VERSION"),
            )),
            Some(n) => Err(format!(
                "the data in {} is in format {n}, which this engine ({}) cannot move to its own format \
                 {DATA_FORMAT}",
                data.display(),
                env!("CARGO_PKG_VERSION"),
            )),
            None => Err(format!(
                "{} does not say a data format ({:?}): it was not written by an engine",
                path.display(),
                text.trim()
            )),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => write(data).map(|()| Found::Written),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// `1`, with or without a newline.
fn parse(text: &str) -> Option<u32> {
    text.trim().parse().ok()
}

fn write(data: &Path) -> Result<(), String> {
    std::fs::create_dir_all(data).map_err(|e| format!("{}: {e}", data.display()))?;
    let (tmp, path) = (data.join(".FORMAT.new"), data.join(FILE));
    std::fs::write(&tmp, format!("{DATA_FORMAT}\n"))
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("dz-format-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_new_or_older_data_directory_gets_this_format_and_keeps_it() {
        let d = dir("new");
        assert_eq!(check(&d), Ok(Found::Written));
        assert_eq!(std::fs::read_to_string(d.join(FILE)).unwrap(), "1\n");
        assert_eq!(check(&d), Ok(Found::Same));
        // A directory from before the file existed: its contents stay, the file is added.
        let old = dir("old");
        std::fs::create_dir_all(old.join("store")).unwrap();
        assert_eq!(check(&old), Ok(Found::Written));
        assert!(old.join("store").is_dir());
        let _ = (std::fs::remove_dir_all(&d), std::fs::remove_dir_all(&old));
    }

    #[test]
    fn a_newer_engines_data_is_refused_in_words_and_left_as_it_was() {
        let d = dir("newer");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(FILE), "2\n").unwrap();
        let refused = check(&d).unwrap_err();
        assert!(
            refused.contains("written by a newer engine (data format 2"),
            "{refused}"
        );
        assert!(refused.contains("nothing in it is changed"), "{refused}");
        assert_eq!(std::fs::read_to_string(d.join(FILE)).unwrap(), "2\n");
        std::fs::write(d.join(FILE), "0").unwrap();
        assert!(check(&d).unwrap_err().contains("cannot move"));
        std::fs::write(d.join(FILE), "garbage").unwrap();
        assert!(
            check(&d)
                .unwrap_err()
                .contains("does not say a data format")
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
