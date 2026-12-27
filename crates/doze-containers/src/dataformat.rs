//! The data directory's format: a number in `DATA/FORMAT`, so that an engine never opens data a newer engine wrote.
//!
//! One step back is kept after an update (docs/architecture.md): `install --previous` points
//! the launchd job at the engine before. If the newer engine had changed how it keeps its data, the older one would
//! read it wrongly and could damage it without a word. So each engine writes the format it keeps, and refuses at
//! start, in words, a format above its own. An engine that finds an older format either moves it to its own (a
//! migration, written here when a format changes) or refuses it too.
//!
//! | format | |
//! |---|---|
//! | 1 | what a data directory begins with |
//! | 2 | it holds something that an engine of format 1 would misread ([`raise`]): a volume that is a folder of the person's, whose options it takes and does not use, so that it would start containers on an empty volume on its own disk; or a container set aside (`state/aside.rs`), whose files it would delete as those of a removed one |
//!
//! This engine reads both. Data with neither is in 1, open to the engine before: at a start with neither left, it goes
//! back to 1 ([`fit`]). Only the daemon reads the number; the agent and the VM helper, of whatever version, do not.
//!
//! The number moves only when a file the engine keeps changes meaning (the store's layout, the state's records, the
//! data disk): not for a new file an older engine ignores.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use doze_fs::fs::{Fs, RealFs, create_dirs_durably, read_file, write_durably};

/// The highest format this engine reads.
pub const DATA_FORMAT: u32 = 2;
/// What a new data directory is in, and one from before the file existed.
const FIRST: u32 = 1;
/// The file it is written in, in DATA.
pub const FILE: &str = "FORMAT";

/// One raise at a time: two would write the same second file, and one's rename would take it from under the other.
static RAISING: Mutex<()> = Mutex::new(());

/// What [`check`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// The file says a format this engine reads.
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
        // What a power cut left of a file that was not flushed. It says nothing, so the higher one is taken: the start puts
        // it back to 1 once it has seen that nothing needs it (`fit`).
        Ok(text) if text.trim_matches('\0').is_empty() => {
            eprintln!(
                "{} was empty, as a power cut leaves a file: its number is found anew from what the data holds",
                path.display()
            );
            write(&RealFs, data, DATA_FORMAT).map(|()| Found::Written)
        }
        Ok(text) => match parse(&text) {
            Some(n) if (FIRST..=DATA_FORMAT).contains(&n) => Ok(Found::Same),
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
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            write(&RealFs, data, FIRST).map(|()| Found::Written)
        }
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// `1`, with or without a newline.
fn parse(text: &str) -> Option<u32> {
    text.trim().parse().ok()
}

