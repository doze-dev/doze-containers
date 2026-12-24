//! The gates stamp: when `cargo xtask gates` passes, the hash of the tree it checked is written to
//! `<git-dir>/doze-gates-ok`, and `.githooks/pre-push` lets a commit through only if its tree is there.
//!
//! The hash is the tree a commit of the working directory would have: every file git does not ignore, added to a
//! temporary index (the real index and HEAD are not touched). One hash per line, newest last, at most [`KEEP`], so
//! that two branches checked one after the other can both be pushed. Each linked worktree has its own git directory
//! and so its own stamps.
//!
//! The temporary index is a copy of the real one that keeps its modification time. Git trusts an index entry's size
//! and times only when the file is older than the index; a file written in the second the index was written is read
//! again. A copy with a new time loses that: an edit that kept a file's size, made in that second, went unseen, and
//! the tree stamped was the one before the edit.
//!
//! The stamps are replaced whole (a temporary file renamed over them), under a lock, so the hook never reads half a
//! file and two runs that pass together both keep their line.
//!
//! `cargo xtask mac-check` (`mac_check.rs`) stamps the same way in `<git-dir>/doze-mac-ok` ([`MAC`]), which the hook
//! asks for when the change could reach macOS: CI has no macOS job. After the hash its line has what was run, a word
//! each.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

/// A kind of stamp: the file in the git directory that holds its trees (`.githooks/pre-push` reads the same one), and
/// the task that writes it, as its messages name it.
pub(crate) struct Stamp {
    file: &'static str,
    task: &'static str,
}

/// `cargo xtask gates`.
pub(crate) const GATES: Stamp = Stamp {
    file: "doze-gates-ok",
    task: "the gates",
};
/// `cargo xtask mac-check`: the macOS checks, which CI does not run.
pub(crate) const MAC: Stamp = Stamp {
    file: "doze-mac-ok",
    task: "mac-check",
};
#[cfg(test)]
const FILE: &str = GATES.file;
/// How many trees are remembered.
const KEEP: usize = 20;

fn git(dir: &Path, envs: &[(&str, &Path)], args: &[&str]) -> Result<String, String> {
    let mut command = Command::new("git");
    command.current_dir(dir).args(args);
    for (key, value) in envs {
        command.env(key, value);
    }
    let out = command.output().map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!("git {}: {}", args.join(" "), err.trim()))
    }
}

/// The git directory of the checkout `dir` is in (a linked worktree's own one), as an absolute path.
fn git_dir(dir: &Path) -> Result<PathBuf, String> {
    git(dir, &[], &["rev-parse", "--absolute-git-dir"]).map(PathBuf::from)
}

/// A name in `git_dir` no other process, and no other thread of this one, is using: `<prefix>.<pid>.<n>`.
fn own_name(git_dir: &Path, prefix: &str) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    git_dir.join(format!("{prefix}.{}.{n}", std::process::id()))
}

/// The temporary index `tree_hash` adds to; it, and the lock file git keeps beside it while writing, are removed
/// when dropped.
struct TempIndex(PathBuf);

impl TempIndex {
    /// Starts from the real index when there is one: git then hashes only the files that changed since.
    fn new(git_dir: &Path) -> Self {
        let index = Self(own_name(git_dir, "doze-gates-index"));
        // What a killed run with this process id left behind.
        index.remove();
        if copy_index(&git_dir.join("index"), &index.0).is_err() {
            // No real index, or half a copy: git starts from an empty one and hashes every file.
            index.remove();
        }
        index
    }

    fn remove(&self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_added_extension("lock"));
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        self.remove();
    }
}

/// Copies the index `from` to `to` with its modification time, which is what tells git which entries to read again
/// (the module's note). One open file gives both the bytes and the time: git replaces its index by renaming.
fn copy_index(from: &Path, to: &Path) -> io::Result<()> {
    let mut from = File::open(from)?;
    let modified = from.metadata()?.modified()?;
    let mut to = File::create_new(to)?;
    io::copy(&mut from, &mut to)?;
    to.set_modified(modified)
}

