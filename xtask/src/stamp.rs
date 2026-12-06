//! The gates stamp: when `cargo xtask gates` passes, the hash of the tree it checked is written to
//! `<git-dir>/doze-gates-ok`, and `.githooks/pre-push` lets a commit through only if its tree is there.
//!
//! The hash is the tree a commit of the working directory would have: every file git does not ignore, added to a
//! temporary index (the real index and HEAD are not touched). One hash per line, newest last, at most [`KEEP`], so
//! that two branches checked one after the other can both be pushed. Each linked worktree has its own git directory
//! and so its own stamps.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The stamp file's name inside the git directory (`.githooks/pre-push` reads the same one).
const FILE: &str = "doze-gates-ok";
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

/// The hash of the tree a commit of everything in the working directory of `dir` would have.
pub(crate) fn tree_hash(dir: &Path) -> Result<String, String> {
    let top = PathBuf::from(git(dir, &[], &["rev-parse", "--show-toplevel"])?);
    let git_dir = git_dir(dir)?;
    let index = git_dir.join(format!("doze-gates-index.{}", std::process::id()));
    // From a copy of the real index, so that git hashes only the files that changed since it was written.
    if std::fs::copy(git_dir.join("index"), &index).is_err() {
        let _ = std::fs::remove_file(&index);
    }
    let env = [("GIT_INDEX_FILE", index.as_path())];
    let tree = git(&top, &env, &["add", "-A"]).and_then(|_| git(&top, &env, &["write-tree"]));
    let _ = std::fs::remove_file(&index);
    tree
}

/// The stamp file's text with `tree` as its newest line: no line twice, at most [`KEEP`] lines.
fn with_tree(existing: &str, tree: &str) -> String {
    let mut lines: Vec<&str> = existing
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && *l != tree)
        .collect();
    lines.push(tree);
    let skip = lines.len().saturating_sub(KEEP);
    let mut text = lines.into_iter().skip(skip).collect::<Vec<_>>().join("\n");
    text.push('\n');
    text
}

/// Records that the tree `tree` passed the gates.
pub(crate) fn record(dir: &Path, tree: &str) -> Result<PathBuf, String> {
    let path = git_dir(dir)?.join(FILE);
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    std::fs::write(&path, with_tree(&existing, tree))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// The files that differ between two trees.
fn changed(dir: &Path, before: &str, after: &str) -> Result<Vec<String>, String> {
    let names = git(dir, &[], &["diff-tree", "-r", "--name-only", before, after])?;
    Ok(names.lines().map(str::to_owned).collect())
}

/// After the gates passed: stamps the tree they checked. `before` is the tree when they started; if a file other than
/// `Cargo.lock` (which cargo itself may rewrite) changed while they ran, they did not check one tree, and nothing is
/// stamped. Returns the line to print.
pub(crate) fn stamp(dir: &Path, before: &str) -> Result<String, String> {
    let after = tree_hash(dir)?;
    let moved = changed(dir, before, &after)?;
    if moved.iter().any(|f| f != "Cargo.lock") {
        return Err(format!(
            "files changed while the gates ran ({}): run them again",
            moved.join(", ")
        ));
    }
    record(dir, &after)?;
    let lock = if moved.is_empty() {
        ""
    } else {
        " (the gates rewrote Cargo.lock: commit it too)"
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
        assert_eq!(with_tree("", "aa"), "aa\n");
        assert_eq!(with_tree("aa\nbb\n", "cc"), "aa\nbb\ncc\n");
        assert_eq!(with_tree("aa\nbb\ncc\n", "aa"), "bb\ncc\naa\n");
    }

    #[test]
    fn only_the_last_twenty_trees_are_kept() {
        let mut text = String::new();
        for n in 0..25 {
            text = with_tree(&text, &format!("tree{n}"));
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
        assert!(stamp(&linked, &before).unwrap().contains(&before));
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
    fn a_tree_that_moved_under_the_gates_is_not_stamped_unless_only_the_lock_did() {
        let dir = repo("moved");
        let before = tree_hash(&dir).unwrap();
        std::fs::write(dir.join("Cargo.lock"), "lock\n").unwrap();
        assert!(stamp(&dir, &before).unwrap().contains("Cargo.lock"));
        let before = tree_hash(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "edited while the tests ran\n").unwrap();
        assert!(stamp(&dir, &before).unwrap_err().contains("a.txt"));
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
