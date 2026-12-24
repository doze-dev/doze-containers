//! `cargo xtask mac-check` (`just mac-check`): what CI's macOS jobs ran, on this Mac. CI has no macOS job for any event
//! since 2026-12-24 (the owner's call: GitHub rarely has a Mac runner free), so this is the only thing that checks a
//! change on macOS before a release builds it. The parts are in `mac_parts.rs`.
//!
//! By default it runs what the change needs: the planner (`bun tools/ci-plan/plan.ts --mac-checks`) reads the working
//! tree against `origin/main` and names the parts, as it did for the jobs. `--all` runs every part
//! whole: for `main` before a release.
//!
//! What passed is stamped beside the tree in `<git-dir>/doze-mac-ok` (`stamp.rs`), in the planner's own words: `macos-check`
//! is that part whole, and `all` is `--all`. `.githooks/pre-push` asks the planner again and lets a
//! tree through only when its stamp has every word. So two runs on one tree add up, the parts that passed before one
//! failed are kept, and a word already stamped is not run again (but by `--all`).
//!
//! It builds with CI's settings, so apart from what the gates built, and takes four jobs unless `CARGO_BUILD_JOBS` and
//! `RUST_TEST_THREADS` say otherwise; run it under `nice -n 10` on a Mac in use.

use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::Instant;

use crate::mac_parts::{CI_ENV, PARTS, Part};
use crate::stamp;

/// The word a stamp has when every part was run whole.
const ALL: &str = "all";

pub(crate) fn run(args: &[String]) -> ExitCode {
    let all = match args {
        [] => false,
        [one] if one == "--all" => true,
        _ => {
            eprintln!("usage: cargo xtask mac-check [--all]");
            return ExitCode::from(2);
        }
    };
    if !cfg!(target_os = "macos") {
        eprintln!("mac-check: this is not a Mac, and only a Mac can run these checks");
        return ExitCode::FAILURE;
    }
    check(all).unwrap_or_else(|why| {
        eprintln!("mac-check: {why}");
        ExitCode::FAILURE
    })
}