/// The hash of the tree a commit of everything in the working directory of `dir` would have.
pub(crate) fn tree_hash(dir: &Path) -> Result<String, String> {
    let top = PathBuf::from(git(dir, &[], &["rev-parse", "--show-toplevel"])?);
    let git_dir = git_dir(dir)?;
    let index = TempIndex::new(&git_dir);
    let env = [("GIT_INDEX_FILE", index.0.as_path())];
    git(&top, &env, &["add", "-A"]).and_then(|_| git(&top, &env, &["write-tree"]))
}

/// What the stamp of `hash` in `stamps` says was run: the words after it on its line. The gates have none.
fn words_of<'a>(stamps: &'a str, hash: &str) -> Vec<&'a str> {
    let line = stamps
        .lines()
        .rev()
        .find(|l| l.split_whitespace().next() == Some(hash));
    line.into_iter()
        .flat_map(|l| l.split_whitespace().skip(1))
        .collect()
}

/// The stamps with `tree` as the newest: on one line, and at most `KEEP` of them. The words `ran` are added to those its
/// line had, so two runs on one tree add up.
fn with_tree(existing: &str, tree: &str, ran: &[String]) -> String {
    let mut line = vec![tree];
    line.extend(words_of(existing, tree));
    for word in ran {
        if !line.contains(&word.as_str()) {
            line.push(word);
        }
    }
    let line = line.join(" ");
    let mut lines: Vec<&str> = existing
        .lines()
        .map(str::trim)
        .filter(|l| {
            l.split_whitespace()
                .next()
                .is_some_and(|first| first != tree)
        })
        .collect();
    lines.push(&line);
    let skip = lines.len().saturating_sub(KEEP);
    let mut text = lines.into_iter().skip(skip).collect::<Vec<_>>().join("\n");
    text.push('\n');
    text
}

/// Records that the tree `tree` passed the checks `kind` stamps for, with the words `ran` (what mac-check ran; the gates
/// have none). One run at a time reads the stamps and replaces
/// them (a lock on `<file>.lock`, which stays), and the replacement is a rename, so a reader sees the old stamps or the
/// new.
pub(crate) fn record(
    dir: &Path,
    kind: &Stamp,
    tree: &str,
    ran: &[String],
) -> Result<PathBuf, String> {
    let git_dir = git_dir(dir)?;
    let file = kind.file;
    let path = git_dir.join(file);
    let lock_path = git_dir.join(format!("{file}.lock"));
    let lock = File::create(&lock_path).map_err(|e| format!("{}: {e}", lock_path.display()))?;
    // Where the filesystem has no locks the rename still keeps the file whole.
    let _ = lock.lock();
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let new = own_name(&git_dir, file);
    std::fs::write(&new, with_tree(&existing, tree, ran))
        .and_then(|()| std::fs::rename(&new, &path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&new);
            format!("{}: {e}", path.display())
        })?;
    Ok(path)
}