/// At the start, before anything is served: DATA's format for what it holds now, `held` being whether that is something an
/// engine of format 1 would misread. It goes back to 1 only here, where nothing can be making such a thing meanwhile. 2 is
/// always safe, so a disk that refuses the 1 (a full one) does not keep the engine from starting: the next start tries.
///
/// # Errors
/// The disk refuses what has to be 2.
pub fn fit<F: Fs>(fs: &F, data: &Path, held: bool) -> Result<(), String> {
    // Not under the lock, which `raise` takes: nothing else runs yet.
    if held {
        return raise(fs, data);
    }
    match read(fs, data)? {
        Some(DATA_FORMAT) => {
            if let Err(why) = write(fs, data, FIRST) {
                eprintln!("doze-containerd: the data stays in format {DATA_FORMAT} for now: {why}");
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn read<F: Fs>(fs: &F, data: &Path) -> Result<Option<u32>, String> {
    let path = data.join(FILE);
    let bytes = read_file(fs, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(bytes.and_then(|bytes| parse(&String::from_utf8_lossy(&bytes))))
}

/// Moves DATA to format 2, if it is not in it yet: before the first thing is kept that an engine of format 1 would
/// misread.
///
/// # Errors
/// The disk refuses.
pub fn raise<F: Fs>(fs: &F, data: &Path) -> Result<(), String> {
    let _one = RAISING.lock().unwrap_or_else(PoisonError::into_inner);
    if read(fs, data)?.is_some_and(|n| n >= DATA_FORMAT) {
        return Ok(());
    }
    write(fs, data, DATA_FORMAT)
}

/// Flushed, with its folder: a file that names no format after a power cut would keep the engine from its data.
fn write<F: Fs>(fs: &F, data: &Path, format: u32) -> Result<(), String> {
    create_dirs_durably(fs, data).map_err(|e| format!("{}: {e}", data.display()))?;
    let path = data.join(FILE);
    write_durably(fs, &path, format!("{format}\n").as_bytes())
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
    fn the_format_survives_a_power_cut_once_it_is_written() {
        use doze_fs::sim::{Cut, DataCut, NameCut, SimFs};
        for (data, names) in [
            (DataCut::Drop, NameCut::Durable),
            (DataCut::Zero, NameCut::Volatile),
        ] {
            let fs = SimFs::new();
            write(&fs, Path::new("/data"), FIRST).unwrap();
            let after = fs.power_cut(Cut {
                data,
                names,
                seed: 1,
            });
            let kept = doze_fs::fs::read_file(&after, Path::new("/data/FORMAT")).unwrap();
            assert_eq!(kept.as_deref(), Some(&b"1\n"[..]), "{data:?}");
        }
    }

    /// Starts and creates raise it from threads of their own, and each writes the file by the same second name.
    #[test]
    fn raised_by_many_at_once_it_is_raised() {
        let d = dir("many");
        for _ in 0..50 {
            write(&RealFs, &d, FIRST).unwrap();
            let gate = std::sync::Barrier::new(3);
            std::thread::scope(|scope| {
                for _ in 0..3 {
                    scope.spawn(|| {
                        gate.wait();
                        raise(&RealFs, &d).unwrap();
                    });
                }
            });
            assert_eq!(read(&RealFs, &d), Ok(Some(2)));
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Engines before wrote it with no flush: an empty file, or zeros, kept the engine from its data at every start. What it
    /// said is not known, so it is 2 until the start has looked at what there is ([`fit`]).
    #[test]
    fn a_format_file_a_power_cut_emptied_is_written_again() {
        for left in ["", "\0\0"] {
            let d = dir("torn");
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join(FILE), left).unwrap();
            assert_eq!(check(&d), Ok(Found::Written));
            assert_eq!(std::fs::read_to_string(d.join(FILE)).unwrap(), "2\n");
            fit(&RealFs, &d, false).unwrap();
            assert_eq!(std::fs::read_to_string(d.join(FILE)).unwrap(), "1\n");
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// 2 where 1 would do costs a way back; an engine that does not start on a full disk costs everything.
    #[test]
    fn a_full_disk_does_not_keep_the_number_from_staying() {
        let (fs, d) = (doze_fs::sim::SimFs::new(), Path::new("/data"));
        fs.create_dir(d).unwrap();
        write(&fs, d, DATA_FORMAT).unwrap();
        fs.set_capacity(Some(0));
        assert_eq!(fit(&fs, d, false), Ok(()));
        assert_eq!(read(&fs, d), Ok(Some(DATA_FORMAT)));
        fs.set_capacity(None);
        write(&fs, d, FIRST).unwrap();
        fs.set_capacity(Some(0));
        assert!(fit(&fs, d, true).is_err());
    }

    #[test]
    fn a_newer_engines_data_is_refused_in_words_and_left_as_it_was() {
        let d = dir("newer");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(FILE), "3\n").unwrap();
        let refused = check(&d).unwrap_err();
        assert!(
            refused.contains("written by a newer engine (data format 3"),
            "{refused}"
        );
        assert!(refused.contains("nothing in it is changed"), "{refused}");
        assert_eq!(std::fs::read_to_string(d.join(FILE)).unwrap(), "3\n");
        // One that was raised is this engine's own, and stays so.
        std::fs::write(d.join(FILE), "1\n").unwrap();
        raise(&RealFs, &d).unwrap();
        raise(&RealFs, &d).unwrap();
        assert_eq!(std::fs::read_to_string(d.join(FILE)).unwrap(), "2\n");
        assert_eq!(check(&d), Ok(Found::Same));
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
