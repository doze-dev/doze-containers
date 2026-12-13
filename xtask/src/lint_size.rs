//! The file-size gate: every `.rs` file stays under a hard line limit, and files over a soft limit are listed so
//! they are split by responsibility before they hit it. A file is named for what it holds: a name that says only
//! that it is another file's overflow (`more`, `misc`, `foo_rest`, `table_a`, `foo_part2`, `foo_r3`) fails too.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const SOFT: usize = 700;
const HARD: usize = 1000;

/// A file and its length in lines.
#[derive(Debug, PartialEq, Eq)]
struct Sized {
    path: PathBuf,
    lines: usize,
}

pub(crate) fn run(args: Vec<String>) -> ExitCode {
    let Some((soft, hard)) = parse_limits(&args) else {
        eprintln!("xtask lint-size: usage: lint-size [--soft N] [--hard N]");
        return ExitCode::from(2);
    };
    let root = Path::new(".");
    let mut files = Vec::new();
    for dir in ["crates", "xtask"] {
        if let Err(e) = collect(&root.join(dir), &mut files) {
            eprintln!("xtask lint-size: reading {dir}: {e}");
            return ExitCode::FAILURE;
        }
    }
    files.sort_by(|a, b| b.lines.cmp(&a.lines).then_with(|| a.path.cmp(&b.path)));
    report(&files, soft, hard)
}

fn parse_limits(args: &[String]) -> Option<(usize, usize)> {
    let (mut soft, mut hard) = (SOFT, HARD);
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let value = it.next()?.parse().ok()?;
        match flag.as_str() {
            "--soft" => soft = value,
            "--hard" => hard = value,
            _ => return None,
        }
    }
    (soft <= hard).then_some((soft, hard))
}

fn report(files: &[Sized], soft: usize, hard: usize) -> ExitCode {
    let over_hard: Vec<_> = files.iter().filter(|f| f.lines > hard).collect();
    let over_soft: Vec<_> = files
        .iter()
        .filter(|f| f.lines > soft && f.lines <= hard)
        .collect();
    for f in &over_soft {
        println!(
            "warn  {:>4} lines  {}  (over the soft limit of {soft}: split it soon)",
            f.lines,
            f.path.display()
        );
    }
    for f in &over_hard {
        println!(
            "FAIL  {:>4} lines  {}  (over the hard limit of {hard})",
            f.lines,
            f.path.display()
        );
    }
    let misnamed: Vec<_> = files.iter().filter(|f| size_named(&f.path)).collect();
    for f in &misnamed {
        println!(
            "FAIL  {}  (named for its size, not what it holds: merge it back or name it for its concept)",
            f.path.display()
        );
    }
    println!(
        "lint-size: {} files, {} over soft, {} over hard, {} named for their size",
        files.len(),
        over_soft.len(),
        over_hard.len(),
        misnamed.len()
    );
    if over_hard.is_empty() && misnamed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Whether a file's name says only that it is the overflow of another file: `more`, `extras`, `other`, `misc`, or a
/// stem ending in one of them or in `_rest`, `_second`, `_a`, `_b`, `_part<n>` or `_r<n>` (a review round), or
/// `part<n>` or `r<n>` alone. A `mod.rs` is judged by its folder's name. Names of real things (`v2`, `parts`, `rest`
/// for a REST protocol, `rest_api`, `others`) pass.
fn size_named(path: &Path) -> bool {
    let stem = path.file_stem().and_then(|s| s.to_str());
    let name = if stem == Some("mod") {
        path.parent()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
    } else {
        stem
    };
    let Some(name) = name else {
        return false;
    };
    let numbered = |s: &str, prefix: &str| {
        s.strip_prefix(prefix)
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let last = name.rsplit('_').next().unwrap_or(name);
    let suffixed = last.len() < name.len();
    matches!(last, "more" | "extras" | "other" | "misc")
        || (suffixed && matches!(last, "rest" | "second" | "a" | "b"))
        || numbered(last, "part")
        || numbered(last, "r")
}

/// Collects every `.rs` file under `dir`, skipping build output and fuzz corpora.
fn collect(dir: &Path, out: &mut Vec<Sized>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            let skip = matches!(
                path.file_name().and_then(|n| n.to_str()),
                Some("target" | "corpus" | "artifacts")
            );
            if !skip {
                collect(&path, out)?;
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            let text = fs::read_to_string(&path)?;
            // Generated tables and constants are not split by responsibility; `xtask codegen --check` is their gate.
            if text
                .lines()
                .next()
                .is_some_and(|l| l.contains("@generated"))
            {
                continue;
            }
            out.push(Sized {
                path,
                lines: text.lines().count(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(lines: usize) -> Sized {
        Sized {
            path: PathBuf::from("cache.rs"),
            lines,
        }
    }

    #[test]
    fn limits_default_and_override() {
        assert_eq!(parse_limits(&[]), Some((SOFT, HARD)));
        let args = ["--soft", "10", "--hard", "20"].map(String::from);
        assert_eq!(parse_limits(&args), Some((10, 20)));
    }

    #[test]
    fn bad_limits_are_refused() {
        for args in [
            &["--soft"][..],
            &["--soft", "x"],
            &["--nope", "1"],
            &["--soft", "9", "--hard", "3"],
        ] {
            let args: Vec<String> = args.iter().map(ToString::to_string).collect();
            assert_eq!(parse_limits(&args), None, "{args:?}");
        }
    }

    #[test]
    fn only_the_hard_limit_fails() {
        assert_eq!(
            report(&[file(100), file(900)], SOFT, HARD),
            ExitCode::SUCCESS
        );
        assert_eq!(report(&[file(1001)], SOFT, HARD), ExitCode::FAILURE);
        assert_eq!(report(&[file(1000)], SOFT, HARD), ExitCode::SUCCESS);
    }

    #[test]
    fn the_limits_are_1000_and_700() {
        assert_eq!((SOFT, HARD), (700, 1000));
    }

    #[test]
    fn a_file_named_for_its_size_fails() {
        for path in [
            "src/more.rs",
            "src/extras.rs",
            "src/registry_tests_more.rs",
            "tests/legacy_more.rs",
            "src/user_extras.rs",
            "src/ui/other.rs",
            "src/docker/misc.rs",
            "src/net_misc.rs",
            "src/cli_rest.rs",
            "src/errors/table_a.rs",
            "src/errors/table_b.rs",
            "src/codec_part2.rs",
            "src/part1.rs",
            "src/parse_second.rs",
            "tests/console_r4.rs",
            "src/r12.rs",
            "src/more/mod.rs",
            "src/table_b/mod.rs",
        ] {
            assert!(size_named(Path::new(path)), "{path}");
            let one = Sized {
                path: PathBuf::from(path),
                lines: 10,
            };
            assert_eq!(report(&[one], SOFT, HARD), ExitCode::FAILURE, "{path}");
        }
    }

    #[test]
    fn a_file_named_for_its_concept_passes() {
        for path in [
            "src/v2.rs",
            "src/a.rs",
            "src/b.rs",
            "src/parts.rs",
            "src/part.rs",
            "src/second.rs",
            "src/rest.rs",
            "src/rest_api.rs",
            "src/library/others.rs",
            "src/miscount.rs",
            "src/restore.rs",
            "src/more_than.rs",
            "src/r2d2.rs",
            "src/r.rs",
            "src/mac_first.rs",
            "src/ipv4.rs",
            "src/schema_ab.rs",
            "src/part_two/mod.rs",
            "src/mod.rs",
        ] {
            assert!(!size_named(Path::new(path)), "{path}");
        }
    }
}