/// What this checkout's stamp of `tree` says was run.
pub(crate) fn parts(dir: &Path, kind: &Stamp, tree: &str) -> Vec<String> {
    let stamps = git_dir(dir)
        .and_then(|d| std::fs::read_to_string(d.join(kind.file)).map_err(|e| e.to_string()))
        .unwrap_or_default();
    words_of(&stamps, tree)
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// The files that differ between two trees.
fn changed(dir: &Path, before: &str, after: &str) -> Result<Vec<String>, String> {
    let names = git(dir, &[], &["diff-tree", "-r", "--name-only", before, after])?;
    Ok(names.lines().map(str::to_owned).collect())
}

/// After the checks `kind` stamps for passed: stamps the tree they checked. `before` is the tree when they started; if
/// a file other than `Cargo.lock` (which cargo itself may rewrite) changed while they ran, they did not check one
/// tree, and nothing is stamped. Returns the line to print.
pub(crate) fn stamp(
    dir: &Path,
    kind: &Stamp,
    before: &str,
    ran: &[String],
) -> Result<String, String> {
    let task = kind.task;
    let after = tree_hash(dir)?;
    let moved = changed(dir, before, &after)?;
    if moved.iter().any(|f| f != "Cargo.lock") {
        return Err(format!(
            "files changed while {task} ran ({}): run it again",
            moved.join(", ")
        ));
    }
    record(dir, kind, &after, ran)?;
    let lock = if moved.is_empty() {
        String::new()
    } else {
        format!(" ({task} rewrote Cargo.lock: commit it too)")
    };
    Ok(format!("tree {after} may be pushed{lock}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new repository in a temporary folder with one committed file.
    fn repo(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xtask-stamp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        run(&dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        commit(&dir, "first");
        dir
    }

    fn run(dir: &Path, args: &[&str]) -> String {
        let null = Path::new("/dev/null");
        let env = [("GIT_CONFIG_GLOBAL", null), ("GIT_CONFIG_SYSTEM", null)];
        git(dir, &env, args).unwrap()
    }

    fn commit(dir: &Path, message: &str) {
        run(dir, &["add", "-A"]);
        let who = [
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
        ];
        run(dir, &[&who[..], &["commit", "-q", "-m", message]].concat());
    }

    #[test]
    fn the_newest_tree_is_last_and_none_is_listed_twice() {
        assert_eq!(with_tree("", "aa", &[]), "aa\n");
        assert_eq!(with_tree("aa\nbb\n", "cc", &[]), "aa\nbb\ncc\n");
        assert_eq!(with_tree("aa\nbb\ncc\n", "aa", &[]), "bb\ncc\naa\n");
    }

    #[test]
    fn only_the_last_twenty_trees_are_kept() {
        let mut text = String::new();
        for n in 0..25 {
            text = with_tree(&text, &format!("tree{n}"), &[]);
        }
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), KEEP);
        assert_eq!(lines.first(), Some(&"tree5"));
        assert_eq!(lines.last(), Some(&"tree24"));
    }

    #[test]
    fn the_hash_is_the_tree_a_commit_of_the_working_directory_gets() {
        let dir = repo("tree");
        assert_eq!(
            tree_hash(&dir).unwrap(),
            run(&dir, &["rev-parse", "HEAD^{tree}"])
        );
        // An edit, a new file and a deletion, none of them staged: the real index is left as it was.
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/new.txt"), "new\n").unwrap();
        let hash = tree_hash(&dir.join("sub")).unwrap();
        assert_ne!(hash, run(&dir, &["rev-parse", "HEAD^{tree}"]));
        assert_eq!(run(&dir, &["diff", "--cached", "--name-only"]), "");
        commit(&dir, "second");
        assert_eq!(hash, run(&dir, &["rev-parse", "HEAD^{tree}"]));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The failure this guards against: the tree stamped was the one before an edit, so a push of the commit was
    /// refused (doze's `.githooks/test.sh`, on CI once). Git's own index sees such an edit (the file is as new as the
    /// index, so it is read); a copy of the index with a new time did not. The times are set here, so no clock is
    /// waited for.
    #[test]
    fn an_edit_that_keeps_the_size_in_the_second_the_index_was_written_is_in_the_tree() {
        let dir = repo("racy");
        // The change time cannot be set, so the test repository does not compare it.
        run(&dir, &["config", "core.trustctime", "false"]);
        let file = dir.join("a.txt");
        let index = git_dir(&dir).unwrap().join("index");
        let then =
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        let at = |path: &Path| {
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(then)
                .unwrap();
        };
        // The file, then the index that records it, written in one second.
        at(&file);
        run(&dir, &["update-index", "--refresh"]);
        at(&index);
        let unedited = tree_hash(&dir).unwrap();
        assert_eq!(unedited, run(&dir, &["rev-parse", "HEAD^{tree}"]));
        // The edit, in that same second: "one" to "two", the same size.
        std::fs::write(&file, "two\n").unwrap();
        at(&file);
        let edited = tree_hash(&dir).unwrap();
        assert_ne!(edited, unedited, "the edit was not seen");
        commit(&dir, "second");
        assert_eq!(edited, run(&dir, &["rev-parse", "HEAD^{tree}"]));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_temporary_file_is_left_in_the_git_directory() {
        let dir = repo("left");
        let git_dir = git_dir(&dir).unwrap();
        let before = tree_hash(&dir).unwrap();
        stamp(&dir, &GATES, &before, &[]).unwrap();
        // From a checkout with no index yet, too.
        std::fs::remove_file(git_dir.join("index")).unwrap();
        tree_hash(&dir).unwrap();
        let mut names: Vec<String> = std::fs::read_dir(&git_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("doze-gates"))
            .collect();
        names.sort();
        assert_eq!(names, [FILE.to_string(), format!("{FILE}.lock")]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Many runs that pass at once (two terminals, or the gates of one checkout run twice): every stamp is kept, and a
    /// reader never sees part of a file.
    #[test]
    fn stamps_recorded_together_are_all_kept_and_never_read_half_written() {
        let dir = repo("together");
        let file = git_dir(&dir).unwrap().join(FILE);
        let hash = |i: usize| format!("{i:040x}");
        let whole = |text: &str| {
            text.is_empty() || text.ends_with('\n') && text.lines().all(|l| l.len() == 40)
        };
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                let mut reads = 0;
                while !done.load(Ordering::Relaxed) {
                    let text = std::fs::read_to_string(&file).unwrap_or_default();
                    assert!(whole(&text), "read half a file: {text:?}");
                    reads += 1;
                }
                reads
            });
            let writers: Vec<_> = (0..KEEP)
                .map(|i| {
                    let dir = &dir;
                    scope.spawn(move || record(dir, &GATES, &hash(i), &[]).unwrap())
                })
                .collect();
            for writer in writers {
                writer.join().unwrap();
            }
            done.store(true, Ordering::Relaxed);
            assert!(reader.join().unwrap() > 0);
        });
        let mut kept: Vec<String> = std::fs::read_to_string(&file)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        kept.sort();
        assert_eq!(kept, (0..KEEP).map(hash).collect::<Vec<_>>());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_passing_run_stamps_its_tree_in_the_worktrees_own_git_directory() {
        let dir = repo("stamp");
        let linked = dir.with_extension("linked");
        let _ = std::fs::remove_dir_all(&linked);
        run(
            &dir,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "other",
                linked.to_str().unwrap(),
            ],
        );
        std::fs::write(linked.join("b.txt"), "b\n").unwrap();
        let before = tree_hash(&linked).unwrap();
        assert!(
            stamp(&linked, &GATES, &before, &[])
                .unwrap()
                .contains(&before)
        );
        let file = git_dir(&linked).unwrap().join(FILE);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!("{before}\n")
        );
        assert!(!git_dir(&dir).unwrap().join(FILE).exists());
        std::fs::remove_dir_all(&linked).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn two_runs_on_one_tree_add_up_and_another_tree_starts_empty() {
        let ran = |text: &str| -> Vec<String> { text.split(' ').map(str::to_owned).collect() };
        // A line from before stamps had words holds none.
        let stamps = with_tree("t1\nt2\n", "t1", &ran("macos-check"));
        assert_eq!(stamps, "t2\nt1 macos-check\n");
        assert!(words_of(&stamps, "t2").is_empty() && words_of(&stamps, "t").is_empty());

        let dir = repo("parts");
        let before = tree_hash(&dir).unwrap();
        stamp(&dir, &MAC, &before, &ran("macos-check")).unwrap();
        stamp(&dir, &MAC, &before, &ran("macos-check macos-assets")).unwrap();
        assert_eq!(parts(&dir, &MAC, &before), ["macos-check", "macos-assets"]);
        assert!(parts(&dir, &GATES, &before).is_empty());
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        assert!(parts(&dir, &MAC, &tree_hash(&dir).unwrap()).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_tree_that_moved_under_the_gates_is_not_stamped_unless_only_the_lock_did() {
        let dir = repo("moved");
        let before = tree_hash(&dir).unwrap();
        std::fs::write(dir.join("Cargo.lock"), "lock\n").unwrap();
        assert!(
            stamp(&dir, &GATES, &before, &[])
                .unwrap()
                .contains("Cargo.lock")
        );
        let before = tree_hash(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "edited while the tests ran\n").unwrap();
        assert!(
            stamp(&dir, &GATES, &before, &[])
                .unwrap_err()
                .contains("a.txt")
        );
        let stamps = std::fs::read_to_string(git_dir(&dir).unwrap().join(FILE)).unwrap();
        assert_eq!(stamps.lines().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The hooks' own test (`.githooks/test.sh`): pre-push against real pushes in temporary repositories.
    #[cfg(unix)]
    #[test]
    fn the_hooks_pass_their_shell_test() {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../.githooks/test.sh");
        let out = Command::new("sh").arg(&script).output().unwrap();
        assert!(
            out.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