fn check(all: bool) -> Result<ExitCode, String> {
    let here = Path::new(".");
    let tree = stamp::tree_hash(here)?;
    let every: Vec<String> = PARTS.iter().map(|p| p.job.to_owned()).collect();
    let (asked, have) = if all {
        (every, Vec::new())
    } else {
        (planned(&tree)?, stamp::parts(here, &stamp::MAC, &tree))
    };
    known(&asked)?;
    let todo = left(&asked, &have);
    for part in PARTS {
        println!("mac-check: {}", said(part.job, &asked, &todo));
    }
    if todo.is_empty() {
        println!("mac-check: nothing to run (--all runs every part)");
        return Ok(ExitCode::SUCCESS);
    }
    // What the parts download or build beside `target/` goes here, and goes away with it.
    let tmp = std::env::temp_dir().join(format!("doze-mac-check-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let (mut ran, failed) = run_parts(&todo, &tmp);
    let _ = std::fs::remove_dir_all(&tmp);
    if all && failed.is_none() {
        ran.push(ALL.to_owned());
    }
    let mut code = ExitCode::SUCCESS;
    if !ran.is_empty() {
        code = stamped(here, &tree, &ran);
    }
    if let Some(part) = failed {
        println!("mac-check: {part} failed; only what passed before it is stamped");
        code = ExitCode::FAILURE;
    }
    Ok(code)
}

fn stamped(here: &Path, tree: &str, ran: &[String]) -> ExitCode {
    match stamp::stamp(here, &stamp::MAC, tree, ran) {
        Ok(line) => {
            println!("mac-check: stamped; {line}, for what ran");
            ExitCode::SUCCESS
        }
        Err(e) => {
            println!("mac-check: not stamped: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Runs what `todo` names, part by part, until one fails: the words that passed, and the part that did not.
fn run_parts(todo: &[String], tmp: &Path) -> (Vec<String>, Option<&'static str>) {
    let mut ran = Vec::new();
    for part in PARTS {
        let words = words_of(part.job, todo);
        if words.is_empty() {
            continue;
        }
        if !run_part(part, tmp) {
            return (ran, Some(part.job));
        }
        ran.extend(words);
    }
    (ran, None)
}

/// What the planner says the working tree needs. It plans commits, so the tree about to be checked is given to it as
/// one, a child of HEAD that no branch names (git drops it in time): an edit not yet committed is planned too.
fn planned(tree: &str) -> Result<Vec<String>, String> {
    let mut commit = Command::new("git");
    commit
        .args(["commit-tree", tree, "-p", "HEAD", "-m", "mac-check"])
        .envs([
            ("GIT_AUTHOR_NAME", "mac-check"),
            ("GIT_AUTHOR_EMAIL", "mac-check@example.invalid"),
            ("GIT_COMMITTER_NAME", "mac-check"),
            ("GIT_COMMITTER_EMAIL", "mac-check@example.invalid"),
        ]);
    let head = output(&mut commit)?;
    let mut plan = Command::new("bun");
    plan.args(["tools/ci-plan/plan.ts", "--mac-checks", "--head", &head]);
    let words = output(&mut plan).map_err(|e| {
        format!("the planner cannot say what this change needs ({e}); --all runs every part")
    })?;
    Ok(its_words(&words))
}

/// The planner's words in what `bun` printed: each line that names a part. A version manager's shim in bun's place may
/// say things of its own first.
fn its_words(printed: &str) -> Vec<String> {
    printed
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("macos-"))
        .map(str::to_owned)
        .collect()
}

fn output(command: &mut Command) -> Result<String, String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let out = command.output().map_err(|e| format!("{name}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(format!(
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// The part a word is about: `macos-check` for `macos-check:doze-cli`.
fn part_of(word: &str) -> &str {
    word.split_once(':').map_or(word, |(part, _)| part)
}

/// Every word must name a part that is here: one the planner knows and this does not would be left out unseen.
fn known(words: &[String]) -> Result<(), String> {
    match words
        .iter()
        .find(|w| !PARTS.iter().any(|p| p.job == part_of(w)))
    {
        Some(word) => Err(format!(
            "the planner names `{word}`, which no part in mac_parts.rs is"
        )),
        None => Ok(()),
    }
}

/// Whether `have` holds `word`: itself, its part whole, or everything. (`.githooks/pre-push` reads a stamp the same way.)
fn holds(have: &[String], word: &str) -> bool {
    have.iter()
        .any(|h| h == word || h == part_of(word) || h == ALL)
}

/// The words of `asked` that `have` does not hold.
fn left(asked: &[String], have: &[String]) -> Vec<String> {
    asked.iter().filter(|w| !holds(have, w)).cloned().collect()
}

/// The words of `words` about `part`: only the part itself when it is among them whole.
fn words_of(part: &str, words: &[String]) -> Vec<String> {
    if words.iter().any(|w| w == part) {
        return vec![part.to_owned()];
    }
    words
        .iter()
        .filter(|w| part_of(w) == part)
        .cloned()
        .collect()
}

/// The names a part's words narrow it to; none when it runs whole.
fn names(words: &[String]) -> Vec<&str> {
    words
        .iter()
        .filter_map(|w| w.split_once(':').map(|(_, name)| name))
        .collect()
}

/// One line on a part: that it runs, or why it does not.
fn said(part: &str, asked: &[String], todo: &[String]) -> String {
    let words = words_of(part, todo);
    let only = names(&words);
    if !only.is_empty() {
        format!("{part:<13} runs, for {}", only.join(", "))
    } else if !words.is_empty() {
        format!("{part:<13} runs whole")
    } else if words_of(part, asked).is_empty() {
        format!("{part:<13} left out: the change does not reach it")
    } else {
        format!("{part:<13} left out: it passed on this tree already")
    }
}

fn run_part(part: &Part, tmp: &Path) -> bool {
    let started = Instant::now();
    let mut command = Command::new(part.program);
    let at = tmp.display().to_string();
    command
        .args(part.args.iter().map(|a| a.replace("{tmp}", &at)))
        .envs(CI_ENV.iter().copied())
        .envs(part.env.iter().copied())
        .env("RUNNER_TEMP", tmp);
    for name in ["CARGO_BUILD_JOBS", "RUST_TEST_THREADS"] {
        if std::env::var_os(name).is_none() {
            command.env(name, "4");
        }
    }
    let ok = command.status().is_ok_and(|s| s.success());
    println!(
        "mac-check {:<13} {:<5} {:>6.1}s",
        part.job,
        if ok { "ok" } else { "FAIL" },
        started.elapsed().as_secs_f32()
    );
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn only_what_no_stamp_holds_is_left_to_run() {
        let asked = words("macos-check:a macos-check:b macos-x");
        assert_eq!(left(&asked, &[]), asked);
        assert_eq!(
            left(&asked, &words("macos-check:a")),
            words("macos-check:b macos-x")
        );
        assert_eq!(left(&asked, &words("macos-check")), words("macos-x"));
        assert_eq!(left(&asked, &words("all")), words(""));
        // Some of a part is not the part, and a name is compared whole.
        assert_eq!(
            left(&words("macos-check"), &words("macos-check:a")),
            words("macos-check")
        );
        assert_eq!(
            left(&words("macos-check:ab"), &words("macos-check:a")),
            words("macos-check:ab")
        );
    }

    #[test]
    fn a_part_runs_whole_or_for_its_names() {
        let todo = words("macos-check:a macos-check:b macos-x macos-x:c");
        assert_eq!(
            words_of("macos-check", &todo),
            words("macos-check:a macos-check:b")
        );
        assert_eq!(names(&words_of("macos-check", &todo)), ["a", "b"]);
        assert_eq!(words_of("macos-x", &todo), words("macos-x"));
        assert!(names(&words_of("macos-x", &todo)).is_empty());
        assert!(words_of("macos", &todo).is_empty());
    }

    #[test]
    fn each_part_is_said_to_run_or_to_be_left_out() {
        let asked = words("macos-check:a macos-x");
        let say = |part, todo| {
            said(part, &asked, &words(todo))
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(
            say("macos-check", "macos-check:a"),
            "macos-check runs, for a"
        );
        assert_eq!(say("macos-x", "macos-x"), "macos-x runs whole");
        assert_eq!(
            say("macos-x", ""),
            "macos-x left out: it passed on this tree already"
        );
        assert_eq!(
            say("macos-y", ""),
            "macos-y left out: the change does not reach it"
        );
    }

    #[test]
    fn a_word_no_part_is_named_by_is_refused() {
        let every: Vec<String> = PARTS.iter().map(|p| p.job.to_owned()).collect();
        assert_eq!(known(&every), Ok(()));
        // The hook and `its_words` tell the planner's words by how they start.
        assert!(every.iter().all(|p| p.starts_with("macos-")));
        let printed = "a version manager, first\nmacos-check:a\nmacos-x\n";
        assert_eq!(its_words(printed), words("macos-check:a macos-x"));
        assert!(
            known(&words("macos-new:a"))
                .unwrap_err()
                .contains("macos-new:a")
        );
    }
}
