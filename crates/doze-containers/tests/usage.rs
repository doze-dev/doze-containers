//! The daemon's own text (the head of its `main.rs`) names every flag it takes: five were missing.

const USAGE: &str = include_str!("../src/bin/daemon/main.rs");
const TAKES: [&str; 2] = [
    include_str!("../src/bin/daemon/unix.rs"),
    include_str!("../src/bin/daemon/unix/args.rs"),
];

/// Whether a quoted word of the source is a flag (`--run`).
fn is_flag(word: &str) -> bool {
    let named = |w: &str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_lowercase() || b == b'-');
    word.strip_prefix("--").is_some_and(named)
}

#[test]
fn the_usage_text_has_every_flag() {
    let said: Vec<&str> = USAGE
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .collect();
    let mut takes: Vec<&str> = TAKES.iter().flat_map(|text| text.split('"')).collect();
    takes.retain(|word| is_flag(word));
    assert!(takes.len() > 30, "the flags are found: {takes:?}");
    takes.retain(|flag| !said.contains(flag));
    takes.sort_unstable();
    takes.dedup();
    assert!(takes.is_empty(), "{takes:?}");
}
