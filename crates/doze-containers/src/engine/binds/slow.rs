//! The one thing said when a folder is bound that will be slow: many small files, from the Mac.
//!
//! Through the VM's file-sharing device every open and stat of a file is a question to the Mac. Measured on a
//! real VM (docs/port/containers/STATUS.md, "Bind mounts from the Mac"): unpacking or reading 10,000 small
//! files in a bound folder takes about 50 times as long as in a named volume; one large file, 2 to 4 times.
//! A folder is counted at create, up to [`MANY`] entries and [`PATIENCE`], and what is said goes into the
//! create answer's `Warnings`, which the docker CLI prints. Nothing is refused. Folders macOS guards with a
//! privacy prompt (Desktop, Documents, Downloads, volumes) are never counted.

use std::path::Path;
use std::time::{Duration, Instant};

use doze_runspec::{ContainerRequest, Mount};

/// From how many files and folders a bound tree is said to be slow.
pub(crate) const MANY: usize = 10_000; // the warning says "10,000"
/// The longest the count may take; a tree not counted by then is not spoken of.
const PATIENCE: Duration = Duration::from_millis(100);
/// Folders that tools fill with many small files: the first one found at the top is named in the example.
const HEAVY: [&str; 5] = ["node_modules", "vendor", "target", ".venv", "build"];

/// Whether `dir` holds more than `most` entries: `None` when the count ran out of time, or the folder is one
/// macOS asks the person about (those inside it are passed over).
fn many(dir: &Path, most: usize, patience: Duration) -> Option<bool> {
    // Never a folder macOS would ask the person about: a count is not worth a privacy prompt.
    if super::rule::asked_for(dir) {
        return None;
    }
    let began = Instant::now();
    let (mut seen, mut todo) = (0_usize, vec![dir.to_path_buf()]);
    while let Some(next) = todo.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > most {
                return Some(true);
            }
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) && !super::rule::asked_for(&path) {
                todo.push(path);
            }
        }
        if began.elapsed() > patience {
            return None;
        }
    }
    Some(false)
}

/// The words for one slow bind.
fn warning(source: &str, target: &str) -> String {
    let heavy = HEAVY
        .iter()
        .find(|name| Path::new(source).join(name).is_dir())
        .unwrap_or(&"node_modules");
    let at = format!("{}/{heavy}", target.trim_end_matches('/'));
    format!(
        "{source} holds more than 10,000 files and is bound from the Mac: work on many small files there is about 50 times slower than in a named volume (measured: unpacking and reading 10,000 files). Keep the source bound and put the folders tools fill in a volume, for example: -v deps:{at}"
    )
}

/// What to say of a request's binds on a Mac: one sentence for each bound folder with a great many files.
pub(crate) fn warnings(request: &ContainerRequest) -> Vec<String> {
    let slow = |mount: &Mount| match mount {
        Mount::Bind { source, target, .. }
            if many(Path::new(source), MANY, PATIENCE) == Some(true) =>
        {
            Some(warning(source, target))
        }
        _ => None,
    };
    request.mounts.iter().filter_map(slow).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn tree(name: &str, files: usize) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("doze-slow-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for n in 0..files {
            let dir = root.join("node_modules").join(format!("p{}", n / 50));
            if n % 50 == 0 {
                std::fs::create_dir_all(&dir).unwrap();
            }
            std::fs::write(dir.join(format!("f{n}")), "x").unwrap();
        }
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn a_tree_is_many_only_past_the_line_and_the_count_stops_there() {
        let root = tree("line", 300);
        // 300 files, 6 folders and node_modules itself: 307 entries.
        assert_eq!(many(&root, 307, Duration::from_secs(5)), Some(false));
        assert_eq!(many(&root, 306, Duration::from_secs(5)), Some(true));
        assert_eq!(
            many(&root.join("none"), 1, Duration::from_secs(5)),
            Some(false)
        );
        assert_eq!(
            many(&root, 1_000_000, Duration::ZERO),
            None,
            "out of time: nothing said"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_warning_names_the_folder_the_volume_and_the_measured_cost() {
        let root = tree("words", 1);
        let source = root.display().to_string();
        let said = warning(&source, "/app/");
        assert!(
            said.starts_with(&format!("{source} holds more than 10,000 files")),
            "{said}"
        );
        assert!(
            said.contains("about 50 times slower than in a named volume"),
            "{said}"
        );
        assert!(said.ends_with("-v deps:/app/node_modules"), "{said}");
        std::fs::create_dir_all(root.join("vendor")).unwrap();
        std::fs::remove_dir_all(root.join("node_modules")).unwrap();
        assert!(warning(&source, "/srv").ends_with("-v deps:/srv/vendor"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_small_folder_a_file_and_a_volume_are_not_spoken_of() {
        let root = tree("quiet", 20);
        let file = root.join("node_modules/p0/f0").display().to_string();
        let request = ContainerRequest {
            mounts: vec![
                Mount::Bind {
                    source: root.display().to_string(),
                    target: "/a".into(),
                    read_only: false,
                    propagation: None,
                },
                Mount::Bind {
                    source: file,
                    target: "/f".into(),
                    read_only: true,
                    propagation: None,
                },
                Mount::Volume {
                    name: Some("v".into()),
                    target: "/v".into(),
                    read_only: false,
                    nocopy: false,
                    subpath: None,
                },
            ],
            ..ContainerRequest::default()
        };
        assert!(warnings(&request).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
